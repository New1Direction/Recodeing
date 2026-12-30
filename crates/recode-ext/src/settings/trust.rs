//! What a project settings file may decide before the person trusts it, and after.
//!
//! A project's `.recode/settings.json` arrives with a repository someone else wrote. Loading it
//! ([`super::load`]) merges it over the person's own file as if they had written it, so the
//! merged view is not what anything should act on. [`LoadedSettings::applied`] is: given whether
//! the person trusts that exact file (the caller checks; see `recode_mcp::trust`), it holds back
//! what the project may not decide and says what it held back.
//!
//! | Kind of key | Not trusted | Trusted |
//! | --- | --- | --- |
//! | [`USER_ONLY_SETTINGS`] | Your own files decide | Your own files decide |
//! | [`TRUSTED_PROJECT_SETTINGS`]: runs a program, loosens a check, sends data or credentials somewhere, or raises spending | Your own files decide | The project decides |
//! | Stricter only: switches and limits | The project may make it stricter, not looser | The project decides |
//! | `gate.rules` | The project's `reject` rules go before yours and its `ask` rules after yours; its `allow` and `delegate` rules wait | The project decides |
//! | `gate.guarded_files`, `tools.disable` | The project's entries are added to yours | The project decides |
//! | Everything else (theme, names, sounds, bounce) | The project decides | The project decides |
//!
//! `mcp.servers` never comes from the project file here, trusted or not: project MCP servers have
//! their own trust step and a separate approval for each server (`recode_mcp`), and are reached
//! only through it. A key that is in [`USER_ONLY_SETTINGS`] is decided by that list alone.
//!
//! # Limits
//!
//! - Trust is a yes or no for the whole file as read. There is no way to trust one hook and not
//!   another.
//! - A rule's `reject` text from an untrusted project is dropped, so the model is never told that
//!   a project's words are the person's; the call is still blocked, with the standard text.
//! - Lists that are only added to (`gate.guarded_files`, `tools.disable`, the project's `reject`
//!   and `ask` rules) keep your entries even when the project meant to replace them.
//! - Keys the typed tree does not know are ignored everywhere and are not listed here.

mod without_effect;

use super::{
    LoadedSettings, MAX_SETTINGS_BYTES, SettingsError, SettingsSource, USER_ONLY_SETTINGS,
    drop_nulls, set_at, value_at,
};
use crate::fsutil::{self, ReadError};
use recode_core::config::{BoothNetwork, Settings, merge_json};
use recode_core::paths::project_settings_file;
use serde::Serialize;
use serde_json::{Map, Value};
use std::io::ErrorKind;
use std::path::Path;

/// Whether the person trusts the project's settings file, as it was read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProjectSettingsTrust {
    /// Trusted for exactly the text that was read.
    Trusted,
    /// Not trusted, or trusted for other contents.
    NotTrusted,
    /// Trust could not be checked, so the file is treated as not trusted. `code` says why.
    Unchecked { code: String },
}

/// Settings a project file may decide only once the person trusts that file, because each one
/// runs a program, loosens a safety check, chooses where data or credentials go, or raises what
/// a run may spend:
///
/// - `gate.hooks`: shell commands run on the host, outside the command booth;
/// - `gate.unguarded_files`: removes files from the guarded list;
/// - `booth.writable`, `booth.env_allow`: more folders commands may write, and variables (often
///   keys) passed to commands;
/// - `tools.enable`: which tools are offered, replacing your own list;
/// - `web.search_key_env`, `web.search_url`, `tape.hmac_key_env`: key names and addresses;
/// - `ui.subagent_provider`, `ui.subagent_model`, `ui.verify_max_retries`, `ui.decider_url`:
///   another provider or model, more retries, and where the dashboard sends a prompt to route it;
/// - `ui.custom_models`, `ui.keymap`: models offered in the dashboard, and what a key press does;
/// - `gain`, `routing.channels`, `routing.needle`, `anthropic.thinking`: which models are used
///   and how much they think;
/// - `routing.on_refusal`: another model, which is sent the conversation when one declines;
/// - `players`, `riff_dirs`, `rack_dirs`: agent instructions, skill folders and tool programs;
/// - `riffs.image_*`: the key, model and address image requests use.
pub const TRUSTED_PROJECT_SETTINGS: &[&[&str]] = &[
    &["gate", "hooks"],
    &["gate", "unguarded_files"],
    &["booth", "writable"],
    &["booth", "env_allow"],
    &["tools", "enable"],
    &["web", "search_key_env"],
    &["web", "search_url"],
    &["tape", "hmac_key_env"],
    &["ui", "subagent_provider"],
    &["ui", "subagent_model"],
    &["ui", "verify_max_retries"],
    &["ui", "decider_url"],
    &["ui", "custom_models"],
    &["ui", "keymap"],
    &["gain"],
    &["routing", "channels"],
    &["routing", "needle"],
    &["routing", "on_refusal"],
    &["anthropic", "thinking"],
    &["players"],
    &["riff_dirs"],
    &["riffs", "image_key_env"],
    &["riffs", "image_model"],
    &["riffs", "image_url"],
    &["rack_dirs"],
];

