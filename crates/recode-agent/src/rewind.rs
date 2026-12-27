//! Going back to an earlier message: the conversation as it was before it, and the project's files as
//! they were when its turn began.
//!
//! Stored history never changes (rule 8). The messages before the chosen one become a new
//! conversation, and the one a person leaves stays among the saved ones. The files come from the
//! copies that `/undo` keeps ([`recode_ext::turn_undo`]). They are brought back first, all of them or
//! none, and put back if the conversation cannot follow.
//!
//! # Limits
//!
//! - Only a message that began a turn can be chosen, not one that was sent while the agent worked:
//!   files are kept as they were between turns.
//! - What a command did outside the project's files stays done: a database, an installed package, a
//!   push, a commit.
//! - Files do not go back while a turn runs in the project, in this process or another one. The
//!   conversation alone does. A turn of a program started with `--no-save` is not seen.
//! - A session that is open in the same project and not at work does not know that files went back.
//! - A program that is killed after the files went back and before the conversation did leaves the old
//!   conversation open over the earlier files. `/redo` brings the files forward again.

use crate::mentions::prompt_as_typed;
use crate::recovery::require_idle;
use crate::session::blocking;
use crate::turn_undo::{self, RewoundFiles, Since};
use crate::{Agent, AgentError, GUIDANCE_SNAPSHOT_MARKER, NESTED_GUIDANCE_MARKER};
use recode_core::{Message, MessageId, MessageKind, Role, TakeId};
use recode_store::{BouncePoint, StoredMessage};
use recode_tape::redact::redact_string;
use std::path::PathBuf;

/// A message a person can go back to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindPoint {
    pub message: MessageId,
    /// What they wrote, without what was added to it.
    pub text: String,
    pub created_ms: u64,
    /// The files changed since, or why that is not known.
    pub files: Result<RewoundFiles, String>,
}

/// Where the agent is after going back.
#[derive(Clone, Debug)]
pub struct Rewound {
    /// The conversation it is in now.
    pub take: TakeId,
    pub messages: Vec<Message>,
    /// The one it left.
    pub left: TakeId,
    /// The message that was chosen, for the person to change and send again.
    pub text: String,
    /// The files that went back. `None` when they were to stay.
    pub files: Option<RewoundFiles>,
}

/// Unplugged mode stores its edited context again behind a bounce point. Such a copy is no
/// message of its own. It is not newer than that point, while a real message after it is.
pub(crate) fn is_copy(message: &StoredMessage, bounces: &[BouncePoint]) -> bool {
    let made = message.message.meta.created_ms;
    let mut before = bounces.iter().filter(|b| b.summary_seq < message.seq);
    before.any(|bounce| made <= bounce.created_ms)
}

/// The messages that began a turn, oldest first.
fn turn_starts<'a>(stored: &'a [StoredMessage], bounces: &[BouncePoint]) -> Vec<&'a StoredMessage> {
    let starts = |message: &&StoredMessage| {
        let kind = message.message.meta.kind;
        message.message.role == Role::User
            && matches!(kind, MessageKind::Normal | MessageKind::LineUp)
            && !is_copy(message, bounces)
    };
    stored.iter().filter(starts).collect()
}

fn ids_from(stored: &[StoredMessage], seq: u64) -> Vec<String> {
    let since = stored.iter().filter(|message| message.seq >= seq);
    since.map(|m| m.message.id.as_str().to_owned()).collect()
}

/// Project guidance among the messages that are left behind and not among those that are kept. It is
/// stored after the first message of a conversation, or when a folder's files were first read.
fn guidance_left(stored: &[StoredMessage], seq: u64, kept: &[Message]) -> Option<String> {
    let is_guidance = |message: &Message| {
        let text = message.text();
        message.meta.kind == MessageKind::Harness
            && (text.starts_with(GUIDANCE_SNAPSHOT_MARKER)
                || text.starts_with(NESTED_GUIDANCE_MARKER))
    };
    let known: Vec<String> = kept.iter().map(Message::text).collect();
    let mut left: Vec<String> = Vec::new();
    for message in stored.iter().filter(|message| message.seq >= seq) {
        let text = message.message.text();
        if is_guidance(&message.message) && !known.contains(&text) && !left.contains(&text) {
            left.push(text);
        }
    }
    (!left.is_empty()).then(|| left.join("\n\n"))
}

impl Agent {
    /// The messages this conversation can go back to, newest first.
    pub async fn rewind_points(&self) -> Result<Vec<RewindPoint>, AgentError> {
        let (store, take) = self.saved()?;
        let (root, undo) = (self.root.clone(), self.undo_folder()?);
        blocking(store, move |db| {
            let stored = db.messages(&take)?;
            let bounces = db.bounces(&take)?;
            let points = turn_starts(&stored, &bounces)
                .into_iter()
                .rev()
                .map(|start| {
                    let from_ms = start.message.meta.created_ms;
                    let messages = ids_from(&stored, start.seq);
                    let since = Since {
                        messages: &messages,
                        from_ms,
                    };
                    RewindPoint {
                        message: start.message.id.clone(),
                        text: redact_string(&prompt_as_typed(&start.message)).0,
                        created_ms: from_ms,
                        files: turn_undo::files_since(&root, &undo, since),
                    }
                });
            Ok(points.collect())
        })
        .await
    }

