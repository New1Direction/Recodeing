//! Riffs: folders of instructions and scripts, loaded only when needed.
//!
//! A riff is a directory holding `SKILL.md`, the cross-tool skill file: YAML front matter with a
//! `name` and a `description`, then Markdown. The model always sees each riff's name and
//! description ([`RiffSet::listing`]); the body is read only when the riff is loaded
//! ([`load`]), and the other files in the directory are read by the model itself when the body
//! tells it to.
//!
//! # Where riffs are looked for
//!
//! In this order. When two riffs have the same name the first one found wins and the other is
//! recorded in [`RiffSet::masked`]. The person's own directories come first, so a riff that came
//! with the project never takes the place of the person's riff of the same name;
//! [`RiffSet::shadow_notice`] says when that happened.
//!
//! | Order | Directory | [`RiffSource`] |
//! | --- | --- | --- |
//! | 1 | `~/.config/recode/riffs` ([`Dirs::user_riffs`]) | `user` |
//! | 2 | `~/.agents/skills` | `user-agents` |
//! | 3 | `~/.claude/skills` | `user-claude` |
//! | 4 | each entry of the `riff_dirs` setting, in order | `extra` |
//! | 5 | `<project>/.recode/riffs` | `project` |
//! | 6 | `<project>/.agents/skills` | `project-agents` |
//! | 7 | `<project>/.claude/skills` | `project-claude` |
//!
//! `riff_dirs` counts as the person's own: a project's settings file sets it only once the person
//! trusts that file.
//!
//! Inside each of these, a riff may sit up to five directories down. A directory that holds
//! `SKILL.md` is a riff and is not searched further.
//!
//! # Blocking
//!
//! [`discover`] walks directories and reads every `SKILL.md`; [`load`] reads one file and lists
//! one directory. Both block; call them from `tokio::task::spawn_blocking`.
//!
//! # Limits
//!
//! - Riffs are read from disk only. Nothing is fetched, installed or run here. A riff's body is
//!   instructions for the model, read as data; the files it bundles are listed, and running one
//!   is a command like any other, which goes through the gate and the booth.
//! - `allowed-tools`, `model` and the other optional fields are kept and handed to the caller.
//!   Nothing in this module enforces them.
//! - MCP servers bundled with a skill (`mcp.json`, `mcpServers`) are not started. `mcpServers`
//!   stays in [`Riff::extra`] for whoever wants it.
//! - A `SKILL.md` larger than 1 MiB is skipped. [`load`] lists at most 200 bundled files.
//! - Only the project root is searched for project riffs, not its parent directories.
//! - A project riff location, riff folder or `SKILL.md` that is a link to somewhere outside the
//!   project is skipped with a `riff_outside_project` warning. Links inside the project, and in
//!   your own locations, are followed. A riff's bundled files are listed by name wherever they
//!   lead.

use crate::frontmatter;
use crate::fsutil::{self, ReadError};
use crate::warning::Warning;
use recode_core::Coded;
use recode_core::names::{PROJECT_DIR, RIFF_FILE};
use recode_core::paths::Dirs;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet, btree_map::Entry};
use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// How many directories below a search root a riff may sit.
pub const MAX_NESTING: usize = 5;
/// The longest riff name.
pub const MAX_NAME_CHARS: usize = 64;
/// Descriptions longer than this draw a warning and are cut in [`RiffSet::listing`].
pub const MAX_DESCRIPTION_CHARS: usize = 1024;
const MAX_RIFF_FILE_BYTES: u64 = 1024 * 1024;
const MAX_LISTED_FILES: usize = 200;
const FILE_WALK_DEPTH: usize = 6;
const FILE_WALK_ENTRIES: usize = 5_000;

/// Which search location a riff was found in. Earlier variants win a name clash, so every one of
/// the person's own locations wins over every project location.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RiffSource {
    /// The user's riffs in the config directory.
    User,
    /// `~/.agents/skills`.
    UserAgents,
    /// `~/.claude/skills`.
    UserClaude,
    /// A directory named in the `riff_dirs` setting.
    Extra,
    /// `<project>/.recode/riffs`.
    Project,
    /// `<project>/.agents/skills`.
    ProjectAgents,
    /// `<project>/.claude/skills`.
    ProjectClaude,
}

