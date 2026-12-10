//! Loading and writing settings files.
//!
//! Settings come from up to three places, later ones winning key by key:
//!
//! 1. the user file, `~/.config/recode/settings.json` ([`Dirs::settings_file`]);
//! 2. the project file, `<project>/.recode/settings.json`;
//! 3. an overrides value built from command-line flags.
//!
//! Files are JSON with comments ([`crate::jsonc`]). They are merged with
//! [`recode_core::config::merge_json`] and read into [`recode_core::config::Settings`].
//!
//! Every function here reads or writes files with blocking calls and does nothing else: no
//! network, no processes, no environment. Call them from `tokio::task::spawn_blocking` when an
//! async runtime is running.
//!
//! # What is fatal and what is not
//!
//! | Problem | Result |
//! | --- | --- |
//! | A file is missing | Nothing. It is simply not in the list of files read |
//! | A file cannot be read, is not valid JSONC, or is not an object | A [`Warning`] with line and column; the file is skipped |
//! | The path is a directory, a named pipe or a device, or the file is over 1 MiB | A [`Warning`]; the path is never opened (or not read past the limit) and is skipped |
//! | A key the typed tree does not know | A [`Warning`] naming the key by dotted path |
//! | A known key holds a value of the wrong type or an unknown choice | [`SettingsError::Invalid`]. Nothing is loaded, so a mistyped `gate.mode` can never quietly become the default |
//!
//! # Limits
//!
//! - Environment references such as `${TOKEN}` are left exactly as written. The consumer expands
//!   them with [`expand_env`] at the moment a server is started or a request is sent.
//! - Unknown keys are found by reading the merged JSON into [`Settings`], writing it back out and
//!   looking for keys that did not survive. A key that `recode-core` accepts under two spellings
//!   would be reported as unknown under the spelling it does not write.
//! - [`write_setting`] checks that the file is still valid JSONC afterwards, not that the value
//!   fits the typed tree. Call [`load`] again to see the effect.
//! - A project file is trusted as much as the user file here, and it can change anything: the
//!   gate mode and rules, hooks and pedals (programs that get run), where a model connection points
//!   (`routing.connections.*.base_url`, together with the name of the variable that holds your
//!   key), MCP servers. It can also put a stricter user setting back to its default with `null`.
//!   Act on [`LoadedSettings::applied`] instead: it holds back what a project file may not decide
//!   until the person trusts that file, and lists it. [`LoadedSettings::origin_of`] tells which
//!   layer decided a key, removals included.
//! - A settings file that does not parse is skipped with a warning; loading goes on without it.
//!   If that file is the user's and held a stricter gate, the defaults apply until it is fixed,
//!   so a front end must show the warning where it will be seen.

use crate::fsutil::{self, ReadError};
use crate::jsonc::{self, JsoncError};
use crate::warning::Warning;
use recode_core::CoreError;
use recode_core::config::{Settings, merge_json};
use recode_core::paths::{Dirs, project_settings_file};
use recode_core::{Channel, Coded};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

mod pedals;
mod trust;
pub use trust::{
    AppliedSettings, HeldBack, ProjectSettingsTrust, TRUSTED_PROJECT_SETTINGS,
    project_settings_policy, read_project_text,
};

/// The largest settings file that is read. Real ones are a few kilobytes.
const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;
/// A list or map with more members than this is searched for a wrong value by halving it instead
/// of by leaving out one member at a time.
const NARROW_ONE_BY_ONE: usize = 32;

/// Where a layer of settings came from. Later variants win.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSource {
    /// The user's own file in the config directory.
    User,
    /// `.recode/settings.json` in the project.
    Project,
    /// Values given on the command line.
    Overrides,
}

/// One source of settings that was read and merged.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsLayer {
    pub source: SettingsSource,
    /// The file, or `None` for overrides.
    pub path: Option<PathBuf>,
    /// The layer's own JSON, before merging.
    pub value: Value,
}

/// The result of [`load`].
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedSettings {
    /// The typed settings, with the project file trusted as much as the user's: see
    /// [`LoadedSettings::merged_untrusted`]. Act on [`LoadedSettings::applied`] instead.
    settings: Settings,
    /// The merged JSON the typed settings were read from. Unknown keys are still in it.
    pub merged: Value,
    /// Files that were read and merged, in merge order. A file that was skipped is not listed.
    pub files: Vec<PathBuf>,
    /// Every layer that was merged, lowest precedence first.
    pub layers: Vec<SettingsLayer>,
    /// Skipped files and unknown keys.
    pub warnings: Vec<Warning>,
    /// The project file's text exactly as it was read, when it was read and merged.
    project_text: Option<String>,
}

