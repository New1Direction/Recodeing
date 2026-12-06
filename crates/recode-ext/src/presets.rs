//! Presets: reusable prompts stored as Markdown files.
//!
//! A preset is a `.md` file in `<project>/.recode/presets` or in the user's presets directory
//! ([`Dirs::user_presets`]). The file name without `.md` is the preset's name. When both
//! directories have a preset of the same name, ignoring case, the person's own one is used: a
//! project cannot change what one of their presets sends. [`PresetSet::shadow_notice`] says when
//! that happened. A project preset's name must be ASCII, so a look-alike letter cannot pass for
//! one of the person's names. [`PresetSet::get`] ignores case too.
//!
//! The file may start with YAML front matter giving a `description` and an `argument-hint`.
//! Everything after it is the prompt. Before the prompt is sent, placeholders are filled in:
//!
//! | Placeholder | Becomes |
//! | --- | --- |
//! | `$ARGUMENTS` | Everything typed after the preset's name |
//! | `$1` to `$9` | The first to ninth word of that. Quotes group words: `"two words"` is one |
//!
//! A preset with no placeholder gets the arguments added at the end, so they are never dropped.
//!
//! # Blocking
//!
//! [`discover`] reads every preset file. It blocks; call it from `tokio::task::spawn_blocking`.
//! Expanding a preset afterwards touches no files.
//!
//! # Limits
//!
//! - Presets are plain text. A preset cannot run a command or pull in another file.
//! - Only files directly inside the two directories are read; subdirectories are not.
//! - There is no way to write a literal `$1` or `$ARGUMENTS` in a preset body.
//! - A file larger than 256 KiB is skipped.
//! - A preset file may be a symlink. One that leads to a file that looks like it holds secrets
//!   (the same list charts use: `.ssh/`, `.aws/`, `.env`, `*.pem`, ...) or into the data directory
//!   is skipped with a `preset_guarded` warning. A project preset that leads outside the project
//!   (the file, or the presets directory itself, is a link to somewhere else) is skipped with a
//!   `preset_outside_project` warning. Your own presets may link anywhere else.
//! - A project preset may still link to any other file inside the project, and is read at the time
//!   [`discover`] runs: the check and the read can race with a link being swapped.
//! - Bodies are read once, by [`discover`]. Call it again to pick up edits.

use crate::frontmatter;
use crate::fsutil::{self, ReadError};
use crate::guard;
use crate::warning::Warning;
use recode_core::Coded;
use recode_core::paths::{Dirs, project_dir};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const MAX_PRESET_BYTES: u64 = 256 * 1024;
const MAX_NAME_CHARS: usize = 64;

/// Which directory a preset came from. `User` wins a name clash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetSource {
    /// The user's presets in the config directory.
    User,
    /// `<project>/.recode/presets`.
    Project,
}

impl PresetSource {
    /// `project` or `user`.
    pub fn as_str(self) -> &'static str {
        match self {
            PresetSource::Project => "project",
            PresetSource::User => "user",
        }
    }
}

/// One saved prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Preset {
    /// The file name without `.md`.
    pub name: String,
    /// `description` from the front matter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `argument-hint` from the front matter: a few words on what to type after the name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
    pub source: PresetSource,
    pub path: PathBuf,
    /// The prompt, with placeholders still in it.
    pub body: String,
}

impl Preset {
    /// The prompt with `arguments` filled in. See [`substitute`].
    pub fn expand(&self, arguments: &str) -> String {
        substitute(&self.body, arguments)
    }

    /// One line for a listing: the description, or else the first line of the prompt with any
    /// leading `#` removed, cut at 80 characters.
    pub fn summary(&self) -> String {
        let line = match &self.description {
            Some(description) => description.as_str(),
            None => self
                .body
                .lines()
                .map(|line| line.trim().trim_start_matches('#').trim())
                .find(|line| !line.is_empty())
                .unwrap_or(""),
        };
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.chars().count() <= 80 {
            return line;
        }
        let mut cut: String = line.chars().take(77).collect();
        cut.push_str("...");
        cut
    }
}

/// A preset hidden by another whose name is the same, ignoring case, found earlier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MaskedPreset {
    /// The name of the preset that is used.
    pub name: String,
    /// The file that is used.
    pub kept: PathBuf,
    pub kept_source: PresetSource,
    /// The file that is hidden.
    pub hidden: PathBuf,
    pub hidden_source: PresetSource,
}