impl RiffSource {
    /// The name used in listings: `project`, `project-agents`, `project-claude`, `user`,
    /// `user-agents`, `user-claude` or `extra`.
    pub fn as_str(self) -> &'static str {
        match self {
            RiffSource::Project => "project",
            RiffSource::ProjectAgents => "project-agents",
            RiffSource::ProjectClaude => "project-claude",
            RiffSource::User => "user",
            RiffSource::UserAgents => "user-agents",
            RiffSource::UserClaude => "user-claude",
            RiffSource::Extra => "extra",
        }
    }

    /// Whether the riff came with the project rather than from the user's own directories.
    pub fn is_project(self) -> bool {
        matches!(
            self,
            RiffSource::Project | RiffSource::ProjectAgents | RiffSource::ProjectClaude
        )
    }
}

impl fmt::Display for RiffSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One riff, as found on disk. Holds the front matter only; the body is read by [`load`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Riff {
    /// The name from the front matter. Lowercase letters, digits and hyphens.
    pub name: String,
    /// What the riff does and when to use it. Shown to the model.
    pub description: String,
    pub source: RiffSource,
    /// The riff's directory. Paths in the body are relative to it.
    pub dir: PathBuf,
    /// The `SKILL.md` file.
    pub file: PathBuf,
    /// `argument-hint`: a few words on what arguments the riff takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
    /// `model`: the model the riff would like to run on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `allowed-tools`, as a list. Written either as a YAML list or as one string separated by
    /// spaces or commas, for example `Bash(git:*) Read`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// `compatibility`: what the riff needs from its surroundings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<String>,
    /// The `metadata` map, values as written.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub metadata: Map<String, Value>,
    /// Every other front-matter key, values as written.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub extra: Map<String, Value>,
}

/// A riff that lost a name clash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MaskedRiff {
    pub name: String,
    /// The directory of the riff that is used.
    pub kept: PathBuf,
    pub kept_source: RiffSource,
    /// The directory of the riff that is hidden.
    pub hidden: PathBuf,
    pub hidden_source: RiffSource,
}

/// Everything [`discover`] found.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct RiffSet {
    /// The riffs in use, sorted by name.
    pub riffs: Vec<Riff>,
    /// Riffs hidden by another of the same name.
    pub masked: Vec<MaskedRiff>,
    /// Riffs that were skipped, and smaller complaints about riffs that were kept.
    pub warnings: Vec<Warning>,
}

/// Why a riff could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RiffError {
    #[error("no riff named `{name}`")]
    NotFound { name: String },
    #[error("could not read `{}`: {message}", .path.display())]
    Io { path: PathBuf, message: String },
    /// The file was fine when it was discovered and is not a riff any more.
    #[error("`{}` is not a usable riff: {message}", .path.display())]
    Malformed { path: PathBuf, message: String },
}

impl Coded for RiffError {
    fn code(&self) -> &'static str {
        match self {
            RiffError::NotFound { .. } => "riff_not_found",
            RiffError::Io { .. } => "riff_io",
            RiffError::Malformed { .. } => "riff_malformed",
        }
    }
}

/// Whether `name` may be a riff name: 1 to 64 characters, each a lowercase ASCII letter, a digit
/// or a hyphen.
pub fn valid_riff_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_CHARS
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Maximum size of an explicitly selected skill document, including front matter.
pub const MAX_SELECTED_RIFF_BYTES: usize = 64 * 1024;
/// Maximum size of a selected skill's normalized description.
pub const MAX_SELECTED_DESCRIPTION_BYTES: usize = 1024;

/// A selected skill parsed from a caller-supplied snapshot, without reading or running files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedRiff {
    pub name: String,
    pub description: String,
    pub body: String,
}