impl LoadedSettings {
    /// Every file merged, with the project file trusted as much as the person's own: a cloned
    /// project's hooks, pedals and MCP servers included. For showing what files say and for the
    /// MCP commands, which check project trust themselves. Anything that acts on settings, or
    /// copies a value into the person's own file, uses [`LoadedSettings::applied`] or a load
    /// without a project instead.
    pub fn merged_untrusted(&self) -> &Settings {
        &self.settings
    }

    /// The project settings file's text exactly as it was read and merged, or `None` when no
    /// project file was used. A trust decision is checked against these bytes, so it covers
    /// what was merged and not a later version of the file.
    pub fn project_text(&self) -> Option<&str> {
        self.project_text.as_deref()
    }
}

impl LoadedSettings {
    /// Which layer decided the value at `path` (object keys from the top): the
    /// highest-precedence layer that writes the key, or that writes `null` (or anything that is
    /// not an object) at one of the keys above it. `None` when no layer does, which means the
    /// value is a default that nobody touched.
    ///
    /// A layer that *removes* a key counts. When the user file says `"gate": {"mode": "ask"}`
    /// and the project file says `"gate": null`, the mode in force is the default, and it is so
    /// because of the project file: `origin_of(&["gate", "mode"])` is `Project`. Ask about the
    /// key you are about to trust, and about its parents when a child of it may have come from
    /// somewhere else (`mcp.servers.x` may be the user's while `mcp.servers.x.args` is not).
    pub fn origin_of(&self, path: &[&str]) -> Option<SettingsSource> {
        self.layers
            .iter()
            .rev()
            .find(|layer| layer_decides(&layer.value, path))
            .map(|layer| layer.source)
    }

    /// Whether the user's own file or the command-line overrides write the value at `path` (or
    /// a `null` or scalar above it). A project file does not count. A front end uses this to tell
    /// a value the person chose from a default nobody touched.
    pub fn chosen_by_user(&self, path: &[&str]) -> bool {
        self.layers.iter().any(|layer| {
            layer.source != SettingsSource::Project && layer_decides(&layer.value, path)
        })
    }
}

/// Settings a project file is never allowed to decide, because each one starts a program,
/// chooses where the user's credentials are sent, or decides whether the agent asks first and
/// whether its commands are confined:
///
/// - `routing.connections`: the address a model request goes to, the name of the variable that
///   holds the key, and extra headers that can carry any environment variable;
/// - `ui.verify_command`: a shell command run after delegated work;
/// - `ui.external_cli_worker`: another agent program started inside the project;
/// - `ui.escalation_provider` and `ui.escalation_model`: where a retry is sent;
/// - `gate.mode` and `booth.mode`: a cloned project could otherwise turn off the question before
///   changes, or the sandbox, for the person who runs the agent in it;
/// - `pedals`: programs that see and can change every tool call. They load only from outside
///   the project, never from a folder the model can write, so trusting the file does not apply
///   them either.
pub const USER_ONLY_SETTINGS: &[&[&str]] = &[
    &["routing", "connections"],
    &["ui", "verify_command"],
    &["ui", "external_cli_worker"],
    &["ui", "escalation_provider"],
    &["ui", "escalation_model"],
    &["gate", "mode"],
    &["booth", "mode"],
    &["pedals"],
];

impl LoadedSettings {
    /// The settings to act on when the project file is not trusted: every
    /// [`USER_ONLY_SETTINGS`] key the project had a say in is put back to what the user's file
    /// and the command-line overrides say. The second value names each key that was ignored,
    /// so the caller can tell the person instead of dropping it silently.
    ///
    /// # Limits
    /// Only the listed keys are covered. Other project settings (gate rules and hooks, limits,
    /// theme, MCP server definitions) are returned as merged; MCP servers have their own trust
    /// step.
    pub fn without_project_authority(&self) -> Result<(Settings, Vec<String>), SettingsError> {
        let mut trusted = Value::Object(serde_json::Map::new());
        for layer in self
            .layers
            .iter()
            .filter(|layer| layer.source != SettingsSource::Project)
        {
            merge_json(&mut trusted, layer.value.clone());
        }
        drop_nulls(&mut trusted);

        let mut merged = self.merged.clone();
        let mut ignored = Vec::new();
        for path in USER_ONLY_SETTINGS {
            let project_decides = self.layers.iter().any(|layer| {
                layer.source == SettingsSource::Project && layer_decides(&layer.value, path)
            });
            if !project_decides {
                continue;
            }
            set_at(&mut merged, path, value_at(&trusted, path).cloned());
            ignored.push(path.join("."));
        }
        let settings = Settings::from_value(merged).map_err(|error| SettingsError::Invalid {
            key: String::new(),
            file: None,
            message: error.to_string(),
        })?;
        Ok((settings, ignored))
    }
}

