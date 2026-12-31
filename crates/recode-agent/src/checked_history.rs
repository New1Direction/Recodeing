//! Checking and hashing a request without reading the whole conversation again each time.
//!
//! Before a request leaves, everything in it is scanned for credentials, and a hash of it goes into
//! the journal. A conversation is sent whole with every request, so doing that from the start made
//! each request of a long turn cost more than the one before. Here a message is scanned and hashed
//! once, and what is kept of it is the message itself. The next request's messages are compared with
//! those, which is a comparison of memory, and only what comes after the first difference is new.
//!
//! So a message that was changed, replaced or moved is always checked again, whatever its id says.
//! The scan judges each value of a request by itself (`recode_tape::redact::is_clean`), so message by
//! message it finds what it finds in the whole. What surrounds the messages, mostly the tools, is
//! kept and compared the same way.
//!
//! # Limits
//!
//! - It holds a second copy of the conversation in memory.
//! - The request is still copied, and written as JSON whole, when it is sent.
//! - Two tool inputs that differ only in the order of their keys count as the same, so the hash of
//!   the first stands for both.

use crate::tool_support::require_clean;
use crate::{AgentError, checked_json};
use recode_core::{Message, ModelRequest};

pub(crate) type Digest = [u8; 32];

/// The hash and the length of the JSON of a message.
#[derive(Clone, Copy)]
pub(crate) struct Seen {
    pub(crate) digest: Digest,
    pub(crate) bytes: u64,
}

/// The parts of the last request, each clean, with its hash.
#[derive(Default)]
pub(crate) struct CheckedHistory {
    /// The request without its messages.
    rest: Option<(ModelRequest, Digest)>,
    messages: Vec<(Message, Seen)>,
}

impl CheckedHistory {
    /// Refuse a request with a credential in it, and return its hash: that of the hash of the request
    /// without its messages, followed by the hash of each message.
    pub(crate) fn check(&mut self, request: &mut ModelRequest) -> Result<String, AgentError> {
        let messages = std::mem::take(&mut request.messages);
        let rest = self.check_rest(request);
        request.messages = messages;
        let mut whole = rest?.to_vec();
        self.check_messages(&request.messages)?;
        for (_, seen) in &self.messages {
            whole.extend_from_slice(&seen.digest);
        }
        Ok(hex::encode(recode_ffi::sha256(&whole)))
    }

    fn check_rest(&mut self, rest: &ModelRequest) -> Result<Digest, AgentError> {
        if let Some((known, digest)) = &self.rest
            && known == rest
        {
            return Ok(*digest);
        }
        let digest = recode_ffi::sha256(&checked_json(rest)?);
        self.rest = Some((rest.clone(), digest));
        Ok(digest)
    }

    fn check_messages(&mut self, messages: &[Message]) -> Result<(), AgentError> {
        let known = self.messages.iter().zip(messages);
        let same = known.take_while(|((known, _), now)| known == *now).count();
        self.messages.truncate(same);
        for message in &messages[same..] {
            let value = serde_json::to_value(message)?;
            require_clean(&value)?;
            let text = serde_json::to_vec(&value)?;
            let seen = Seen {
                digest: recode_ffi::sha256(&text),
                bytes: text.len() as u64,
            };
            self.messages.push((message.clone(), seen));
        }
        Ok(())
    }

    /// The messages of the last request.
    pub(crate) fn messages(&self) -> &[(Message, Seen)] {
        &self.messages
    }

