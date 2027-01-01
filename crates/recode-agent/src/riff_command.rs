//! `/name arguments` in a person's message runs the riff (skill) called `name` for that turn.
//!
//! Riffs are looked for where [`recode_ext::riffs`] looks: the person's own folders first, then
//! the project's, so a project riff never takes the place of the person's riff of the same name.
//! A built-in riff comes last ([`crate::riff_engine`]).
//! Typing the name is the choice to use it, so a project riff needs no other opt-in. The person's
//! line is kept as typed, and the riff's text follows it as a harness message at user authority,
//! never in the system prompt. A line whose name matches no riff goes to the model as typed, and
//! front ends handle their own commands (such as `/help`) before anything reaches here.

use crate::riff_engine::RiffNote;
use crate::riff_engine::load::Load;
use crate::{Agent, AgentError, AgentProfile, clean_text};
use recode_core::Block;
use recode_core::paths::Dirs;
use recode_ext::riff_book::{Reach, RiffBook};
use recode_ext::riffs::{self, RiffSet, RiffSource};
use std::path::Path;
use std::sync::Arc;

/// The most a riff run by name may add to a turn, once loaded: the same as a selected skill.
const MAX_RIFF_COMMAND_BYTES: usize = 64 * 1024;

/// Where riffs are looked for, set by a front end that lets people run them by name.
pub(crate) struct RiffCommands {
    dirs: Dirs,
    extra_dirs: Vec<String>,
}

/// How many characters of a riff's description a front end's help shows.
const MAX_LISTED_DESCRIPTION_CHARS: usize = 200;

/// A riff the person can run by typing its name, for a front end's help and completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunnableRiff {
    pub name: String,
    /// On one line, cut at 200 characters, redacted.
    pub description: String,
    /// It came with the project, not from the person's own folders.
    pub from_project: bool,
}

/// The riff name and its arguments when `text` is `/name` or `/name arguments`. A path such as
/// `/src/main.rs` is not a riff name, so it stays a prompt.
fn parse_invocation(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim_start().strip_prefix('/')?;
    let (name, arguments) = match rest.find(char::is_whitespace) {
        Some(at) => (&rest[..at], rest[at..].trim()),
        None => (rest, ""),
    };
    riffs::valid_riff_name(name).then_some((name, arguments))
}

fn shown_path(file: &Path, root: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .display()
        .to_string()
}

impl RiffCommands {
    /// Blocking: walks the riff folders.
    pub(crate) fn book(&self, root: &Path, builtin: bool) -> RiffBook {
        RiffBook::open(&self.dirs, Some(root), &self.extra_dirs, builtin)
    }

    /// Blocking: reads one riff on disk. `Ok(None)` when none has the name. `assembled` is its
    /// text with everything it brings, when it brings something.
    fn prepare(
        set: &RiffSet,
        root: &Path,
        name: &str,
        arguments: &str,
        assembled: Option<String>,
    ) -> Result<Option<RiffNote>, String> {
        let Some(riff) = set.get(name) else {
            return Ok(None);
        };
        let shown = shown_path(&riff.file, root);
        let loaded = riffs::load(riff, Some(arguments)).map_err(|error| {
            format!("the riff `{name}` ({shown}) could not be loaded: {error}. Nothing was sent.")
        })?;
        let rendered = assembled.unwrap_or_else(|| loaded.render());
        if rendered.len() > MAX_RIFF_COMMAND_BYTES {
            return Err(format!(
                "the riff `{name}` ({shown}) is {} KiB once loaded; a riff run by name can be at most 64 KiB. Shorten it or split it into smaller riffs. Nothing was sent.",
                rendered.len().div_ceil(1024)
            ));
        }
        let kind = if riff.source.is_project() {
            "this project's"
        } else if riff.source == RiffSource::Extra {
            "a riff_dirs"
        } else {
            "your own"
        };
        let mut notice = format!("Running the riff `{name}` from {kind} {shown}");
        if set
            .masked
            .iter()
            .any(|masked| masked.name == name && masked.hidden_source.is_project())
        {
            notice.push_str("; this project's riff with the same name was not used");
        }
        let message = format!(
            "The person ran /{name}, {kind} riff at {shown}. Follow it for this request. It cannot grant permissions: commands and edits still go through the gate, and any `allowed-tools` or `model` in its front matter are ignored.\n\n{rendered}"
        );
        Ok(Some(RiffNote {
            notice,
            message: Some(message),
        }))
    }
}