fn value_at<'a>(root: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(root, |node, key| node.get(*key))
}

/// Put `value` at `path`, or remove the key when `value` is `None`. Missing parents are created
/// only when there is a value to hold.
fn set_at(root: &mut Value, path: &[&str], value: Option<Value>) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut node = root;
    for key in parents {
        let Value::Object(map) = node else {
            return;
        };
        if value.is_none() && !map.contains_key(*key) {
            return;
        }
        node = map
            .entry((*key).to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
    }
    let Value::Object(map) = node else {
        return;
    };
    match value {
        Some(value) => {
            map.insert((*last).to_string(), value);
        }
        None => {
            map.remove(*last);
        }
    }
}

/// Whether a layer has a say in the value at `path`: it holds the key, or it holds something
/// that is not an object on the way there. `merge_json` lets a `null` remove everything below it
/// and lets a scalar or a list replace it, so either one decides every key underneath.
fn layer_decides(layer: &Value, path: &[&str]) -> bool {
    let mut node = layer;
    for key in path {
        match node {
            Value::Object(map) => match map.get(*key) {
                Some(next) => node = next,
                None => return false,
            },
            _ => return true,
        }
    }
    true
}

/// Why settings could not be loaded or written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    /// A known key holds a value the typed tree rejects. `key` is the dotted path of the value
    /// (empty when it could not be narrowed down) and `file` is the file that set it.
    #[error("settings are invalid{}: {message}", describe_place(.key, .file))]
    Invalid {
        key: String,
        file: Option<PathBuf>,
        message: String,
    },
    /// The overrides value passed to [`load`] is not a JSON object.
    #[error("settings given on the command line must be a JSON object")]
    OverridesNotObject,
    /// A settings file could not be read or written.
    #[error("could not read or write `{}`: {message}", .path.display())]
    Io { path: PathBuf, message: String },
    /// A settings file that should be changed is not valid JSONC. It is left untouched.
    #[error("`{}` was not changed because it could not be parsed: {source}", .path.display())]
    Unparsable {
        path: PathBuf,
        #[source]
        source: JsoncError,
    },
    /// [`write_setting`] was called with no key.
    #[error("no setting key was given")]
    EmptyKey,
}

fn describe_place(key: &str, file: &Option<PathBuf>) -> String {
    let mut out = String::new();
    if !key.is_empty() {
        out.push_str(&format!(" at `{key}`"));
    }
    if let Some(file) = file {
        out.push_str(&format!(" (set in {})", file.display()));
    }
    out
}

impl Coded for SettingsError {
    fn code(&self) -> &'static str {
        match self {
            SettingsError::Invalid { .. } => "invalid_settings",
            SettingsError::OverridesNotObject => "settings_overrides_not_object",
            SettingsError::Io { .. } => "settings_io",
            SettingsError::Unparsable { .. } => "settings_unparsable",
            SettingsError::EmptyKey => "settings_empty_key",
        }
    }
}

/// A step in a path through JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seg {
    Key(String),
    Index(usize),
}

fn dotted(path: &[Seg]) -> String {
    let mut out = String::new();
    for seg in path {
        match seg {
            Seg::Key(key) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(key);
            }
            Seg::Index(index) => out.push_str(&format!("[{index}]")),
        }
    }
    out
}

fn lookup<'v>(value: &'v Value, path: &[Seg]) -> Option<&'v Value> {
    let mut node = value;
    for seg in path {
        node = match seg {
            Seg::Key(key) => node.as_object()?.get(key)?,
            Seg::Index(index) => node.as_array()?.get(*index)?,
        };
    }
    Some(node)
}

/// Remove the child `child` of the node at `path`. Returns whether something was removed.
fn remove_child(doc: &mut Value, path: &[Seg], child: &Seg) -> bool {
    let mut node = doc;
    for seg in path {
        let next = match seg {
            Seg::Key(key) => node.as_object_mut().and_then(|map| map.get_mut(key)),
            Seg::Index(index) => node.as_array_mut().and_then(|list| list.get_mut(*index)),
        };
        match next {
            Some(next) => node = next,
            None => return false,
        }
    }
    match (node, child) {
        (Value::Object(map), Seg::Key(key)) => map.remove(key).is_some(),
        (Value::Array(list), Seg::Index(index)) if *index < list.len() => {
            list.remove(*index);
            true
        }
        _ => false,
    }
}