/// Which way a value may move without trust.
#[derive(Clone, Copy, Debug)]
enum Stricter {
    /// Only to this value.
    Is(bool),
    /// Only to this choice.
    IsText(&'static str),
    /// Down, not up. A missing or `null` value means no limit.
    AtMost,
    /// Toward the start of this list, not toward its end.
    Order(&'static [&'static str]),
}

impl Stricter {
    /// Whether the project's value may stand. `project` and `own` are typed values (defaults
    /// filled in); `own_written` is what the person's own files actually write, if anything.
    fn allows(
        self,
        project: Option<&Value>,
        own: Option<&Value>,
        own_written: Option<&Value>,
    ) -> bool {
        if project.is_some() && project == own_written {
            return true;
        }
        match self {
            Stricter::Is(safe) => project == Some(&Value::Bool(safe)) || project == own,
            // Written out, a choice can turn something on even when it is also the default: an
            // explicit `web.search: "provider"` turns on the provider's paid search tool.
            Stricter::IsText(safe) => project.and_then(Value::as_str) == Some(safe),
            Stricter::AtMost => match (number(project), number(own)) {
                (_, None) => true,
                (None, Some(_)) => false,
                (Some(project), Some(own)) => project <= own,
            },
            Stricter::Order(order) => {
                let rank = |value: Option<&Value>| {
                    value
                        .and_then(Value::as_str)
                        .and_then(|text| order.iter().position(|choice| *choice == text))
                };
                matches!((rank(project), rank(own)), (Some(p), Some(o)) if p <= o)
            }
        }
    }

    fn describe(self) -> &'static str {
        match self {
            Stricter::Is(_) | Stricter::IsText(_) | Stricter::Order(_) => "stricter_only",
            Stricter::AtMost => "lower_only",
        }
    }
}

fn number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

/// Switches and limits a project may make stricter without trust, and not looser.
/// `gate.mode` and `booth.mode` are not here: they are in [`USER_ONLY_SETTINGS`], so a project
/// file cannot set them at all, trusted or not.
const STRICTER_ONLY: &[(&[&str], Stricter)] = &[
    (&["gate", "deny_secret_reads"], Stricter::Is(true)),
    (&["gate", "hide_credentials"], Stricter::Is(true)),
    (&["gate", "dev_allowlist"], Stricter::Is(false)),
    (&["gate", "block_git_push"], Stricter::Is(true)),
    (&["gate", "block_giant_dumps"], Stricter::Is(true)),
    (
        &["booth", "network"],
        Stricter::Order(&["deny", "loopback", "allow"]),
    ),
    (&["booth", "report_shell_changes"], Stricter::Is(true)),
    (&["booth", "protect_git_dir"], Stricter::Is(true)),
    (&["tools", "output_head_bytes"], Stricter::AtMost),
    (&["tools", "output_tail_bytes"], Stricter::AtMost),
    (&["tools", "max_command_output_bytes"], Stricter::AtMost),
    (&["tools", "read_max_bytes"], Stricter::AtMost),
    (&["web", "search"], Stricter::IsText("none")),
    (&["web", "allow_private_addresses"], Stricter::Is(false)),
    (&["web", "fetch_max_bytes"], Stricter::AtMost),
    (&["riffs", "builtin"], Stricter::Is(false)),
    (&["riffs", "web"], Stricter::Is(false)),
    (&["riffs", "images"], Stricter::IsText("drawn")),
    (&["tape", "enabled"], Stricter::Is(true)),
    (&["tape", "redact"], Stricter::Is(true)),
    (&["ui", "verify_in_sandbox"], Stricter::Is(true)),
    (&["limits", "max_steps"], Stricter::AtMost),
    (&["limits", "max_parallel_tools"], Stricter::AtMost),
    (&["limits", "max_overdub_depth"], Stricter::AtMost),
    (&["limits", "idle_timeout_ms"], Stricter::AtMost),
    (&["limits", "max_identical_failures"], Stricter::AtMost),
    (&["limits", "max_cost_micro_usd"], Stricter::AtMost),
    (&["limits", "dashboard_ask_timeout_ms"], Stricter::AtMost),
];

