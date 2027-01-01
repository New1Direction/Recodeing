//! What a turn still knows of itself once its beginning is cut out of the conversation.
//!
//! A turn that fills the model's window is made shorter while it runs (`agent::compact`). What the person asked for
//! and which files the turn changed is needed until its end, so this keeps both from what is cut away.
//!
//! # Limits
//!
//! - It is kept in memory. A conversation that is opened again after a crash knows what its summary says.
//! - In Unplugged mode the model changes the conversation itself. Where the turn began is then only about right.

use crate::*;
use recode_core::{MessageId, MessageKind, Role};
use recode_tape::receipt::{VerificationReceipt, extract_receipt};

#[derive(Default)]
pub(crate) struct TurnSoFar {
    /// Where it began.
    pub(crate) began: Mark,
    /// Where the current round of keep rolling began.
    pub(crate) round: Mark,
    /// What the person wrote in it and is cut away.
    pub(crate) said: Vec<Message>,
    /// The notes that came with its beginning: a riff, what hooks added, the rule of keep rolling.
    pub(crate) brief: Vec<MessageId>,
    /// The person was told that it cannot be shortened.
    pub(crate) is_told: bool,
    tried: Option<Tried>,
}

/// It was made shorter, or that failed.
enum Tried {
    /// No reply has said yet how long it is now.
    Just,
    /// How many tokens the first request after it had.
    LeftAt(u64),
}

/// A place in the agent's messages, and what was done after it in messages that are gone.
#[derive(Default)]
pub(crate) struct Mark {
    at: usize,
    gone: Option<VerificationReceipt>,
}

impl Mark {
    /// The end of `messages`.
    pub(crate) fn here(messages: &[Message]) -> Self {
        Self {
            at: messages.len(),
            gone: None,
        }
    }

    /// The files that were changed from here on, and the checks that ran.
    pub(crate) fn receipt(&self, messages: &[Message]) -> VerificationReceipt {
        let now = extract_receipt(&messages[self.at.min(messages.len())..]);
        match &self.gone {
            Some(gone) => joined(gone, now),
            None => now,
        }
    }

    /// The first `kept` of `messages` become one.
    fn cut(&mut self, messages: &[Message], kept: usize) {
        if self.at < kept {
            self.gone = Some(self.receipt(&messages[..kept]));
        }
        self.at = self.at.saturating_sub(kept).saturating_add(1);
    }
}

/// Without the commands, which nobody asks a turn for.
fn joined(earlier: &VerificationReceipt, later: VerificationReceipt) -> VerificationReceipt {
    let mut files = earlier.files_modified.clone();
    files.extend(later.files_modified);
    files.sort();
    files.dedup();
    // The last check is what counts, as in one receipt of all of it.
    let (rl_grade, verified_pass) = match later.checks_passed + later.checks_failed {
        0 => (earlier.rl_grade.clone(), earlier.verified_pass),
        _ => (later.rl_grade, later.verified_pass),
    };
    VerificationReceipt {
        files_modified: files,
        commands: Vec::new(),
        checks_passed: earlier.checks_passed + later.checks_passed,
        checks_failed: earlier.checks_failed + later.checks_failed,
        shell_fallbacks: earlier.shell_fallbacks + later.shell_fallbacks,
        rl_grade,
        verified_pass,
    }
}

impl TurnSoFar {
    /// A turn that began with message `at` of `messages`.
    pub(crate) fn begun(messages: &[Message], at: usize) -> Self {
        let notes = messages[at..].iter();
        let notes = notes.filter(|message| message.meta.kind == MessageKind::Harness);
        Self {
            began: Mark { at, gone: None },
            round: Mark::here(messages),
            brief: notes.map(|message| message.id.clone()).collect(),
            ..Self::default()
        }
    }

    /// What the person wrote in it among the first `kept` of `messages`, after what is gone already.
    pub(crate) fn said_before(&self, messages: &[Message], kept: usize) -> Vec<Message> {
        let here = messages[self.began.at.min(kept)..kept].iter();
        let here = here.filter(|m| m.role == Role::User && m.meta.kind.is_written_by_person());
        self.said.iter().chain(here).cloned().collect()
    }

    /// The first `kept` of `messages` become one. `said` is what [`Self::said_before`] gave, and `copies` are the
    /// notes among them that stay, each with the id that it had.
    pub(crate) fn cut(
        &mut self,
        messages: &[Message],
        kept: usize,
        said: Vec<Message>,
        copies: &[(MessageId, MessageId)],
    ) {
        self.began.cut(messages, kept);
        self.round.cut(messages, kept);
        self.said = said;
        for id in &mut self.brief {
            if let Some((_, now)) = copies.iter().find(|(before, _)| before == id) {
                *id = now.clone();
            }
        }
    }

    /// It was made shorter, or that failed.
    pub(crate) fn tried(&mut self) {
        self.tried = Some(Tried::Just);
    }

    /// Whether to make a conversation shorter that will have `size` tokens, where the last request had `last` and
    /// the person's limit is `ceiling`. What stays may be longer than the limit by itself. Then the next time waits
    /// until there is something to gain, or until the window is nearly full.
    pub(crate) fn is_due(&mut self, last: u64, size: u64, ceiling: u64, window: u64) -> bool {
        if matches!(self.tried, Some(Tried::Just)) {
            self.tried = Some(Tried::LeftAt(last));
        }
        let Some(Tried::LeftAt(left)) = self.tried else {
            return size >= ceiling;
        };
        let nearly_full = window.saturating_mul(95) / 100;
        size >= ceiling
            && (size >= left.saturating_add(ceiling / 8)
                || (left < nearly_full && size >= nearly_full))
    }
}