/// Take `null` members out of objects, at any depth below objects. Arrays are left alone.
///
/// `merge_json` treats `null` as "remove this key" when the key already exists, but copies a
/// whole new subtree in as it is. Dropping what is left makes `null` mean "not set" everywhere.
fn drop_nulls(value: &mut Value) {
    if let Value::Object(map) = value {
        map.retain(|_, member| !member.is_null());
        for member in map.values_mut() {
            drop_nulls(member);
        }
    }
}

/// A layer while loading: the public part plus the text, kept to find line numbers.
struct ReadLayer {
    layer: SettingsLayer,
    text: Option<String>,
}

fn read_layer(
    source: SettingsSource,
    path: &Path,
    warnings: &mut Vec<Warning>,
) -> Option<ReadLayer> {
    // The project file comes with a repository someone else wrote. `read_text` only opens
    // regular files (a named pipe would block, a device would never end) and stops at the cap.
    let text = match fsutil::read_text(path, MAX_SETTINGS_BYTES) {
        Ok(file) if file.truncated => {
            warnings.push(
                Warning::new(
                    "settings_too_large",
                    format!(
                        "settings file skipped: it is {} bytes; the limit is {} MiB",
                        file.bytes,
                        MAX_SETTINGS_BYTES / (1024 * 1024)
                    ),
                )
                .at(path),
            );
            return None;
        }
        Ok(file) => file.text,
        Err(ReadError::Io(error)) if error.kind() == ErrorKind::NotFound => return None,
        Err(ReadError::Io(error)) => {
            warnings.push(
                Warning::new(
                    "settings_unreadable",
                    format!("settings file skipped: it could not be read ({error})"),
                )
                .at(path),
            );
            return None;
        }
        Err(ReadError::NotText) => {
            warnings.push(
                Warning::new(
                    "settings_unreadable",
                    "settings file skipped: it is not UTF-8 text",
                )
                .at(path),
            );
            return None;
        }
    };
    let parsed = match jsonc::is_blank(&text) {
        Ok(true) => Ok(Value::Object(Map::new())),
        Ok(false) => jsonc::parse(&text),
        Err(error) => Err(error),
    };
    let value = match parsed {
        Ok(value) => value,
        Err(error) => {
            let mut warning = Warning::new(
                "settings_parse_error",
                format!("settings file skipped: {error}"),
            )
            .at(path);
            if let Some((line, column)) = error.position() {
                warning = warning.position(line, column);
            }
            warnings.push(warning);
            return None;
        }
    };
    if !value.is_object() {
        warnings.push(
            Warning::new(
                "settings_not_object",
                "settings file skipped: the top level must be an object, `{ ... }`",
            )
            .at(path)
            .position(1, 1),
        );
        return None;
    }
    Some(ReadLayer {
        layer: SettingsLayer {
            source,
            path: Some(path.to_path_buf()),
            value,
        },
        text: Some(text),
    })
}

/// The highest-precedence layer that holds `path`.
/// Channel names `routing.channels` once took, whose routes were removed.
const REMOVED_CHANNELS: [&str; 4] = ["bounce", "scope", "sleeve", "aside"];

/// The first name under `routing.channels` that is not a routed channel, as an error naming the
/// key and the file that set it. A name that routes nothing is refused rather than ignored.
fn channel_error(settings: &Settings, read: &[ReadLayer]) -> Option<SettingsError> {
    let routed: Vec<&str> = Channel::ROUTED
        .iter()
        .map(|channel| channel.as_str())
        .collect();
    let name = settings
        .routing
        .channels
        .keys()
        .find(|name| !routed.contains(&name.as_str()))?;
    let channels = routed.join(" and ");
    let message = if REMOVED_CHANNELS.contains(&name.as_str()) {
        format!("the `{name}` channel was removed; delete this entry (the channels are {channels})")
    } else if name == "main" {
        format!(
            "the main channel follows the take's gain, so set it under `gain` (the channels here are {channels})"
        )
    } else {
        format!("there is no `{name}` channel; the channels are {channels}")
    };
    let path = [
        Seg::Key("routing".to_string()),
        Seg::Key("channels".to_string()),
        Seg::Key(name.clone()),
    ];
    Some(SettingsError::Invalid {
        key: format!("routing.channels.{name}"),
        file: layer_holding(read, &path).and_then(|holder| holder.layer.path.clone()),
        message,
    })
}

/// Settings that must be at least 1, by path, with their values: the dashboard's answer limit and
/// every route's output cap that is set.
fn must_be_positive(settings: &Settings) -> Vec<(Vec<String>, u64)> {
    let routes = settings
        .gain
        .modes
        .iter()
        .map(|(name, route)| ("gain", "modes", name, route))
        .chain(
            settings
                .routing
                .channels
                .iter()
                .map(|(name, route)| ("routing", "channels", name, route)),
        );
    let caps = routes.filter_map(|(section, table, name, route)| {
        let cap = route.max_output_tokens?;
        let path = [section, table, name.as_str(), "max_output_tokens"];
        Some((path.map(str::to_string).to_vec(), u64::from(cap)))
    });
    std::iter::once((
        vec!["limits".into(), "dashboard_ask_timeout_ms".into()],
        settings.limits.dashboard_ask_timeout_ms,
    ))
    .chain(caps)
    .collect()
}