/// An explicitly selected skill could not be interpreted safely.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("selected skill is invalid: {0}")]
pub struct SelectedRiffError(pub &'static str);

impl Coded for SelectedRiffError {
    fn code(&self) -> &'static str {
        "selected_riff_invalid"
    }
}

/// Parse one bounded skill snapshot. Unlike discovery, this performs no filesystem access and
/// requires valid YAML rather than the lenient fallback. YAML nesting, nodes and events are
/// bounded; anchors, aliases and merge keys are refused. Only descriptive standard fields are
/// accepted; other top-level fields are refused rather than silently ignoring tool or model rules.
pub fn parse_selected(text: &str) -> Result<SelectedRiff, SelectedRiffError> {
    if text.len() > MAX_SELECTED_RIFF_BYTES || text.contains('\0') {
        return Err(SelectedRiffError(
            "the document is too large or contains a NUL",
        ));
    }
    let split = frontmatter::split(text).ok_or(SelectedRiffError("missing front matter"))?;
    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_depth: 16,
            flow_nesting_limit: 16,
            max_events: 2048,
            max_nodes: 1024,
            max_aliases: 0,
            max_anchors: 0,
            max_documents: 1,
            max_total_scalar_bytes: MAX_SELECTED_RIFF_BYTES,
            max_total_comment_bytes: MAX_SELECTED_RIFF_BYTES,
        },
        merge_keys: serde_saphyr::options::MergeKeyPolicy::Error,
    };
    let parsed: Value = serde_saphyr::from_str_with_options(split.yaml, options)
        .map_err(|_| SelectedRiffError("front matter is invalid or exceeds YAML limits"))?;
    let map = parsed
        .as_object()
        .ok_or(SelectedRiffError("front matter must be a mapping"))?;
    if map.keys().any(|key| {
        !matches!(
            key.as_str(),
            "name" | "description" | "license" | "compatibility" | "metadata"
        )
    }) {
        return Err(SelectedRiffError(
            "unsupported front matter field; tool and model settings are not enforced",
        ));
    }
    let name = map
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| valid_riff_name(name))
        .ok_or(SelectedRiffError(
            "name must be lowercase letters, digits or hyphens",
        ))?;
    let description = map
        .get("description")
        .and_then(Value::as_str)
        .ok_or(SelectedRiffError("description must be text"))?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if description.is_empty() || description.len() > MAX_SELECTED_DESCRIPTION_BYTES
        || description.chars().any(|ch| ch.is_control() || matches!(ch,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return Err(SelectedRiffError("description must be a short, safe line"));
    }
    let body = split.body.trim();
    if body.is_empty() {
        return Err(SelectedRiffError("the skill has no body"));
    }
    Ok(SelectedRiff {
        name: name.to_owned(),
        description,
        body: body.to_owned(),
    })
}

/// The directories searched for riffs, in precedence order. Missing directories are included;
/// [`discover`] skips them. Entries of `extra_dirs` may start with `~/`; relative ones are taken
/// from the project root when there is one.
pub fn roots(
    dirs: &Dirs,
    project_root: Option<&Path>,
    extra_dirs: &[String],
) -> Vec<(RiffSource, PathBuf)> {
    let mut out = vec![(RiffSource::User, dirs.user_riffs())];
    out.push((RiffSource::UserAgents, dirs.home.join(".agents/skills")));
    out.push((RiffSource::UserClaude, dirs.home.join(".claude/skills")));
    for extra in extra_dirs {
        let extra = extra.trim();
        if extra.is_empty() {
            continue;
        }
        let Some(path) = fsutil::expand_home(extra, &dirs.home) else {
            continue;
        };
        let path = match project_root {
            Some(root) if path.is_relative() => root.join(path),
            _ => path,
        };
        out.push((RiffSource::Extra, path));
    }
    if let Some(root) = project_root {
        out.push((RiffSource::Project, root.join(PROJECT_DIR).join("riffs")));
        out.push((RiffSource::ProjectAgents, root.join(".agents/skills")));
        out.push((RiffSource::ProjectClaude, root.join(".claude/skills")));
    }
    out
}