/// Where the last steps begin that fit in `most` bytes: a step is a reply and what came of it. The last one counts
/// whatever its size, because the model has not seen its results yet. Without any it is the end of `messages`.
pub(crate) fn last_steps(messages: &[Message], most: usize) -> usize {
    let mut kept = messages.len();
    let mut bytes = 0usize;
    for at in (1..messages.len()).rev() {
        bytes = bytes.saturating_add(length(&messages[at]));
        // A provider's own search can go on from one reply to the next.
        let begins =
            messages[at].role == Role::Assistant && messages[at - 1].role != Role::Assistant;
        if !begins {
            continue;
        }
        if kept < messages.len() && bytes > most {
            break;
        }
        kept = at;
    }
    kept
}

/// About what a model reads of a picture, as bytes of text.
const PICTURE_BYTES: usize = 6 * 1024;

/// How many bytes of text a message is for the model, about.
pub(crate) fn length(message: &Message) -> usize {
    let part = |part: &Part| match part {
        Part::Text { text } => text.len(),
        Part::Image { .. } => PICTURE_BYTES,
    };
    let block = |block: &Block| match block {
        Block::Text { text } | Block::Thinking { text, .. } => text.len(),
        Block::ToolCall { name, input, .. } => name.len() + input.to_string().len(),
        Block::ToolResult { parts, .. } => parts.iter().map(part).sum(),
        Block::Image { .. } => PICTURE_BYTES,
        Block::Document { data, .. } => data.len() / 2,
        Block::Opaque { raw, .. } => raw.to_string().len(),
    };
    let blocks = message.blocks.iter().map(block).sum();
    // What goes back to the provider that wrote it, with reasoning that only it can read.
    let wire = message.origin.as_ref().map(|it| it.wire.to_string().len());
    wire.unwrap_or_default().max(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: Value) -> Message {
        Message::assistant(vec![Block::ToolCall {
            id: id.into(),
            name: name.into(),
            input,
        }])
    }

    fn answer(id: &str, text: &str) -> Message {
        Message::tool_results(vec![Block::tool_result_text(id, text, false)])
    }

    fn step(id: &str, text: &str) -> [Message; 2] {
        [call(id, "read_file", json!({"path": id})), answer(id, text)]
    }

    #[test]
    fn as_many_of_the_last_steps_stay_as_fit() {
        let mut messages = vec![Message::user("go")];
        for id in ["a", "b", "c"] {
            messages.extend(step(id, &"x".repeat(1000)));
        }
        assert_eq!(last_steps(&messages, 0), 5, "the last one always");
        assert_eq!(last_steps(&messages, 1500), 5);
        assert_eq!(last_steps(&messages, 2500), 3);
        assert_eq!(last_steps(&messages, 9000), 1, "never the first message");
        assert_eq!(last_steps(&messages[..1], 9000), 1, "there is no step");

        // A reply that goes on with the one before stays with it.
        messages.insert(5, Message::assistant(vec![Block::text("searching")]));
        assert_eq!(last_steps(&messages, 0), 5);
    }

    #[test]
    fn a_receipt_goes_on_over_a_cut() {
        let write = |id: &str, path: &str| {
            [
                call(id, "write_file", json!({"path": path, "content": ""})),
                answer(id, "written"),
            ]
        };
        let test = |id: &str, code: u8| {
            [
                call(id, "execute_command", json!({"command": "cargo test"})),
                answer(id, &format!("exit code {code}")),
            ]
        };
        let mut messages = vec![Message::user("earlier"), Message::user("go")];
        messages.extend(write("1", "b.rs"));
        messages.extend(test("2", 1));
        messages.extend(write("3", "a.rs"));
        let mut turn = TurnSoFar::begun(&messages, 1);
        turn.round = Mark { at: 6, gone: None };

        let said = turn.said_before(&messages, 6);
        assert_eq!(said.len(), 1);
        turn.cut(&messages, 6, said, &[]);
        let after: Vec<Message> = std::iter::once(Message::user("summary"))
            .chain(messages[6..].to_vec())
            .collect();
        let all = turn.began.receipt(&after);
        assert_eq!(all.files_modified, ["a.rs", "b.rs"]);
        assert_eq!(
            (all.checks_failed, all.rl_grade.as_str()),
            (1, "verified_fail")
        );
        assert_eq!(turn.round.receipt(&after).files_modified, ["a.rs"]);

        // Everything is cut, and the next check passes.
        let said = turn.said_before(&after, after.len());
        assert_eq!(said.len(), 1, "{said:?}");
        turn.cut(&after, after.len(), said, &[]);
        let mut after = vec![Message::user("summary")];
        after.extend(test("4", 0));
        let all = turn.began.receipt(&after);
        assert_eq!(all.files_modified, ["a.rs", "b.rs"]);
        assert!(all.verified_pass);
        assert_eq!(turn.round.receipt(&after).files_modified, ["a.rs"]);
    }
}