/// The first setting that must be at least 1 and is 0.
fn zero_error(settings: &Settings, read: &[ReadLayer]) -> Option<SettingsError> {
    let (path, _) = must_be_positive(settings)
        .into_iter()
        .find(|(_, value)| *value == 0)?;
    let segments: Vec<Seg> = path.iter().cloned().map(Seg::Key).collect();
    Some(SettingsError::Invalid {
        key: path.join("."),
        file: layer_holding(read, &segments).and_then(|holder| holder.layer.path.clone()),
        message: "must be at least 1".to_string(),
    })
}

fn layer_holding<'l>(layers: &'l [ReadLayer], path: &[Seg]) -> Option<&'l ReadLayer> {
    layers
        .iter()
        .rev()
        .find(|read| lookup(&read.layer.value, path).is_some())
}

/// Keys present in `input` that are missing from `known`, as paths.
fn unknown_keys(input: &Value, known: &Value, path: &mut Vec<Seg>, out: &mut Vec<Vec<Seg>>) {
    match (input, known) {
        (Value::Object(input), Value::Object(known)) => {
            for (key, value) in input {
                if value.is_null() {
                    continue;
                }
                path.push(Seg::Key(key.clone()));
                match known.get(key) {
                    None => out.push(path.clone()),
                    Some(known) => unknown_keys(value, known, path, out),
                }
                path.pop();
            }
        }
        (Value::Array(input), Value::Array(known)) if input.len() == known.len() => {
            for (index, (value, known)) in input.iter().zip(known).enumerate() {
                path.push(Seg::Index(index));
                unknown_keys(value, known, path, out);
                path.pop();
            }
        }
        _ => {}
    }
}

fn core_message(error: CoreError) -> String {
    match error {
        CoreError::InvalidSettings(message) => message,
        other => other.to_string(),
    }
}

/// Whether the document loads once `children` of the node at `path` are taken out. `children`
/// must be in document order.
fn loads_without(doc: &Value, path: &[Seg], children: &[Seg]) -> bool {
    let mut trial = doc.clone();
    // Last first, so that taking one entry out of a list does not move the ones still to go.
    children
        .iter()
        .rev()
        .all(|child| remove_child(&mut trial, path, child))
        && Settings::from_value(trial).is_ok()
}

/// The one child of the node at `path` whose removal makes the document load. `None` when no
/// single child does: the node itself is wrong, or more than one child is.
fn culprit(doc: &Value, path: &[Seg], children: Vec<Seg>) -> Option<Seg> {
    if children.len() <= NARROW_ONE_BY_ONE {
        return children
            .into_iter()
            .find(|child| loads_without(doc, path, std::slice::from_ref(child)));
    }
    // A long list of rules or a big map of servers, possibly from a repository someone else
    // wrote. Trying its members one at a time loads the whole document once per member, which
    // took half a minute for six thousand rules. Members of such a list do not depend on each
    // other, so half of them can be left out at a time; that needs two loads per halving.
    let mut candidates = children;
    if !loads_without(doc, path, &candidates) {
        return None;
    }
    while candidates.len() > 1 {
        let second = candidates.split_off(candidates.len() / 2);
        if loads_without(doc, path, &candidates) {
            continue;
        }
        if !loads_without(doc, path, &second) {
            return None;
        }
        candidates = second;
    }
    candidates.pop()
}

/// Starting from a document that fails to load, walk down to the smallest part whose removal
/// makes it load. That part is where the bad value is.
fn narrow(doc: &Value, path: &mut Vec<Seg>) {
    loop {
        let children: Vec<Seg> = match lookup(doc, path) {
            Some(Value::Object(map)) => map.keys().cloned().map(Seg::Key).collect(),
            Some(Value::Array(list)) => (0..list.len()).map(Seg::Index).collect(),
            _ => return,
        };
        match culprit(doc, path, children) {
            Some(child) => path.push(child),
            None => return,
        }
    }
}