/// The `SKILL.md` in `dir`, if it has one. `skill.md` is accepted too.
fn riff_file(dir: &Path) -> Option<PathBuf> {
    [RIFF_FILE.to_string(), RIFF_FILE.to_ascii_lowercase()]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

#[derive(Default)]
struct Scan {
    /// The project root, resolved: project riffs are read only from inside it.
    project_real: Option<PathBuf>,
    seen_dirs: HashSet<PathBuf>,
    by_name: BTreeMap<String, Riff>,
    masked: Vec<MaskedRiff>,
    warnings: Vec<Warning>,
}

impl Scan {
    fn root(&mut self, root: &Path, source: RiffSource) {
        match std::fs::metadata(root) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                self.warnings.push(
                    Warning::new("riff_dir_unreadable", "riff directory is not a directory")
                        .at(root),
                );
                return;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => return,
            Err(error) => {
                self.warnings.push(
                    Warning::new(
                        "riff_dir_unreadable",
                        format!("riff directory could not be read ({error})"),
                    )
                    .at(root),
                );
                return;
            }
        }
        if self.leads_outside(root, source) || !self.seen_dirs.insert(fsutil::canonical(root)) {
            return;
        }
        if let Some(file) = riff_file(root) {
            if !self.leads_outside(&file, source) {
                self.add(root, &file, source);
            }
            return;
        }
        self.dir(root, source, 1);
    }

    /// Whether `path` came with the project but is, or goes through, a link to somewhere
    /// outside it. A repository can commit such a link to any folder or file of the reader's;
    /// it is not read, and a warning says so.
    fn leads_outside(&mut self, path: &Path, source: RiffSource) -> bool {
        if !source.is_project() {
            return false;
        }
        let inside = self
            .project_real
            .as_ref()
            .is_some_and(|project| fsutil::canonical(path).starts_with(project));
        if !inside {
            self.warnings.push(
                Warning::new(
                    "riff_outside_project",
                    "project riff skipped: it is a link to somewhere outside the project",
                )
                .at(path),
            );
        }
        !inside
    }

    /// Look at the children of `dir`, which sit `level` directories below the search root. The
    /// recursion stops at [`MAX_NESTING`].
    fn dir(&mut self, dir: &Path, source: RiffSource, level: usize) {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) => {
                self.warnings.push(
                    Warning::new(
                        "riff_dir_unreadable",
                        format!("riff directory could not be read ({error})"),
                    )
                    .at(dir),
                );
                return;
            }
        };
        let mut names: Vec<_> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .collect();
        names.sort();
        for name in names {
            let shown = name.to_string_lossy();
            if shown == ".git" || shown == "node_modules" {
                continue;
            }
            let child = dir.join(&name);
            if !child.is_dir()
                || self.leads_outside(&child, source)
                || !self.seen_dirs.insert(fsutil::canonical(&child))
            {
                continue;
            }
            if let Some(file) = riff_file(&child) {
                if !self.leads_outside(&file, source) {
                    self.add(&child, &file, source);
                }
            } else if level < MAX_NESTING {
                self.dir(&child, source, level + 1);
            }
        }
    }

    fn add(&mut self, dir: &Path, file: &Path, source: RiffSource) {
        let riff = match parse(dir, file, source, &mut self.warnings) {
            Ok(riff) => riff,
            Err(warning) => {
                self.warnings.push(warning);
                return;
            }
        };
        match self.by_name.entry(riff.name.clone()) {
            Entry::Vacant(slot) => {
                slot.insert(riff);
            }
            Entry::Occupied(kept) => self.masked.push(MaskedRiff {
                name: riff.name,
                kept: kept.get().dir.clone(),
                kept_source: kept.get().source,
                hidden: riff.dir,
                hidden_source: source,
            }),
        }
    }
}

/// `argument-hint` as text. `argument-hint: [issue-number]` is a YAML list, so a list is written
/// back the way it was typed.
fn hint_text(value: &Value) -> Option<String> {
    match value {
        Value::Array(items) => {
            let items: Vec<String> = items.iter().filter_map(frontmatter::text_of).collect();
            Some(format!("[{}]", items.join(", ")))
        }
        other => frontmatter::text_of(other),
    }
}

