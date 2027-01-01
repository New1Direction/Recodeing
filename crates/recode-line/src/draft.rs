//! The reply that is being written, piece by piece.

use crate::message::{ContentBlock, DraftBody, StreamEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlockKind {
    Text,
    Thinking,
    Tool,
}

/// The reply the model is writing right now.
#[derive(Debug, Default)]
pub(super) struct Draft {
    /// `message_start` has been written.
    announced: bool,
    next_index: u32,
    open: Option<(BlockKind, u32)>,
    /// Text so far, kept so an abandoned request can be reported.
    pub(super) text: String,
}

impl Draft {
    /// Make a block of `kind` the open one, closing another first. Returns its index.
    pub(super) fn open_block(
        &mut self,
        kind: BlockKind,
        empty: ContentBlock,
        events: &mut Vec<StreamEvent>,
    ) -> u32 {
        if !self.announced {
            self.announced = true;
            events.push(StreamEvent::MessageStart {
                message: DraftBody::default(),
            });
        }
        if let Some((open, index)) = self.open {
            // Consecutive text (or thinking) deltas extend one block; every tool call is its own.
            if open == kind && kind != BlockKind::Tool {
                return index;
            }
            events.push(StreamEvent::ContentBlockStop { index });
        }
        let index = self.next_index;
        self.next_index += 1;
        events.push(StreamEvent::ContentBlockStart {
            index,
            content_block: empty,
        });
        self.open = Some((kind, index));
        index
    }

    /// The reply starts over. Another `message_start` says so at once to whoever was shown the beginning.
    pub(super) fn start_over(&mut self, events: &mut Vec<StreamEvent>) {
        let announced = self.announced;
        *self = Self {
            announced,
            ..Self::default()
        };
        if announced {
            events.push(StreamEvent::MessageStart {
                message: DraftBody::default(),
            });
        }
    }

    /// The whole message arrived: close what is open.
    pub(super) fn close(&mut self, events: &mut Vec<StreamEvent>) {
        if !self.announced {
            return;
        }
        if let Some((_, index)) = self.open.take() {
            events.push(StreamEvent::ContentBlockStop { index });
        }
        events.push(StreamEvent::MessageStop);
    }
}
