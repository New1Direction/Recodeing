//! A reply that was cut off.
//!
//! Claude Code asks again by itself. What it does then was seen with 2.1.358, on 2027-01-01:
//!
//! - It had told no block of the reply whole (an `assistant` line): it sends the same request again. The reply starts over.
//! - It had told one: it shows the model that block, and asks it to go on after it, which a `user` line says. The block is
//!   part of the reply, and nothing else that was streamed is.
//! - It gives up: it sends what it has of a block that it had not told whole, as a message of its own.

use recode_core::StreamEvent;
use serde_json::Value;
use std::collections::BTreeMap;

/// What blocks say, by their place in the reply.
#[derive(Default)]
pub(super) struct Said {
    pub(super) text: BTreeMap<u32, String>,
    pub(super) thinking: BTreeMap<u32, String>,
}

impl Said {
    pub(super) fn of(blocks: &[Value]) -> Self {
        let mut said = Self::default();
        for (place, block) in (0..).zip(blocks) {
            let part = |kind: &str| block.get(kind).and_then(Value::as_str).map(str::to_owned);
            said.text.extend(part("text").map(|text| (place, text)));
            said.thinking
                .extend(part("thinking").map(|text| (place, text)));
        }
        said
    }

    /// Whether it is all that was streamed.
    pub(super) fn is_all_of(
        &self,
        text: &BTreeMap<u32, String>,
        thinking: &BTreeMap<u32, String>,
    ) -> bool {
        words(self.text.values()) == words(text.values())
            && words(self.thinking.values()) == words(thinking.values())
    }

    /// It, told once more.
    pub(super) fn events(&self) -> Vec<StreamEvent> {
        let mut events = BTreeMap::new();
        for (&index, text) in &self.thinking {
            let delta = text.clone();
            events.insert(index, StreamEvent::Thinking { index, delta });
        }
        for (&index, text) in &self.text {
            let delta = text.clone();
            events.insert(index, StreamEvent::Text { index, delta });
        }
        let whole = |(index, event)| [event, StreamEvent::BlockEnd { index }];
        events.into_iter().flat_map(whole).collect()
    }
}

/// The reply that the message `id` belongs to. When Claude Code gives up, it puts `msg_cut_` before it.
pub(super) fn reply_of(id: &str) -> &str {
    id.strip_prefix("msg_cut_").unwrap_or(id)
}

/// Whether `content` says no more than what was `streamed` last.
pub(super) fn is_repeated<'a>(
    content: &[Value],
    streamed: impl Iterator<Item = &'a String>,
) -> bool {
    let said = words(Said::of(content).text.values());
    !said.is_empty() && said == words(streamed)
}

fn words<'a>(texts: impl Iterator<Item = &'a String>) -> String {
    texts.map(String::as_str).collect()
}