/// Everything [`discover`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PresetSet {
    /// The presets in use, sorted by name.
    pub presets: Vec<Preset>,
    /// Presets not used because one of the same name was found first: a project preset hidden
    /// by one of the person's own.
    pub masked: Vec<MaskedPreset>,
    /// Files that were skipped, and why.
    pub warnings: Vec<Warning>,
}

/// Why a preset could not be expanded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PresetError {
    #[error("no preset named `{name}`")]
    NotFound { name: String },
}

impl Coded for PresetError {
    fn code(&self) -> &'static str {
        match self {
            PresetError::NotFound { .. } => "preset_not_found",
        }
    }
}

impl PresetSet {
    /// One line naming the project presets that were not used because one of the person's own
    /// has the same name, or `None` when there were none.
    pub fn shadow_notice(&self) -> Option<String> {
        let names: BTreeSet<&str> = self
            .masked
            .iter()
            .filter(|masked| {
                masked.kept_source == PresetSource::User
                    && masked.hidden_source == PresetSource::Project
            })
            .map(|masked| masked.name.as_str())
            .collect();
        if names.is_empty() {
            return None;
        }
        Some(format!(
            "Kept your own preset for {}: this project's preset with the same name was not loaded.",
            names.into_iter().collect::<Vec<_>>().join(", ")
        ))
    }

    /// The preset with this name, ignoring case, as a clash is judged.
    pub fn get(&self, name: &str) -> Option<&Preset> {
        let wanted = fold(name);
        self.presets
            .iter()
            .find(|preset| fold(&preset.name) == wanted)
    }

    /// The named preset's prompt with `arguments` filled in.
    pub fn expand(&self, name: &str, arguments: &str) -> Result<String, PresetError> {
        self.get(name)
            .map(|preset| preset.expand(arguments))
            .ok_or_else(|| PresetError::NotFound {
                name: name.to_string(),
            })
    }
}

/// A name as clashes are judged and presets are looked up: without regard to case.
fn fold(name: &str) -> String {
    name.to_lowercase()
}

/// Whether `name` may be a preset name: 1 to 64 characters, starting with a letter or digit, then
/// letters, digits, `-`, `_` or `.`. No spaces, so a name is always one word on the prompt line.
/// A project preset's name must also be ASCII; see [`discover`].
pub fn valid_preset_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(first) if first.is_alphanumeric())
        && name.chars().count() <= MAX_NAME_CHARS
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The directories presets are read from, in precedence order: the person's own first.
pub fn roots(dirs: &Dirs, project_root: Option<&Path>) -> Vec<(PresetSource, PathBuf)> {
    let user = (PresetSource::User, dirs.user_presets());
    let project =
        project_root.map(|root| (PresetSource::Project, project_dir(root).join("presets")));
    std::iter::once(user).chain(project).collect()
}

fn skipped(code: &'static str, file: &Path, message: impl std::fmt::Display) -> Warning {
    Warning::new(code, format!("preset skipped: {message}")).at(file)
}

fn read_preset(
    path: &Path,
    name: String,
    source: PresetSource,
    warnings: &mut Vec<Warning>,
) -> Result<Preset, Warning> {
    let text = match fsutil::read_text(path, MAX_PRESET_BYTES) {
        Ok(read) if read.truncated => {
            return Err(skipped(
                "preset_too_large",
                path,
                format!("the file is {} bytes; the limit is 256 KiB", read.bytes),
            ));
        }
        Ok(read) => read.text,
        Err(ReadError::Io(error)) => {
            return Err(skipped(
                "preset_unreadable",
                path,
                format!("the file could not be read ({error})"),
            ));
        }
        Err(ReadError::NotText) => {
            return Err(skipped(
                "preset_unreadable",
                path,
                "the file is not UTF-8 text",
            ));
        }
    };

    let mut description = None;
    let mut argument_hint = None;
    let mut body = text.as_str();
    if let Some(split) = frontmatter::split(&text) {
        match frontmatter::parse(split.yaml) {
            Ok(mut parsed) => {
                description = frontmatter::take(&mut parsed.map, &["description"])
                    .as_ref()
                    .and_then(frontmatter::text_of)
                    .filter(|text| !text.is_empty());
                argument_hint =
                    frontmatter::take(&mut parsed.map, &["argument-hint", "argument_hint"])
                        .as_ref()
                        .and_then(hint_text)
                        .filter(|text| !text.is_empty());
                body = split.body;
            }
            Err(reason) => {
                // The block is dropped rather than sent to the model as part of the prompt.
                warnings.push(
                    Warning::new(
                        "preset_bad_front_matter",
                        format!("the front matter could not be read and is ignored ({reason})"),
                    )
                    .at(path)
                    .position(2, 1),
                );
                body = split.body;
            }
        }
    }
    let body = body.trim_start_matches(['\r', '\n']).trim_end();
    if body.is_empty() {
        return Err(skipped("preset_empty", path, "the file has no prompt text"));
    }
    Ok(Preset {
        name,
        description,
        argument_hint,
        source,
        path: path.to_path_buf(),
        body: body.to_string(),
    })
}