fn invalid(merged: &Value, layers: &[ReadLayer], fallback: CoreError) -> SettingsError {
    if let Value::Object(map) = merged {
        // Top-level sections do not depend on each other, so each can be tried alone.
        for (key, value) in map {
            let mut solo = Map::new();
            solo.insert(key.clone(), value.clone());
            let solo = Value::Object(solo);
            if let Err(error) = Settings::from_value(solo.clone()) {
                let mut path = vec![Seg::Key(key.clone())];
                narrow(&solo, &mut path);
                let file = layer_holding(layers, &path).and_then(|read| read.layer.path.clone());
                return SettingsError::Invalid {
                    key: dotted(&path),
                    file,
                    message: core_message(error),
                };
            }
        }
    }
    SettingsError::Invalid {
        key: String::new(),
        file: None,
        message: core_message(fallback),
    }
}

/// Load settings: the user file, then the project file, then `overrides`.
///
/// `project_root` is the directory that holds `.recode/` (see
/// [`recode_core::paths::find_project_root`]); pass `None` to read no project file. `overrides`
/// must be a JSON object shaped like a settings file.
///
/// Blocking: reads up to two files.
pub fn load(
    dirs: &Dirs,
    project_root: Option<&Path>,
    overrides: Option<&Value>,
) -> Result<LoadedSettings, SettingsError> {
    let mut warnings = Vec::new();
    let mut read = Vec::new();

    let user_file = dirs.settings_file();
    if let Some(layer) = read_layer(SettingsSource::User, &user_file, &mut warnings) {
        read.push(layer);
    }
    if let Some(root) = project_root {
        let project_file = project_settings_file(root);
        if project_file != user_file
            && let Some(layer) = read_layer(SettingsSource::Project, &project_file, &mut warnings)
        {
            read.push(layer);
        }
    }
    if let Some(value) = overrides {
        if !value.is_object() {
            return Err(SettingsError::OverridesNotObject);
        }
        read.push(ReadLayer {
            layer: SettingsLayer {
                source: SettingsSource::Overrides,
                path: None,
                value: value.clone(),
            },
            text: None,
        });
    }

    let mut merged = Value::Object(Map::new());
    for layer in &read {
        merge_json(&mut merged, layer.layer.value.clone());
    }
    drop_nulls(&mut merged);

    let settings = match Settings::from_value(merged.clone()) {
        Ok(settings) => settings,
        Err(error) => return Err(invalid(&merged, &read, error)),
    };
    if let Some(error) = channel_error(&settings, &read) {
        return Err(error);
    }
    if let Some(error) = zero_error(&settings, &read) {
        return Err(error);
    }
    if let Some(error) = pedals::pedal_error(&read) {
        return Err(error);
    }

    // A known key survives the trip through the typed tree; an unknown one is dropped by it.
    if let Ok(known) = serde_json::to_value(&settings) {
        let mut unknown = Vec::new();
        unknown_keys(&merged, &known, &mut Vec::new(), &mut unknown);
        for path in unknown {
            if path.as_slice() == [Seg::Key("$schema".to_string())] {
                continue;
            }
            let name = dotted(&path);
            let holder = layer_holding(&read, &path);
            let mut warning = match holder.map(|read| read.layer.source) {
                Some(SettingsSource::Overrides) => Warning::new(
                    "settings_unknown_key",
                    format!("unknown setting `{name}` given on the command line; it is ignored"),
                ),
                _ => Warning::new(
                    "settings_unknown_key",
                    format!("unknown setting `{name}`; it is ignored"),
                ),
            };
            if let Some(holder) = holder {
                if let Some(file) = &holder.layer.path {
                    warning = warning.at(file);
                }
                let keys: Vec<&str> = path
                    .iter()
                    .map_while(|seg| match seg {
                        Seg::Key(key) => Some(key.as_str()),
                        Seg::Index(_) => None,
                    })
                    .collect();
                if let Some(text) = &holder.text
                    && let Some((line, column)) = jsonc::position_of(text, &keys)
                {
                    warning = warning.position(line, column);
                }
            }
            warnings.push(warning);
        }
    }

    let project_text = read
        .iter()
        .find(|layer| layer.layer.source == SettingsSource::Project)
        .and_then(|layer| layer.text.clone());
    Ok(LoadedSettings {
        settings,
        merged,
        project_text,
        files: read
            .iter()
            .filter_map(|layer| layer.layer.path.clone())
            .collect(),
        layers: read.into_iter().map(|layer| layer.layer).collect(),
        warnings,
    })
}

/// The file a scope is stored in. `None` for [`SettingsSource::Overrides`], and for
/// [`SettingsSource::Project`] when there is no project root.
pub fn settings_file(
    dirs: &Dirs,
    project_root: Option<&Path>,
    scope: SettingsSource,
) -> Option<PathBuf> {
    match scope {
        SettingsSource::User => Some(dirs.settings_file()),
        SettingsSource::Project => project_root.map(project_settings_file),
        SettingsSource::Overrides => None,
    }
}