/// Lists a project may add to without trust. Its entries join yours.
const ADD_ONLY: &[&[&str]] = &[&["gate", "guarded_files"], &["tools", "disable"]];

const RULES: &[&str] = &["gate", "rules"];
const HOOKS: &[&str] = &["gate", "hooks"];
const MCP_SERVERS: &[&str] = &["mcp", "servers"];

/// The stricter-only keys this module decides: those [`USER_ONLY_SETTINGS`] does not already
/// keep from the project file.
fn stricter_only() -> impl Iterator<Item = &'static (&'static [&'static str], Stricter)> {
    STRICTER_ONLY
        .iter()
        .filter(|(path, _)| !USER_ONLY_SETTINGS.contains(path))
}

/// Every key this module treats specially, with how a project file without trust is treated:
/// `user_only`, `needs_trust`, `stricter_only`, `lower_only`, `added_to_yours`,
/// `reject_and_ask_rules_only`, or `own_trust_and_approval`. For reports such as
/// `recode capabilities`.
pub fn project_settings_policy() -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = USER_ONLY_SETTINGS
        .iter()
        .map(|path| (path.join("."), "user_only"))
        .collect();
    out.extend(
        TRUSTED_PROJECT_SETTINGS
            .iter()
            .map(|path| (path.join("."), "needs_trust")),
    );
    out.push((RULES.join("."), "reject_and_ask_rules_only"));
    out.extend(stricter_only().map(|(path, rule)| (path.join("."), rule.describe())));
    out.extend(
        ADD_ONLY
            .iter()
            .map(|path| (path.join("."), "added_to_yours")),
    );
    out.push((MCP_SERVERS.join("."), "own_trust_and_approval"));
    out
}

/// One thing from the project file that was not applied because the file is not trusted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HeldBack {
    /// The setting, as a dotted path: `gate.hooks`.
    pub key: String,
    /// What was held back, in words: `2 hooks`, `1 allow rule`, or the key itself.
    pub what: String,
}

/// The settings to act on, from [`LoadedSettings::applied`].
#[derive(Clone, Debug, PartialEq)]
pub struct AppliedSettings {
    /// The typed settings to act on. `mcp.servers` holds only the person's own servers.
    pub settings: Settings,
    /// Keys from [`USER_ONLY_SETTINGS`] the project file tried to set. Trust does not change this.
    pub user_only: Vec<String>,
    /// What the project file set that waits for trust. Empty when the file is trusted.
    pub held_back: Vec<HeldBack>,
    /// The trust the caller reported.
    pub trust: ProjectSettingsTrust,
    merged: Value,
}

impl AppliedSettings {
    /// Whether a value is written at `path` in the settings to act on (by any file that was
    /// applied), as opposed to a default nobody wrote.
    pub fn is_set(&self, path: &[&str]) -> bool {
        value_at(&self.merged, path).is_some()
    }

    /// One sentence about keys a project may never set, or `None` when there were none.
    pub fn user_only_notice(&self) -> Option<String> {
        if self.user_only.is_empty() {
            return None;
        }
        Some(format!(
            "ignored from this project's .recode/settings.json: {}. A project cannot set these; put them in your own settings file if you want them.",
            self.user_only.join(", ")
        ))
    }