/// `allowed-tools` as a list. A string is split on spaces and commas that are not inside
/// parentheses, so `Bash(git commit:*) Read` is two tools.
fn tool_list(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(frontmatter::text_of)
            .filter(|item| !item.is_empty())
            .collect(),
        Value::String(text) => {
            let mut tools = Vec::new();
            let mut current = String::new();
            let mut depth = 0usize;
            for c in text.chars() {
                match c {
                    '(' => {
                        depth += 1;
                        current.push(c);
                    }
                    ')' => {
                        depth = depth.saturating_sub(1);
                        current.push(c);
                    }
                    c if depth == 0 && (c == ',' || c.is_whitespace()) => {
                        if !current.is_empty() {
                            tools.push(std::mem::take(&mut current));
                        }
                    }
                    c => current.push(c),
                }
            }
            if !current.is_empty() {
                tools.push(current);
            }
            tools
        }
        _ => Vec::new(),
    }
}

/// Take a scalar field out of the front matter. A value that is not a scalar is left where it
/// is, so it ends up in `extra` as written.
fn take_text(map: &mut Map<String, Value>, names: &[&str]) -> Option<String> {
    let name = names.iter().find(|name| map.contains_key(**name))?;
    let text = frontmatter::text_of(map.get(*name)?)?;
    map.remove(*name);
    Some(text)
}

fn skipped(code: &'static str, file: &Path, message: impl fmt::Display) -> Warning {
    Warning::new(code, format!("riff skipped: {message}")).at(file)
}

/// Read a riff's front matter. `Err` is the warning that explains why the riff is skipped.
fn parse(
    dir: &Path,
    file: &Path,
    source: RiffSource,
    warnings: &mut Vec<Warning>,
) -> Result<Riff, Warning> {
    let text = match fsutil::read_text(file, MAX_RIFF_FILE_BYTES) {
        Ok(read) if read.truncated => {
            return Err(skipped(
                "riff_too_large",
                file,
                format!("the file is {} bytes; the limit is 1 MiB", read.bytes),
            ));
        }
        Ok(read) => read.text,
        Err(ReadError::Io(error)) => {
            return Err(skipped(
                "riff_unreadable",
                file,
                format!("the file could not be read ({error})"),
            ));
        }
        Err(ReadError::NotText) => {
            return Err(skipped(
                "riff_unreadable",
                file,
                "the file is not UTF-8 text",
            ));
        }
    };
    let Some(split) = frontmatter::split(&text) else {
        return Err(skipped(
            "riff_no_front_matter",
            file,
            "the file must start with a `---` block that gives `name` and `description`",
        ));
    };
    let parsed = frontmatter::parse(split.yaml).map_err(|reason| {
        skipped(
            "riff_bad_front_matter",
            file,
            format!("the front matter could not be read ({reason})"),
        )
        .position(2, 1)
    })?;
    let mut map = parsed.map;

    let Some(name) = take_text(&mut map, &["name"]).filter(|name| !name.is_empty()) else {
        return Err(skipped(
            "riff_missing_name",
            file,
            "the front matter has no `name`",
        ));
    };
    if !valid_riff_name(&name) {
        return Err(skipped(
            "riff_bad_name",
            file,
            format!(
                "the name `{name}` must be lowercase letters, digits and hyphens, at most {MAX_NAME_CHARS} characters"
            ),
        ));
    }
    let Some(description) =
        take_text(&mut map, &["description"]).filter(|description| !description.is_empty())
    else {
        return Err(skipped(
            "riff_missing_description",
            file,
            "the front matter has no `description`",
        ));
    };

    // From here on the riff is kept; what follows are complaints only.
    if let Some(reason) = parsed.lenient {
        warnings.push(
            Warning::new(
                "riff_front_matter_lenient",
                format!(
                    "the front matter is not valid YAML and was read line by line; put quotes around values that contain `:` ({reason})"
                ),
            )
            .at(file)
            .position(2, 1),
        );
    }
    let dir_name = fsutil::canonical(dir)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let own_name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    if dir_name.as_deref() != Some(name.as_str()) && own_name.as_deref() != Some(name.as_str()) {
        warnings.push(
            Warning::new(
                "riff_name_mismatch",
                format!(
                    "the name `{name}` should be the same as the directory name `{}`",
                    own_name.unwrap_or_default()
                ),
            )
            .at(file),
        );
    }
    if name.starts_with('-') || name.ends_with('-') || name.contains("--") {
        warnings.push(
            Warning::new(
                "riff_name_style",
                format!("the name `{name}` should not start or end with a hyphen or contain `--`"),
            )
            .at(file),
        );
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        warnings.push(
            Warning::new(
                "riff_description_long",
                format!(
                    "the description is longer than {MAX_DESCRIPTION_CHARS} characters; listings show only the beginning"
                ),
            )
            .at(file),
        );
    }

    let argument_hint = frontmatter::take(&mut map, &["argument-hint", "argument_hint"])
        .as_ref()
        .and_then(hint_text)
        .filter(|hint| !hint.is_empty());
    let model = take_text(&mut map, &["model"]).filter(|model| !model.is_empty());
    let allowed_tools = frontmatter::take(&mut map, &["allowed-tools", "allowed_tools"])
        .as_ref()
        .map(tool_list)
        .unwrap_or_default();
    let license = take_text(&mut map, &["license"]).filter(|license| !license.is_empty());
    let compatibility = take_text(&mut map, &["compatibility"]).filter(|text| !text.is_empty());
    let metadata = match map.remove("metadata") {
        Some(Value::Object(metadata)) => metadata,
        Some(other) => {
            map.insert("metadata".to_string(), other);
            Map::new()
        }
        None => Map::new(),
    };

    Ok(Riff {
        name,
        description,
        source,
        dir: dir.to_path_buf(),
        file: file.to_path_buf(),
        argument_hint,
        model,
        allowed_tools,
        license,
        compatibility,
        metadata,
        extra: map,
    })
}

