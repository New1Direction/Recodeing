//! `read_corrections`: the mistakes the person reported, for `/investigate-mistakes`.
//!
//! The notes are the person's, and no model is told of them by itself. So the tool answers only in a
//! conversation in which the person typed that command. That is read from what the person wrote, and not
//! from a mark that a file or a page could hold too.
//!
//! Limits: when a compaction took the person's message out of the conversation, they have to type the
//! command again.

use super::{Channels, Done, RiffTool, blocking_work, failed, parse};
use crate::*;
use recode_core::CallFacts;
use recode_ext::builtin_riffs::builtin;
use recode_ext::corrections::{Correction, Corrections};
use recode_ext::lessons::{Lessons, ProjectLesson};
use recode_store::rfc3339_utc;
use serde::Deserialize;
use serde_json::json;
use std::io::ErrorKind;

const COMMAND: &str = "investigate-mistakes";
/// Where a project keeps its own version, from the project's folder.
const OWN_FILE: &str = ".recode/riffs/investigate-mistakes/SKILL.md";
/// How much of the notes one answer holds.
const MAX_NOTES_CHARS: usize = 24_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(default)]
    skip: usize,
    #[serde(default)]
    command: bool,
}

impl Agent {
    pub(super) async fn read_corrections(
        &self,
        tool: &RiffTool,
        call: &ToolCall,
        channels: Channels<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Done {
        let input: Input = parse(&call.input)?;
        if !self.person_ran(COMMAND) {
            return Err(failed(format!(
                "The person's notes are read only when they ask for it: they have to type /{COMMAND} \
                 in this conversation. Tell them so."
            )));
        }
        self.allow(tool, call, &CallFacts::default(), channels, ask, cancel)
            .await?;
        let Some(data) = self.riff_data_dir() else {
            return Err(failed("Recodeing's data folder is not known here"));
        };
        let root = self.root.clone();
        let read = move || match input.command {
            true => own_text(&root),
            false => notes(&data, &root, input.skip),
        };
        let answer = blocking_work(read).await?.map_err(failed)?;
        Ok(ToolOutput::ok(answer.to_string()))
    }
}

fn notes(data: &Path, root: &Path, skip: usize) -> Result<Value, String> {
    let all = Corrections::of_project(data, root).read();
    let all = all.map_err(|error| format!("the notes could not be read: {error}"))?;
    let lessons = Lessons::of_project(data, root).read();
    let lessons = lessons.map_err(|error| format!("the lessons could not be read: {error}"))?;
    let (mut shown, mut size) = (Vec::new(), 0);
    for note in all.iter().skip(skip) {
        size += note.note.len() + note.reply.as_ref().map_or(0, String::len);
        // One at least, so that the next call goes on from another place.
        if size > MAX_NOTES_CHARS && !shown.is_empty() {
            break;
        }
        shown.push(note_view(note));
    }
    let next = skip + shown.len();
    let mut answer = json!({
        "total": all.len(),
        "corrections": shown,
        "lessons": lessons.iter().map(|lesson| lesson_view(lesson, &all)).collect::<Vec<_>>(),
    });
    if next < all.len() {
        answer["next_skip"] = json!(next);
    }
    Ok(answer)
}

fn note_view(note: &Correction) -> Value {
    json!({
        "id": note.id,
        "when": rfc3339_utc(note.created_ms),
        "note": note.note,
        "reply_began": note.reply,
        "conversation": note.take_id,
    })
}

fn lesson_view(lesson: &ProjectLesson, all: &[Correction]) -> Value {
    let evidence = lesson.evidence.as_deref().unwrap_or_default();
    // An id is not the beginning of a longer one: `cor_5_1` is not named by `cor_5_12`.
    let words: Vec<&str> = evidence
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .collect();
    let named = all.iter().map(|note| note.id.as_str());
    json!({
        "topic": lesson.topic,
        "lesson": lesson.lesson,
        "recorded": rfc3339_utc(lesson.updated_unix.saturating_mul(1000)),
        "from": named.filter(|id| words.contains(id)).collect::<Vec<_>>(),
    })
}

/// The command's file as this project uses it. The text in the conversation is not it: there the arguments
/// and the tools' descriptions are filled in.
fn own_text(root: &Path) -> Result<Value, String> {
    let (text, built_in) = match std::fs::read_to_string(root.join(OWN_FILE)) {
        Ok(text) => (text, false),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let riff = builtin(COMMAND).ok_or("this build does not have the command")?;
            (riff.skill.to_owned(), true)
        }
        Err(error) => return Err(format!("{OWN_FILE} could not be read: {error}")),
    };
    Ok(json!({ "built_in": built_in, "write_to": OWN_FILE, "text": text }))
}