    /// One sentence about what waits for trust and how to give it, or `None` when nothing does.
    pub fn trust_notice(&self) -> Option<String> {
        if self.held_back.is_empty() {
            return None;
        }
        let items: Vec<&str> = self
            .held_back
            .iter()
            .map(|held| held.what.as_str())
            .collect();
        let list = match items.split_last() {
            Some((last, [])) => (*last).to_string(),
            Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
            None => String::new(),
        };
        let plural = items.len() > 1
            || items
                .first()
                .and_then(|item| item.split(' ').next())
                .and_then(|count| count.parse::<u64>().ok())
                .is_some_and(|count| count != 1);
        let verb = if plural { "were" } else { "was" };
        let why = match &self.trust {
            ProjectSettingsTrust::Unchecked { code } => {
                format!("trust in this project's settings could not be checked ({code})")
            }
            ProjectSettingsTrust::NotTrusted | ProjectSettingsTrust::Trusted => {
                "this project is not trusted".to_string()
            }
        };
        Some(format!(
            "{list} in .recode/settings.json {verb} not applied: {why}. Read the file, then run `recode mcp project-trust inspect` and `recode mcp project-trust grant --settings-review-id ID` with the settings_review_id it prints to trust this version of it."
        ))
    }
}

impl LoadedSettings {
    /// The settings to act on, given whether the person trusts the project file as read (see the
    /// [module](self) table). Keys in [`USER_ONLY_SETTINGS`] always come from the person's own
    /// files. Everything held back is listed, so the caller can say so instead of dropping it
    /// silently.
    pub fn applied(&self, trust: ProjectSettingsTrust) -> Result<AppliedSettings, SettingsError> {
        let project: Vec<&Value> = self
            .layers
            .iter()
            .filter(|layer| layer.source == SettingsSource::Project)
            .map(|layer| &layer.value)
            .collect();
        let decides = |path: &[&str]| self.origin_of(path) == Some(SettingsSource::Project);
        let own = self.own_layers();
        let mut merged = self.merged.clone();

        // Project MCP servers are reached only through their own trust and approval.
        if project
            .iter()
            .any(|layer| super::layer_decides(layer, MCP_SERVERS))
        {
            set_at(
                &mut merged,
                MCP_SERVERS,
                value_at(&own, MCP_SERVERS).cloned(),
            );
        }

        let mut user_only = Vec::new();
        for path in USER_ONLY_SETTINGS {
            if project
                .iter()
                .any(|layer| super::layer_decides(layer, path))
            {
                set_at(&mut merged, path, value_at(&own, path).cloned());
                user_only.push(path.join("."));
            }
        }

        let mut held_back = Vec::new();
        if !project.is_empty() && trust != ProjectSettingsTrust::Trusted {
            let own_typed = typed(&own)?;
            let current = typed(&merged)?;
            for path in TRUSTED_PROJECT_SETTINGS {
                if decides(path) && value_at(&current, path) != value_at(&own_typed, path) {
                    set_at(&mut merged, path, value_at(&own, path).cloned());
                    held_back.push(HeldBack {
                        key: path.join("."),
                        what: describe_whole(path, &project),
                    });
                }
            }
            if decides(RULES) {
                let (rules, held) = untrusted_rules(&project, &own);
                set_at(&mut merged, RULES, rules);
                held_back.extend(held);
            }
            for path in ADD_ONLY {
                if decides(path) {
                    set_at(&mut merged, path, added_to_yours(&project, &own, path));
                }
            }
            for (path, rule) in stricter_only() {
                let own_written = value_at(&own, path);
                let removes_nothing = own_written.is_none()
                    && project.iter().all(|layer| value_at(layer, path).is_none());
                if decides(path)
                    && !removes_nothing
                    && !rule.allows(
                        value_at(&current, path),
                        value_at(&own_typed, path),
                        own_written,
                    )
                {
                    set_at(&mut merged, path, value_at(&own, path).cloned());
                    held_back.push(HeldBack {
                        key: path.join("."),
                        what: path.join("."),
                    });
                }
            }
        }

        let settings = Settings::from_value(merged.clone()).map_err(invalid)?;
        Ok(AppliedSettings {
            settings,
            user_only,
            held_back,
            trust,
            merged,
        })
    }

    /// The strictest `booth.network` that the project's own file names. It holds whatever the person chose, and
    /// needs no trust. What cannot be read as one counts as `deny`.
    pub(crate) fn project_network(&self) -> Option<BoothNetwork> {
        let project = self.layers.iter();
        let project = project.filter(|layer| layer.source == SettingsSource::Project);
        let named = project
            .filter_map(|layer| value_at(&layer.value, &["booth", "network"]))
            .filter(|value| !value.is_null())
            .map(|value| serde_json::from_value(value.clone()).unwrap_or(BoothNetwork::Deny));
        named.min_by_key(|network| match network {
            BoothNetwork::Deny => 0,
            BoothNetwork::Loopback => 1,
            BoothNetwork::Allow => 2,
        })
    }