/// Find every riff. Never fails: riffs that cannot be used are skipped and explained in
/// [`RiffSet::warnings`].
///
/// `project_root` is the directory that holds `.recode/`; `extra_dirs` is the `riff_dirs`
/// setting. Blocking: walks each search directory up to five levels down.
pub fn discover(dirs: &Dirs, project_root: Option<&Path>, extra_dirs: &[String]) -> RiffSet {
    let mut scan = Scan {
        project_real: project_root.map(fsutil::canonical),
        ..Scan::default()
    };
    for (source, root) in roots(dirs, project_root, extra_dirs) {
        scan.root(&root, source);
    }
    RiffSet {
        riffs: scan.by_name.into_values().collect(),
        masked: scan.masked,
        warnings: scan.warnings,
    }
}

fn one_line(text: &str, max_chars: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= max_chars {
        return joined;
    }
    let mut cut: String = joined.chars().take(max_chars.saturating_sub(3)).collect();
    cut.push_str("...");
    cut
}

impl RiffSet {
    /// One sentence when a project riff was not used because one of the person's own riffs has
    /// the same name, or `None` when that did not happen. Names are listed once each, sorted.
    pub fn shadow_notice(&self) -> Option<String> {
        let names: BTreeSet<&str> = self
            .masked
            .iter()
            .filter(|masked| masked.hidden_source.is_project() && !masked.kept_source.is_project())
            .map(|masked| masked.name.as_str())
            .collect();
        if names.is_empty() {
            return None;
        }
        let names: Vec<&str> = names.into_iter().collect();
        Some(format!(
            "Kept your own skill for {}: this project's skill with the same name was not loaded.",
            names.join(", ")
        ))
    }

    /// The riff with this name.
    pub fn get(&self, name: &str) -> Option<&Riff> {
        self.riffs.iter().find(|riff| riff.name == name)
    }