    /// The hash of everything else in it.
    pub(crate) fn rest(&self) -> Option<&Digest> {
        self.rest.as_ref().map(|(_, digest)| digest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::{Block, Channel};
    use serde_json::json;

    const SECRET: &str = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";

    fn request(messages: &[Message]) -> ModelRequest {
        ModelRequest::simple("model", Channel::Main, "system", messages.to_vec())
    }

    fn conversation() -> Vec<Message> {
        let call = |n: usize| Block::ToolCall {
            id: format!("c{n}"),
            name: "read_file".into(),
            input: json!({"path": format!("{n}.txt")}),
        };
        let result =
            |n: usize| Block::tool_result_text(format!("c{n}"), format!("text {n}"), false);
        let mut all = vec![Message::user("go")];
        for n in 0..5 {
            all.push(Message::assistant(vec![call(n)]));
            all.push(Message::tool_results(vec![result(n)]));
        }
        all
    }

    /// A history built up over many requests gives the hash and the verdict of one seen at once.
    #[test]
    fn checking_bit_by_bit_is_checking_it_all() {
        let all = conversation();
        let mut kept = CheckedHistory::default();
        let mut hashes = std::collections::HashSet::new();
        for len in 1..=all.len() {
            let mut now = request(&all[..len]);
            let hash = kept.check(&mut now).unwrap();
            assert_eq!(hash, CheckedHistory::default().check(&mut now).unwrap());
            assert_eq!(
                hash,
                kept.check(&mut now).unwrap(),
                "the same request again"
            );
            assert_eq!(now.messages, all[..len], "the request is as it was");
            assert!(hashes.insert(hash), "each request has a hash of its own");
        }
        // Everything outside the messages counts too.
        let mut other = request(&all);
        other.max_output_tokens += 1;
        assert!(hashes.insert(kept.check(&mut other).unwrap()));
    }

    /// The id of a message does not vouch for it. Any change anywhere is seen, and scanned.
    #[test]
    fn a_message_that_changed_is_checked_again_wherever_it_is() {
        let all = conversation();
        for at in 0..all.len() {
            let mut kept = CheckedHistory::default();
            let before = kept.check(&mut request(&all)).unwrap();
            let mut changed = all.clone();
            changed[at].blocks.push(Block::text("more"));
            let after = kept.check(&mut request(&changed)).unwrap();
            assert_ne!(before, after, "{at}");
            assert_eq!(
                after,
                CheckedHistory::default()
                    .check(&mut request(&changed))
                    .unwrap()
            );

            changed[at]
                .blocks
                .push(Block::text(format!("key {SECRET}")));
            assert!(
                matches!(
                    kept.check(&mut request(&changed)),
                    Err(AgentError::Redaction)
                ),
                "{at}"
            );
            // Refused once, it is refused again: nothing of it was taken for checked.
            assert!(
                matches!(
                    kept.check(&mut request(&changed)),
                    Err(AgentError::Redaction)
                ),
                "{at}"
            );
            assert_eq!(kept.check(&mut request(&all)).unwrap(), before, "{at}");
        }
    }

    #[test]
    fn a_shorter_or_rewritten_history_is_not_taken_for_the_old_one() {
        let all = conversation();
        let mut kept = CheckedHistory::default();
        kept.check(&mut request(&all)).unwrap();
        let mut swapped = all.clone();
        swapped.swap(3, 5);
        for other in [&all[..4], &all[2..], &swapped[..], &[]] {
            let hash = kept.check(&mut request(other)).unwrap();
            assert_eq!(
                hash,
                CheckedHistory::default()
                    .check(&mut request(other))
                    .unwrap()
            );
        }
        // A credential in a tool's input, as the value of a key named like one, is found as before.
        let call = Block::ToolCall {
            id: "c".into(),
            name: "t".into(),
            input: json!({"password": "x"}),
        };
        let bad = [Message::user("go"), Message::assistant(vec![call])];
        assert!(matches!(
            kept.check(&mut request(&bad)),
            Err(AgentError::Redaction)
        ));
    }

    /// What is outside the messages is checked again as soon as it differs.
    #[test]
    fn changed_tools_and_instructions_are_checked_again() {
        let all = conversation();
        let mut kept = CheckedHistory::default();
        let before = kept.check(&mut request(&all)).unwrap();
        let mut tool = recode_core::ToolSpec::builtin(
            "look",
            "Look",
            json!({"type": "object"}),
            recode_core::Effect::ReadOnly,
        );
        let mut with_tool = request(&all);
        with_tool.tools.push(tool.clone());
        let after = kept.check(&mut with_tool).unwrap();
        assert_ne!(before, after);
        assert_eq!(
            after,
            CheckedHistory::default().check(&mut with_tool).unwrap()
        );
        tool.description = format!("Look with {SECRET}");
        with_tool.tools[0] = tool;
        let mut told = request(&all);
        told.system.push(recode_core::SystemPart::stable(SECRET));
        for mut bad in [with_tool, told] {
            for _ in 0..2 {
                assert!(matches!(kept.check(&mut bad), Err(AgentError::Redaction)));
            }
        }
        assert_eq!(kept.check(&mut request(&all)).unwrap(), before);
    }

    /// The reason for all this: what was checked before is kept, not checked again.
    #[test]
    fn only_new_messages_are_read() {
        let all = conversation();
        let mut kept = CheckedHistory::default();
        kept.check(&mut request(&all[..6])).unwrap();
        let place = |kept: &CheckedHistory| -> Vec<_> {
            let blocks = kept
                .messages
                .iter()
                .map(|(message, _)| message.blocks.as_ptr());
            blocks.take(6).collect()
        };
        let before = place(&kept);
        kept.check(&mut request(&all)).unwrap();
        assert_eq!(
            before,
            place(&kept),
            "a message checked again would be a new copy"
        );
        assert_eq!(kept.messages.len(), all.len());
    }
}