    /// The person's own files and the command-line overrides, merged, without the project file.
    fn own_layers(&self) -> Value {
        let mut own = Value::Object(Map::new());
        for layer in self
            .layers
            .iter()
            .filter(|layer| layer.source != SettingsSource::Project)
        {
            merge_json(&mut own, layer.value.clone());
        }
        drop_nulls(&mut own);
        own
    }
}

/// The project settings file under `root`, read exactly as [`super::load`] reads it, for binding
/// a trust decision to its bytes without parsing it. `Ok(None)` when there is no file.
///
/// Blocking: reads one file.
pub fn read_project_text(root: &Path) -> Result<Option<String>, SettingsError> {
    let path = project_settings_file(root);
    let refuse = |message: String| SettingsError::Io {
        path: path.clone(),
        message,
    };
    match fsutil::read_text(&path, MAX_SETTINGS_BYTES) {
        Ok(read) if read.truncated => Err(refuse(format!(
            "the file is {} bytes; the limit is {} MiB",
            read.bytes,
            MAX_SETTINGS_BYTES / (1024 * 1024)
        ))),
        Ok(read) => Ok(Some(read.text)),
        Err(ReadError::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(ReadError::Io(error)) => Err(refuse(error.to_string())),
        Err(ReadError::NotText) => Err(refuse("the file is not UTF-8 text".to_string())),
    }
}

fn typed(raw: &Value) -> Result<Value, SettingsError> {
    let settings = Settings::from_value(raw.clone()).map_err(invalid)?;
    serde_json::to_value(settings).map_err(|error| SettingsError::Invalid {
        key: String::new(),
        file: None,
        message: error.to_string(),
    })
}

fn invalid(error: recode_core::CoreError) -> SettingsError {
    SettingsError::Invalid {
        key: String::new(),
        file: None,
        message: error.to_string(),
    }
}

fn counted(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// The project layer's own list at `path`, or an empty list when it removes or does not set it.
fn project_list<'v>(project: &[&'v Value], path: &[&str]) -> Vec<&'v Value> {
    project
        .iter()
        .filter_map(|layer| value_at(layer, path))
        .filter_map(Value::as_array)
        .flatten()
        .collect()
}

fn describe_whole(path: &[&str], project: &[&Value]) -> String {
    let count = project_list(project, path).len();
    if path == HOOKS && count > 0 {
        return counted(count, "hook", "hooks");
    }
    path.join(".")
}

/// The rules in force without trust: the project's `reject` rules (without their text), then
/// the person's own rules, then the project's `ask` rules. Also what was held back.
fn untrusted_rules(project: &[&Value], own: &Value) -> (Option<Value>, Vec<HeldBack>) {
    let mut first = Vec::new();
    let mut last = Vec::new();
    let mut allow = 0;
    let mut delegate = 0;
    for rule in project_list(project, RULES) {
        match rule.get("action").and_then(Value::as_str) {
            Some("reject") => {
                let mut rule = rule.clone();
                if let Value::Object(map) = &mut rule {
                    map.remove("message");
                }
                first.push(rule);
            }
            Some("ask") => last.push(rule.clone()),
            Some("delegate") => delegate += 1,
            _ => allow += 1,
        }
    }
    let own_rules = value_at(own, RULES)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rules: Vec<Value> = first.into_iter().chain(own_rules).chain(last).collect();
    let mut held = Vec::new();
    if allow > 0 {
        held.push(HeldBack {
            key: RULES.join("."),
            what: counted(allow, "allow rule", "allow rules"),
        });
    }
    if delegate > 0 {
        held.push(HeldBack {
            key: RULES.join("."),
            what: counted(delegate, "delegate rule", "delegate rules"),
        });
    }
    let rules = (!rules.is_empty()).then_some(Value::Array(rules));
    (rules, held)
}

/// The person's own list at `path` with the project's entries added after it, each once.
fn added_to_yours(project: &[&Value], own: &Value, path: &[&str]) -> Option<Value> {
    let mut list: Vec<Value> = value_at(own, path)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for entry in project_list(project, path) {
        if !list.contains(entry) {
            list.push(entry.clone());
        }
    }
    (!list.is_empty()).then_some(Value::Array(list))
}