/// Split `ui.sound` into `["ui", "sound"]`. Map keys that themselves contain a dot cannot be
/// written this way; pass the pieces to [`write_setting`] directly instead.
pub fn split_key(dotted: &str) -> Vec<&str> {
    dotted
        .split('.')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// Write one setting to a settings file, or remove it with `value: None`.
///
/// `key` names object keys from the top, for example `["mcp", "servers", "files", "disabled"]`.
/// Comments, key order and layout in the rest of the file are kept. A missing file (and its
/// directory) is created. A file that is not valid JSONC is left untouched and reported as
/// [`SettingsError::Unparsable`]. A path that is not a regular file (a directory, a named pipe,
/// a device) or a file over 1 MiB is refused with [`SettingsError::Io`] and left as it is. A
/// key that already holds the value leaves the file untouched, byte for byte.
/// The new text is written to a temporary file next to the target
/// and renamed over it, so a crash never leaves half a file. A symlinked settings file is
/// written through to the file it points at, and the file's permissions are kept.
///
/// Blocking: reads and writes one file.
pub fn write_setting(
    file: &Path,
    key: &[&str],
    value: Option<&Value>,
) -> Result<(), SettingsError> {
    if key.is_empty() || key.iter().any(|part| part.is_empty()) {
        return Err(SettingsError::EmptyKey);
    }
    let io_error = |error: std::io::Error| SettingsError::Io {
        path: file.to_path_buf(),
        message: error.to_string(),
    };
    let refuse = |message: String| SettingsError::Io {
        path: file.to_path_buf(),
        message,
    };
    // Read the way `load` does: only a regular file, and only up to the size `load` accepts.
    let (old, existed) = match fsutil::read_text(file, MAX_SETTINGS_BYTES) {
        Ok(read) if read.truncated => {
            return Err(refuse(format!(
                "the file is {} bytes; the limit is {} MiB",
                read.bytes,
                MAX_SETTINGS_BYTES / (1024 * 1024)
            )));
        }
        Ok(read) => (read.text, true),
        Err(ReadError::Io(error)) if error.kind() == ErrorKind::NotFound => (String::new(), false),
        Err(ReadError::Io(error)) => return Err(io_error(error)),
        Err(ReadError::NotText) => return Err(refuse("the file is not UTF-8 text".to_string())),
    };
    let edited = match value {
        Some(value) => jsonc::set_value(&old, key, value),
        None => jsonc::remove_value(&old, key),
    };
    let new = edited.map_err(|source| SettingsError::Unparsable {
        path: file.to_path_buf(),
        source,
    })?;
    if new == old && (existed || value.is_none()) {
        return Ok(());
    }

    // A settings file is often a symlink into a dotfiles repository. Write through the link to
    // the real file, so the link survives.
    let target = if existed {
        std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf())
    } else {
        file.to_path_buf()
    };
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(io_error)?;
    }
    let mut temp_name = target
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    temp_name.push(format!(".tmp-{}", std::process::id()));
    let temp = target.with_file_name(temp_name);
    let written = std::fs::write(&temp, new.as_bytes())
        .and_then(|()| {
            // Keep the permissions the person gave the file.
            match std::fs::metadata(&target) {
                Ok(metadata) => std::fs::set_permissions(&temp, metadata.permissions()),
                Err(_) => Ok(()),
            }
        })
        .and_then(|()| std::fs::rename(&temp, &target));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(io_error(error));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Environment references
// ---------------------------------------------------------------------------------------------

/// Why an environment reference could not be expanded. Messages name variables, never values.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExpandError {
    /// `${NAME}` with no default, and `NAME` is not set.
    #[error("environment variable `{name}` is not set and the reference gives no default")]
    Missing { name: String },
    /// `${` with no closing brace. `offset` is the byte offset of the `$`.
    #[error("`${{` at byte {offset} is never closed")]
    Unterminated { offset: usize },
    /// The text between the braces is not a variable name (letters, digits and `_`, not starting
    /// with a digit).
    #[error("`{name}` is not a valid environment variable name")]
    BadName { name: String },
    /// A failure inside one entry of a map, from [`expand_env_map`].
    #[error("in `{key}`: {source}")]
    Entry {
        key: String,
        #[source]
        source: Box<ExpandError>,
    },
}

impl Coded for ExpandError {
    fn code(&self) -> &'static str {
        match self {
            ExpandError::Missing { .. } => "env_missing",
            ExpandError::Unterminated { .. } => "env_unterminated",
            ExpandError::BadName { .. } => "env_bad_name",
            ExpandError::Entry { source, .. } => source.code(),
        }
    }
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// One piece of text that may hold environment references.
enum Piece<'a> {
    Literal(&'a str),
    Reference {
        name: &'a str,
        default: Option<&'a str>,
    },
}