    /// One line per riff, `- name: description`, sorted by name, for the system prompt. Each
    /// description is put on one line and cut at 1024 characters. Empty when there are no riffs.
    /// The text depends only on the riffs, so it is stable from one request to the next.
    pub fn listing(&self) -> String {
        let mut out = String::new();
        for riff in &self.riffs {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!(
                "- {}: {}",
                riff.name,
                one_line(&riff.description, MAX_DESCRIPTION_CHARS)
            ));
        }
        out
    }

    /// [`load`] the riff with this name.
    pub fn load(&self, name: &str, arguments: Option<&str>) -> Result<LoadedRiff, RiffError> {
        let riff = self.get(name).ok_or_else(|| RiffError::NotFound {
            name: name.to_string(),
        })?;
        load(riff, arguments)
    }
}

/// A riff's body, ready to put into the conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LoadedRiff {
    pub name: String,
    /// The riff's directory. Paths in `body` and `files` are relative to it.
    pub dir: PathBuf,
    /// The Markdown after the front matter, with `$ARGUMENTS` and `{baseDir}` filled in.
    pub body: String,
    /// The other files in the riff's directory, as `/`-separated relative paths, sorted.
    pub files: Vec<String>,
    /// The directory holds more files than are listed.
    pub files_truncated: bool,
}

impl LoadedRiff {
    /// The text handed to the model: the riff's name and directory, its body, then the list of
    /// bundled files so the model knows what it can read or run.
    pub fn render(&self) -> String {
        let dir = self.dir.display();
        let mut out = format!("Riff: {}\nDirectory: {dir}\n\n{}", self.name, self.body);
        if !self.files.is_empty() {
            out.push_str(&format!(
                "\n\nFiles in this riff (paths are relative to {dir}):"
            ));
            for file in &self.files {
                out.push_str("\n- ");
                out.push_str(file);
            }
            if self.files_truncated {
                out.push_str(&format!(
                    "\n(only the first {MAX_LISTED_FILES} are listed; list the directory to see the rest)"
                ));
            }
        }
        out
    }
}