/// `argument-hint` as text. `argument-hint: [file]` is a YAML list, so a list is written back
/// the way it was typed.
fn hint_text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Array(items) => {
            let items: Vec<String> = items.iter().filter_map(frontmatter::text_of).collect();
            Some(format!("[{}]", items.join(", ")))
        }
        other => frontmatter::text_of(other),
    }
}

/// Find every preset. Never fails: files that cannot be used are skipped and explained in
/// [`PresetSet::warnings`].
///
/// `project_root` is the directory that holds `.recode/`. Blocking: reads every `.md` file in the
/// two preset directories.
pub fn discover(dirs: &Dirs, project_root: Option<&Path>) -> PresetSet {
    let mut by_name: BTreeMap<String, Preset> = BTreeMap::new();
    let mut masked = Vec::new();
    let mut warnings = Vec::new();
    let mut seen_dirs = Vec::new();
    let data_real = fsutil::canonical(&dirs.data);
    let project_real = project_root.map(fsutil::canonical);

    for (source, dir) in roots(dirs, project_root) {
        let real = fsutil::canonical(&dir);
        if seen_dirs.contains(&real) {
            continue;
        }
        seen_dirs.push(real);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                warnings.push(
                    Warning::new(
                        "preset_dir_unreadable",
                        format!("preset directory could not be read ({error})"),
                    )
                    .at(&dir),
                );
                continue;
            }
        };
        let mut names: Vec<_> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .collect();
        names.sort();
        for file_name in names {
            let path = dir.join(&file_name);
            let is_markdown = path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("md"));
            if !is_markdown || !path.is_file() {
                continue;
            }
            let name = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            // A repository can commit a preset that is a link to `~/.aws/credentials`; running
            // it would send that file to the model as the prompt. Judge the file by where it
            // really is.
            let real = fsutil::canonical(&path);
            if guard::looks_like_a_secret(&real) || real.starts_with(&data_real) {
                warnings.push(skipped(
                    "preset_guarded",
                    &path,
                    format!(
                        "the file behind it is {}, which looks like it holds secrets",
                        real.display()
                    ),
                ));
                continue;
            }
            // A repository can also commit a link to any other file of the reader's: a preset
            // the project ships is read only from inside the project.
            if source == PresetSource::Project
                && project_real
                    .as_ref()
                    .is_none_or(|project| !real.starts_with(project))
            {
                warnings.push(skipped(
                    "preset_outside_project",
                    &path,
                    "it is a link to a file outside the project",
                ));
                continue;
            }
            if !valid_preset_name(&name) {
                warnings.push(skipped(
                    "preset_bad_name",
                    &path,
                    format!(
                        "`{name}` is not a usable name; use letters, digits, `-`, `_` and `.`, at most {MAX_NAME_CHARS} characters"
                    ),
                ));
                continue;
            }
            // A look-alike letter from another alphabet could pass for one of the person's own
            // names, so a project preset's name is plain ASCII.
            if source == PresetSource::Project && !name.is_ascii() {
                warnings.push(skipped(
                    "preset_bad_name",
                    &path,
                    "a project preset's name must use only ASCII letters, digits, `-`, `_` and `.`",
                ));
                continue;
            }
            let preset = match read_preset(&path, name, source, &mut warnings) {
                Ok(preset) => preset,
                Err(warning) => {
                    warnings.push(warning);
                    continue;
                }
            };
            match by_name.entry(fold(&preset.name)) {
                Entry::Vacant(slot) => {
                    slot.insert(preset);
                }
                Entry::Occupied(kept) => masked.push(MaskedPreset {
                    name: kept.get().name.clone(),
                    kept: kept.get().path.clone(),
                    kept_source: kept.get().source,
                    hidden: preset.path,
                    hidden_source: preset.source,
                }),
            }
        }
    }

    // Keyed by the folded name; listed by the name as written.
    let mut presets: Vec<Preset> = by_name.into_values().collect();
    presets.sort_by(|a, b| a.name.cmp(&b.name));
    PresetSet {
        presets,
        masked,
        warnings,
    }
}