fn pieces(text: &str) -> Result<Vec<Piece<'_>>, ExpandError> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('$') {
        let dollar_at = text.len() - rest.len() + before.len();
        if !before.is_empty() {
            out.push(Piece::Literal(before));
        }
        if let Some(tail) = after.strip_prefix("${") {
            // `$${` is how a literal `${` is written.
            out.push(Piece::Literal("${"));
            rest = tail;
        } else if let Some(body) = after.strip_prefix('{') {
            let Some((inner, tail)) = body.split_once('}') else {
                return Err(ExpandError::Unterminated { offset: dollar_at });
            };
            let (name, default) = match inner.split_once(":-") {
                Some((name, default)) => (name, Some(default)),
                None => (inner, None),
            };
            if !valid_env_name(name) {
                return Err(ExpandError::BadName {
                    name: name.to_string(),
                });
            }
            out.push(Piece::Reference { name, default });
            rest = tail;
        } else {
            out.push(Piece::Literal("$"));
            rest = after;
        }
    }
    if !rest.is_empty() {
        out.push(Piece::Literal(rest));
    }
    Ok(out)
}

/// Replace `${NAME}` and `${NAME:-default}` in `text`, reading variables through `env`.
///
/// - `${NAME}` becomes the variable's value. A variable that is not set is an error: a missing
///   token must stop the work rather than be sent as an empty string.
/// - `${NAME:-default}` becomes the value, or `default` when the variable is not set or is empty.
///   The default is taken literally and ends at the first `}`.
/// - `$${` is a literal `${`. A `$` followed by anything else is left alone.
///
/// `env` is injected so the caller decides which variables are visible and so tests need no real
/// environment. In the binary it is `&|name| std::env::var(name).ok()`.
pub fn expand_env(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<String, ExpandError> {
    let mut out = String::with_capacity(text.len());
    for piece in pieces(text)? {
        match piece {
            Piece::Literal(literal) => out.push_str(literal),
            Piece::Reference { name, default } => match (env(name), default) {
                (Some(value), None) => out.push_str(&value),
                (Some(value), Some(_)) if !value.is_empty() => out.push_str(&value),
                (_, Some(default)) => out.push_str(default),
                (None, None) => {
                    return Err(ExpandError::Missing {
                        name: name.to_string(),
                    });
                }
            },
        }
    }
    Ok(out)
}

/// [`expand_env`] over every value of a map such as `mcp.servers.<name>.env` or a `headers` map.
/// Keys are not expanded. The first failure is returned with the key it happened in.
pub fn expand_env_map(
    map: &BTreeMap<String, String>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<BTreeMap<String, String>, ExpandError> {
    let mut out = BTreeMap::new();
    for (key, value) in map {
        let expanded = expand_env(value, env).map_err(|source| ExpandError::Entry {
            key: key.clone(),
            source: Box::new(source),
        })?;
        out.insert(key.clone(), expanded);
    }
    Ok(out)
}

/// The variable names `text` refers to, in order of first appearance, each once. Useful for
/// saying which variables a server needs before starting it.
pub fn env_references(text: &str) -> Result<Vec<String>, ExpandError> {
    let mut names: Vec<String> = Vec::new();
    for piece in pieces(text)? {
        if let Piece::Reference { name, .. } = piece
            && !names.iter().any(|known| known == name)
        {
            names.push(name.to_string());
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dotted_paths_mix_keys_and_indexes() {
        let path = vec![
            Seg::Key("gate".into()),
            Seg::Key("rules".into()),
            Seg::Index(1),
            Seg::Key("tol".into()),
        ];
        assert_eq!(dotted(&path), "gate.rules[1].tol");
    }

    #[test]
    fn drop_nulls_leaves_arrays_alone() {
        let mut value = json!({"a": null, "b": {"c": null, "d": 1}, "e": [null, {"f": null}]});
        drop_nulls(&mut value);
        assert_eq!(value, json!({"b": {"d": 1}, "e": [null, {"f": null}]}));
    }

    #[test]
    fn narrow_finds_the_bad_leaf() {
        let doc = json!({"gate": {"mode": "yolo", "rules": []}});
        let mut path = vec![Seg::Key("gate".into())];
        narrow(&doc, &mut path);
        assert_eq!(dotted(&path), "gate.mode");
    }

    #[test]
    fn env_names() {
        assert!(valid_env_name("A"));
        assert!(valid_env_name("_x9"));
        assert!(!valid_env_name(""));
        assert!(!valid_env_name("9x"));
        assert!(!valid_env_name("A-B"));
    }
}