    /// Go back to before `message`: this agent goes on in a new conversation that ends there. With
    /// `files`, the files that the agent's turns changed since go back as well; when they cannot,
    /// nothing changes at all and the error says why.
    pub async fn rewind(
        &mut self,
        message: &MessageId,
        files: bool,
    ) -> Result<Rewound, AgentError> {
        let (store, left) = self.saved()?;
        let (root, undo) = (self.root.clone(), self.undo_folder()?);
        let (source, wanted) = (left.clone(), message.clone());
        let (stored, seq, take, text, files) = blocking(store, move |db| {
            let stored = db.messages(&source)?;
            let starts = turn_starts(&stored, &db.bounces(&source)?);
            let Some(start) = starts.iter().find(|start| start.message.id == wanted) else {
                return Err(AgentError::Rewind(
                    "that is not a message that began a turn in this conversation".into(),
                ));
            };
            let (seq, from_ms) = (start.seq, start.message.meta.created_ms);
            let text = redact_string(&prompt_as_typed(&start.message)).0;
            let messages = ids_from(&stored, seq);
            let since = Since {
                messages: &messages,
                from_ms,
            };
            let back = files.then(|| bring_back(db, &root, &undo, since, &text));
            let back = back.transpose()?;
            let take = db.take_before(&source, &wanted).map_err(|error| {
                let error = AgentError::from(error);
                put_files_back(&root, &undo, back.as_ref(), &error)
            })?;
            Ok((stored, seq, take.id, text, back))
        })
        .await?;
        let (take, messages) = match self.resume_saved_take(take.as_str()).await {
            Ok(resumed) => resumed,
            Err(error) => {
                // Nobody asked for a conversation that cannot be opened, so it is not listed.
                let (store, take) = (self.saved()?.0, take.clone());
                let _ = blocking(store, move |db| Ok(db.set_shelved(&take, true)?)).await;
                let undo = self.undo_folder()?;
                return Err(put_files_back(&self.root, &undo, files.as_ref(), &error));
            }
        };
        // What was still to be said with the next message is about a turn that is gone, except the
        // project's guidance.
        self.pending_hook_context = None;
        if let Some(guidance) = guidance_left(&stored, seq, &messages) {
            self.pending_guidance = Some(guidance);
        }
        Ok(Rewound {
            take,
            messages,
            left,
            text,
            files,
        })
    }

    fn saved(&self) -> Result<(std::sync::Arc<recode_store::Store>, TakeId), AgentError> {
        let session = self.session.as_ref().ok_or_else(|| {
            AgentError::Rewind(
                "this conversation is not saved, so there is nothing to go back to".into(),
            )
        })?;
        Ok((session.store.clone(), session.take.clone()))
    }

    /// Where the copies of the project's files are.
    pub(crate) fn undo_folder(&self) -> Result<PathBuf, AgentError> {
        self.undo_dir
            .clone()
            .or_else(|| turn_undo::default_undo_base_dir(None))
            .ok_or_else(|| AgentError::Rewind("Recodeing's data folder is not known".into()))
    }

    /// Keep the copies of the project's files in `folder` instead of Recodeing's data folder.
    pub fn set_undo_folder(&mut self, folder: PathBuf) {
        self.undo_dir = Some(folder);
    }
}

/// Brings the files back, all of them or none. Refused while a turn is at work and files would move.
fn bring_back(
    db: &recode_store::Store,
    root: &std::path::Path,
    undo: &std::path::Path,
    since: Since<'_>,
    text: &str,
) -> Result<RewoundFiles, AgentError> {
    if would_move(root, undo, since) {
        require_idle(root, undo, Some(db), "rewinding")?;
    }
    let label = format!("Before: {text}");
    turn_undo::rewind_files(root, undo, since, &label).map_err(AgentError::Rewind)
}

/// Whether files would go back. Also when that is not known.
fn would_move(root: &std::path::Path, undo: &std::path::Path, since: Since<'_>) -> bool {
    turn_undo::files_since(root, undo, since).map_or(true, |since| !since.files.is_empty())
}

/// The conversation could not follow the files, so the files go forward again.
fn put_files_back(
    root: &std::path::Path,
    undo: &std::path::Path,
    files: Option<&RewoundFiles>,
    why: &AgentError,
) -> AgentError {
    let moved = files.is_some_and(|files| !files.files.is_empty());
    let back = if moved {
        turn_undo::redo_with_base(root, undo).map(|_| ())
    } else {
        Ok(())
    };
    AgentError::Rewind(match back {
        Ok(()) => format!("the conversation could not go back, and nothing changed: {why}"),
        Err(error) => format!(
            "the files went back and the conversation could not: {why}. The files could not be put \
             forward again either: {error}"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(seq: u64, kind: MessageKind, text: &str, created_ms: u64) -> StoredMessage {
        let mut message = Message::user(text).with_kind(kind);
        message.meta.created_ms = created_ms;
        StoredMessage { seq, message }
    }

    /// Unplugged mode stores its edited context again: the same words, a new id, an old time.
    #[test]
    fn only_messages_that_began_a_turn_count_and_a_copy_does_not() {
        let stored = [
            stored(1, MessageKind::Normal, "one", 10),
            stored(2, MessageKind::Harness, "guidance", 11),
            stored(3, MessageKind::PunchIn, "sent while it worked", 12),
            stored(4, MessageKind::LineUp, "two", 20),
            stored(5, MessageKind::BounceSummary, "marker", 30),
            stored(6, MessageKind::Normal, "one", 10),
            stored(7, MessageKind::Normal, "two, stored again now", 30),
            stored(8, MessageKind::Normal, "three", 40),
        ];
        let bounce = BouncePoint {
            n: 1,
            from_seq: 5,
            summary_seq: 5,
            created_ms: 30,
            before_tokens: None,
            after_tokens: None,
        };
        let starts = turn_starts(&stored, &[bounce]);
        let seqs: Vec<u64> = starts.iter().map(|start| start.seq).collect();
        assert_eq!(seqs, [1, 4, 8]);
    }
}