/// Read a riff's body and list its bundled files.
///
/// - `{baseDir}` in the body becomes the riff's directory.
/// - `$ARGUMENTS` becomes `arguments` (nothing, when there are none). When arguments are given
///   and the body has no `$ARGUMENTS`, they are added at the end as `Arguments: ...`, so they
///   are never dropped.
///
/// The file is read again each time, so an edited riff takes effect without a restart.
/// Blocking: reads one file and walks one directory.
pub fn load(riff: &Riff, arguments: Option<&str>) -> Result<LoadedRiff, RiffError> {
    let text = match fsutil::read_text(&riff.file, MAX_RIFF_FILE_BYTES) {
        Ok(read) if read.truncated => {
            return Err(RiffError::Malformed {
                path: riff.file.clone(),
                message: format!("the file is {} bytes; the limit is 1 MiB", read.bytes),
            });
        }
        Ok(read) => read.text,
        Err(ReadError::Io(error)) => {
            return Err(RiffError::Io {
                path: riff.file.clone(),
                message: error.to_string(),
            });
        }
        Err(ReadError::NotText) => {
            return Err(RiffError::Malformed {
                path: riff.file.clone(),
                message: "the file is not UTF-8 text".to_string(),
            });
        }
    };
    let Some(split) = frontmatter::split(&text) else {
        return Err(RiffError::Malformed {
            path: riff.file.clone(),
            message: "the file no longer starts with a `---` block".to_string(),
        });
    };

    let arguments = arguments.map(str::trim).unwrap_or("");
    let mut body = split
        .body
        .trim_start_matches(['\r', '\n'])
        .trim_end()
        .replace("{baseDir}", &riff.dir.display().to_string());
    if body.contains("$ARGUMENTS") {
        body = body.replace("$ARGUMENTS", arguments);
    } else if !arguments.is_empty() {
        body.push_str("\n\nArguments: ");
        body.push_str(arguments);
    }

    let own_file = riff.file.file_name();
    let walk = fsutil::walk_files(&riff.dir, FILE_WALK_DEPTH, FILE_WALK_ENTRIES, &|name| {
        name == ".git" || name == "node_modules"
    });
    let mut files: Vec<String> = walk
        .files
        .iter()
        .filter(|relative| Some(relative.as_os_str()) != own_file)
        .map(|relative| fsutil::slash_path(relative))
        .collect();
    let files_truncated = walk.truncated || files.len() > MAX_LISTED_FILES;
    files.truncate(MAX_LISTED_FILES);

    Ok(LoadedRiff {
        name: riff.name.clone(),
        dir: riff.dir.clone(),
        body,
        files,
        files_truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_are_checked() {
        assert!(valid_riff_name("pdf-tools"));
        assert!(valid_riff_name("a1"));
        assert!(valid_riff_name(&"a".repeat(64)));
        assert!(!valid_riff_name(""));
        assert!(!valid_riff_name(&"a".repeat(65)));
        assert!(!valid_riff_name("Pdf"));
        assert!(!valid_riff_name("pdf_tools"));
        assert!(!valid_riff_name("pdf tools"));
        assert!(!valid_riff_name("plugin:skill"));
        assert!(!valid_riff_name("naïve"));
    }

    #[test]
    fn selected_skill_requires_bounded_unambiguous_front_matter() {
        let parsed = parse_selected("---\nname: review\ndescription: >\n  Review changes\n  carefully\nmetadata: {source: example}\n---\nInspect the diff.").unwrap();
        assert_eq!(parsed.name, "review");
        assert_eq!(parsed.description, "Review changes carefully");
        assert_eq!(parsed.body, "Inspect the diff.");
        for document in [
            "---\nname: a\nname: b\ndescription: duplicate\n---\nBody",
            "---\nname: A\ndescription: invalid\n---\nBody",
            "---\nname: a\ndescription: unsafe\u{202e}\n---\nBody",
            "---\nname: a\ndescription: okay\n---\n",
            "---\nname: a\ndescription: okay\n---\nbody\0hidden",
            "---\nname: a\ndescription: &d okay\nother: *d\n---\nBody",
            "---\nname: a\ndescription: okay\nallowed-tools: [Read]\n---\nBody",
            "---\nname: a\ndescription: okay\nmodel: other\n---\nBody",
        ] {
            assert!(parse_selected(document).is_err(), "{document:?}");
        }
        assert!(parse_selected(&"x".repeat(MAX_SELECTED_RIFF_BYTES + 1)).is_err());
        let deep = format!(
            "---\nname: a\ndescription: okay\nmetadata: {}0{}\n---\nBody",
            "[".repeat(20),
            "]".repeat(20)
        );
        assert!(parse_selected(&deep).is_err());
    }

    #[test]
    fn allowed_tools_split_outside_parentheses() {
        assert_eq!(
            tool_list(&json!("Bash(git commit:*) Read, Grep")),
            ["Bash(git commit:*)", "Read", "Grep"]
        );
        assert_eq!(
            tool_list(&json!(["Read", "Bash(jq:*)"])),
            ["Read", "Bash(jq:*)"]
        );
        assert!(tool_list(&json!(3)).is_empty());
        assert!(tool_list(&json!("  ")).is_empty());
    }

    #[test]
    fn argument_hints_keep_their_brackets() {
        assert_eq!(
            hint_text(&json!(["issue-number"])),
            Some("[issue-number]".into())
        );
        assert_eq!(
            hint_text(&json!("<file> [mode]")),
            Some("<file> [mode]".into())
        );
    }

    #[test]
    fn descriptions_are_put_on_one_line() {
        assert_eq!(one_line("a\n  b\tc", 100), "a b c");
        assert_eq!(one_line("abcdefghij", 8), "abcde...");
    }

    #[test]
    fn sources_have_stable_names() {
        assert_eq!(RiffSource::ProjectAgents.to_string(), "project-agents");
        assert_eq!(
            serde_json::to_value(RiffSource::UserClaude).unwrap(),
            json!("user-claude")
        );
        assert!(RiffSource::Project.is_project());
        assert!(!RiffSource::Extra.is_project());
        assert!(RiffSource::User < RiffSource::Project);
        assert!(RiffSource::Extra < RiffSource::Project);
    }
}