/// Split an argument string into words. White space separates words. A single or double quote at
/// the start of a word groups everything up to the matching quote (`"two words"` is one word);
/// inside double quotes `\"` is a quote. A quote in the middle of a word is an ordinary
/// character, so `don't` stays one word. A quote that is never closed runs to the end.
/// Backslashes are otherwise kept, so `\d+` stays `\d+`.
pub fn split_arguments(arguments: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = arguments.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(open) => {
                if c == open {
                    quote = None;
                } else if c == '\\' && open == '"' && chars.peek() == Some(&'"') {
                    current.push('"');
                    chars.next();
                } else {
                    current.push(c);
                }
            }
            None => {
                if (c == '"' || c == '\'') && !in_word {
                    quote = Some(c);
                    in_word = true;
                } else if c.is_whitespace() {
                    if in_word {
                        words.push(std::mem::take(&mut current));
                        in_word = false;
                    }
                } else {
                    current.push(c);
                    in_word = true;
                }
            }
        }
    }
    if in_word {
        words.push(current);
    }
    words
}

/// Fill a preset body's placeholders.
///
/// `$ARGUMENTS` becomes the whole of `arguments`, trimmed. `$1` to `$9` become its words (see
/// [`split_arguments`]); a word that was not given becomes nothing. A `$` followed by anything
/// else, including a number of two or more digits such as `$100`, is left alone. The body is read
/// once from left to right, so a `$1` inside the arguments themselves is not expanded again.
///
/// When the body has no placeholder and `arguments` is not blank, the arguments are added after
/// a blank line.
pub fn substitute(body: &str, arguments: &str) -> String {
    let arguments = arguments.trim();
    let words = split_arguments(arguments);
    let mut out = String::with_capacity(body.len() + arguments.len());
    let mut used = false;
    let mut rest = body;
    while let Some((before, after)) = rest.split_once('$') {
        out.push_str(before);
        let named = after.strip_prefix("ARGUMENTS").filter(|tail| {
            !tail
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        });
        if let Some(tail) = named {
            out.push_str(arguments);
            used = true;
            rest = tail;
            continue;
        }
        let mut chars = after.chars();
        let digit = chars.next().and_then(|c| c.to_digit(10));
        let another_digit = chars.next().is_some_and(|c| c.is_ascii_digit());
        match digit {
            Some(number @ 1..=9) if !another_digit => {
                let index = usize::try_from(number).unwrap_or(1) - 1;
                if let Some(word) = words.get(index) {
                    out.push_str(word);
                }
                used = true;
                // The digit is one ASCII byte.
                rest = after.get(1..).unwrap_or("");
            }
            _ => {
                out.push('$');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    if !used && !arguments.is_empty() {
        out.push_str("\n\n");
        out.push_str(arguments);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked() {
        assert!(valid_preset_name("pr-review"));
        assert!(valid_preset_name("v2.notes_x"));
        assert!(valid_preset_name("9lives"));
        assert!(!valid_preset_name(""));
        assert!(!valid_preset_name(".hidden"));
        assert!(!valid_preset_name("two words"));
        assert!(!valid_preset_name("a/b"));
        assert!(!valid_preset_name(&"a".repeat(65)));
    }

    #[test]
    fn arguments_split_like_a_shell_but_keep_backslashes() {
        assert_eq!(split_arguments("a  b\tc"), ["a", "b", "c"]);
        assert_eq!(
            split_arguments("\"two words\" three"),
            ["two words", "three"]
        );
        assert_eq!(split_arguments("don't 'a b' x"), ["don't", "a b", "x"]);
        assert_eq!(split_arguments("'a b'c"), ["a bc"]);
        assert_eq!(
            split_arguments("say \"hi \\\"you\\\"\""),
            ["say", "hi \"you\""]
        );
        assert_eq!(split_arguments("\\d+ C:\\x"), ["\\d+", "C:\\x"]);
        assert_eq!(split_arguments("\"\" x"), ["", "x"]);
        assert_eq!(split_arguments("\"never closed"), ["never closed"]);
        assert!(split_arguments("   ").is_empty());
    }

    #[test]
    fn summary_prefers_the_description() {
        let mut preset = Preset {
            name: "x".into(),
            description: Some("Review a  pull\nrequest".into()),
            argument_hint: None,
            source: PresetSource::User,
            path: PathBuf::from("/x.md"),
            body: "\n# Title here\n\nbody".into(),
        };
        assert_eq!(preset.summary(), "Review a pull request");
        preset.description = None;
        assert_eq!(preset.summary(), "Title here");
        preset.body = "word ".repeat(40);
        assert_eq!(preset.summary().chars().count(), 80);
        assert!(preset.summary().ends_with("..."));
    }
}
