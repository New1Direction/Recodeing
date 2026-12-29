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
    /// Measure the new history and check the old prefix during the same walk. Even if the
    /// previous CLI cannot be reused, the fresh process needs the digest of the entire request.
    pub(crate) fn inspect(messages: &[Message], previous: Option<Self>) -> (Self, bool) {
        let mut hasher = DefaultHasher::new();
        let mut scratch = Vec::new();
        let mut matched = false;
        for (i, message) in messages.iter().enumerate() {
            if let Some(old) = previous
                && i == old.len
            {
                matched = old.digest == Some(hasher.finish());
            }
            scratch.clear();
            if serde_json::to_writer(&mut scratch, &(&message.role, &message.blocks)).is_err() {
                return (
                    Self {
                        len: messages.len(),
                        digest: None,
                    },
                    false,
                );
            }
            scratch.hash(&mut hasher);
        }
        let digest = Some(hasher.finish());
        if let Some(old) = previous
            && messages.len() == old.len
        {
            matched = old.digest == digest;
        }
        (
            Self {
                len: messages.len(),
                digest,
            },
            matched,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_appended_history_matches_and_a_rewritten_one_does_not() {
        let first = Message::user("go");
        let (sent, reused) = SentHistory::inspect(std::slice::from_ref(&first), None);
        assert!(!reused);
        let more = [first.clone(), Message::user("more")];
        let (next, matches) = SentHistory::inspect(&more, Some(sent));
        assert!(matches);
        assert_eq!(next, SentHistory::inspect(&more, None).0);
        assert!(!SentHistory::inspect(&more[..1], Some(next)).1);
        // A copy with a new id is the same history to the model.
        let mut copy = first.clone();
        copy.id = recode_core::MessageId::new();
        assert!(SentHistory::inspect(&[copy], Some(sent)).1);
        assert!(!SentHistory::inspect(&[Message::user("go, edited")], Some(sent)).1);
        assert!(!SentHistory::inspect(&[], Some(sent)).1);
        let old = SentHistory {
            len: 1,
            digest: None,
        };
        assert!(!SentHistory::inspect(&more, Some(old)).1);
        let (empty, _) = SentHistory::inspect(&[], None);
        assert!(SentHistory::inspect(&more, Some(empty)).1);
    }
}
