//! What a live agent CLI session was sent of the conversation, so a later request can tell
//! whether it only adds to that history or rewrites it.
//!
//! The `claude-agent` and `gemini-agent` connections keep the CLI running between requests and
//! send it only the new messages. That is right only while the earlier messages are the same.
//! When they were rewritten (unplugged mode's comp, for example), the CLI would keep the old
//! conversation and the rewrite would be lost without a word.

use recode_core::Message;
use std::hash::{DefaultHasher, Hash, Hasher};

/// The messages a live session was sent: how many, and a digest of what the model saw in them
/// (role and blocks; ids and metadata are left out).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SentHistory {
    len: usize,
    digest: Option<u64>,
}

impl SentHistory {
    pub(crate) fn of(messages: &[Message]) -> Self {
        Self {
            len: messages.len(),
            digest: digest(messages),
        }
    }

    /// Whether `messages` starts with exactly the history the session was sent. A history that
    /// could not be read is never treated as a match.
    pub(crate) fn is_prefix_of(&self, messages: &[Message]) -> bool {
        let Some(sent) = self.digest else {
            return false;
        };
        messages.len() >= self.len && digest(&messages[..self.len]) == Some(sent)
    }
}

fn digest(messages: &[Message]) -> Option<u64> {
    let mut hasher = DefaultHasher::new();
    for message in messages {
        serde_json::to_vec(&(&message.role, &message.blocks))
            .ok()?
            .hash(&mut hasher);
    }
    Some(hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_appended_history_matches_and_a_rewritten_one_does_not() {
        let first = Message::user("go");
        let sent = SentHistory::of(std::slice::from_ref(&first));
        assert!(sent.is_prefix_of(&[first.clone(), Message::user("more")]));
        // A copy with a new id is the same history to the model.
        let mut copy = first.clone();
        copy.id = recode_core::MessageId::new();
        assert!(sent.is_prefix_of(&[copy]));
        assert!(!sent.is_prefix_of(&[Message::user("go, edited")]));
        assert!(!sent.is_prefix_of(&[]));
    }
}