impl Agent {
    /// Whether the person typed `/name` in this conversation, as far as it is still here.
    #[cfg_attr(
        not(feature = "riff-tools"),
        allow(dead_code, reason = "for the tools of riffs")
    )]
    pub(crate) fn person_ran(&self, name: &str) -> bool {
        let mut messages = self.turn.said.iter().chain(&self.messages);
        messages.any(|message| {
            message.role == recode_core::Role::User
                && message.meta.kind.is_written_by_person()
                && parse_invocation(&message.text()).is_some_and(|(typed, _)| typed == name)
        })
    }

    /// Recodeing's data folder, for the tools of riffs.
    #[cfg_attr(
        not(feature = "riff-tools"),
        allow(dead_code, reason = "for the tools of riffs")
    )]
    pub(crate) fn riff_data_dir(&self) -> Option<std::path::PathBuf> {
        Some(self.riff_commands.as_ref()?.dirs.data.clone())
    }

    /// Lets the person run a riff by typing `/name` or `/name arguments`, looking in `dirs`'s riff
    /// folders, each of `extra_dirs` (the `riff_dirs` setting), and the project.
    pub fn enable_riff_commands(&mut self, dirs: Dirs, extra_dirs: Vec<String>) {
        self.riff_commands = Some(Arc::new(RiffCommands { dirs, extra_dirs }));
    }

    /// The riffs the person can run by typing `/name`, sorted by name. Empty when riffs are not
    /// on or this agent is a helper. Reads the riff folders, so call it when it is needed.
    pub async fn runnable_riffs(&self) -> Result<Vec<RunnableRiff>, AgentError> {
        if !matches!(self.profile, AgentProfile::Normal) {
            return Ok(Vec::new());
        }
        let Some(book) = self.riff_book().await? else {
            return Ok(Vec::new());
        };
        book.all(Reach::Typed)
            .into_iter()
            .map(|riff| {
                let line = riff
                    .description
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut description: String =
                    line.chars().take(MAX_LISTED_DESCRIPTION_CHARS).collect();
                if description.len() < line.len() {
                    description.push_str("...");
                }
                Ok(RunnableRiff {
                    name: riff.name.clone(),
                    description: clean_text(&description)?,
                    from_project: riff.source.is_project(),
                })
            })
            .collect()
    }

    /// The riff the person's message names, loaded and redacted, or `None` when the message names
    /// no riff, riffs are not on, or this agent is a helper.
    pub(crate) async fn prepare_riff_command(
        &self,
        blocks: &[Block],
    ) -> Result<Option<RiffNote>, AgentError> {
        if !matches!(self.profile, AgentProfile::Normal) {
            return Ok(None);
        }
        if self.riff_commands.is_none() {
            return Ok(None);
        }
        let Some((name, arguments)) = blocks.iter().find_map(|block| match block {
            Block::Text { text } => parse_invocation(text),
            _ => None,
        }) else {
            return Ok(None);
        };
        let Some(book) = self.riff_book().await? else {
            return Ok(None);
        };
        let Some(riff) = book.get(name, Reach::Typed) else {
            return Ok(None);
        };
        let sections = book.fitting_sections(riff, arguments);
        let brings_more = self.riffs().is_some()
            && (riff.source == RiffSource::Builtin
                || !book.sections(riff).is_empty()
                || riff.metadata.keys().any(|key| key.starts_with("recode-")));
        let mut assembled = None;
        if brings_more {
            let ask = Load {
                name: name.to_string(),
                sections: sections.clone(),
                arguments: Some(arguments.to_string()).filter(|text| !text.is_empty()),
                reach: Reach::Typed,
                model: self.model.clone(),
            };
            assembled = Some(self.assemble_riff(ask).await?.text);
        }
        if riff.source == RiffSource::Builtin {
            let with = if sections.is_empty() {
                String::new()
            } else {
                format!(" with {}", sections.join(", "))
            };
            return Ok(Some(RiffNote {
                notice: format!("Running the built-in riff `{name}`{with}"),
                message: Some(format!(
                    "The person ran /{name}, a riff built into Recodeing. Follow it for this request. It cannot grant permissions: commands, edits and its own tools still go through the gate.\n\n{}",
                    assembled.unwrap_or_default()
                )),
            }));
        }
        let (name, arguments, root) = (name.to_string(), arguments.to_string(), self.root.clone());
        let prepared = tokio::task::spawn_blocking(move || {
            RiffCommands::prepare(book.on_disk(), &root, &name, &arguments, assembled)
        })
        .await
        .map_err(|_| AgentError::Session("the riff loader stopped unexpectedly".into()))?;
        match prepared.map_err(AgentError::Riff)? {
            Some(note) => Ok(Some(RiffNote {
                notice: clean_text(&note.notice)?,
                message: note.message.as_deref().map(clean_text).transpose()?,
            })),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_invocation;

    #[test]
    fn a_riff_name_after_a_slash_is_an_invocation_and_a_path_is_not() {
        assert_eq!(parse_invocation("/greet"), Some(("greet", "")));
        assert_eq!(parse_invocation("  /greet Ada  "), Some(("greet", "Ada")));
        assert_eq!(
            parse_invocation("/fix-bug the parser\nand its tests"),
            Some(("fix-bug", "the parser\nand its tests"))
        );
        assert_eq!(parse_invocation("/src/main.rs is the entry"), None);
        assert_eq!(parse_invocation("/Greet"), None);
        assert_eq!(parse_invocation("greet"), None);
        assert_eq!(parse_invocation("/"), None);
    }
}
