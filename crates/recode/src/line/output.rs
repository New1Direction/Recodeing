//! The queue between a turn, which makes lines of JSON and cannot wait, and the thread that prints
//! them.
//!
//! Lines can be made faster than they are printed: a proxy lets go of a whole reply at once, or
//! whoever reads the output is slow. They wait in memory until then.
//!
//! # Limits
//!
//! - At most [`MAX_QUEUED_BYTES`] wait. A line above that is refused, and the caller stops the turn
//!   rather than leave a line out.

use recode_core::CancellationToken;
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::mpsc;

/// Room for about a hundred thousand pieces of a reply.
pub(super) const MAX_QUEUED_BYTES: usize = 16 * 1024 * 1024;
/// How much is printed in one go.
const BATCH_BYTES: usize = 1024 * 1024;

/// The line was not queued: there was no room for it, or printing has ended.
#[derive(Debug)]
pub(super) struct NotQueued;

pub(super) struct LineSender {
    lines: mpsc::UnboundedSender<String>,
    waiting: Arc<AtomicUsize>,
    max_bytes: usize,
}

pub(super) struct LineReceiver {
    lines: mpsc::UnboundedReceiver<String>,
    waiting: Arc<AtomicUsize>,
}

pub(super) fn queue(max_bytes: usize) -> (LineSender, LineReceiver) {
    let (sender, receiver) = mpsc::unbounded_channel();
    let waiting = Arc::new(AtomicUsize::new(0));
    let ours = LineSender {
        lines: sender,
        waiting: waiting.clone(),
        max_bytes,
    };
    let theirs = LineReceiver {
        lines: receiver,
        waiting,
    };
    (ours, theirs)
}

impl LineSender {
    pub(super) fn push(&self, line: String) -> Result<(), NotQueued> {
        let bytes = line.len();
        let before = self.waiting.fetch_add(bytes, Ordering::AcqRel);
        if before.saturating_add(bytes) > self.max_bytes {
            self.waiting.fetch_sub(bytes, Ordering::AcqRel);
            return Err(NotQueued);
        }
        self.lines.send(line).map_err(|_| NotQueued)
    }
}

impl LineReceiver {
    fn taken(&self, line: String) -> String {
        self.waiting.fetch_sub(line.len(), Ordering::AcqRel);
        line
    }

    /// The next line that is already there.
    pub(super) fn try_next(&mut self) -> Option<String> {
        let line = self.lines.try_recv().ok()?;
        Some(self.taken(line))
    }

    /// Prints until every sender is gone. A failure to print cancels the turn.
    pub(super) fn print(
        mut self,
        out: &mut impl Write,
        cancel: &CancellationToken,
    ) -> io::Result<()> {
        while let Some(first) = self.lines.blocking_recv() {
            let mut batch = self.taken(first);
            while batch.len() < BATCH_BYTES
                && let Some(next) = self.try_next()
            {
                batch.push_str(&next);
            }
            let printed = out.write_all(batch.as_bytes()).and_then(|()| out.flush());
            if let Err(error) = printed {
                cancel.cancel();
                return Err(error);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_small_lines_are_kept_in_order_while_nobody_reads() {
        let (sender, receiver) = queue(MAX_QUEUED_BYTES);
        let lines: Vec<String> = (0..50_000).map(|n| format!("{n}\n")).collect();
        for line in &lines {
            sender.push(line.clone()).unwrap();
        }
        drop(sender);
        let mut printed = Vec::new();
        receiver
            .print(&mut printed, &CancellationToken::new())
            .unwrap();
        assert!(printed == lines.concat().into_bytes());
    }

    #[test]
    fn a_line_without_room_is_refused_until_there_is_some() {
        let (sender, mut receiver) = queue(8);
        sender.push("12345678".into()).unwrap();
        assert!(sender.push("9".into()).is_err());
        assert_eq!(receiver.try_next().unwrap(), "12345678");
        sender.push("9".into()).unwrap();
        assert_eq!(receiver.try_next().unwrap(), "9");
    }

    #[test]
    fn output_that_cannot_be_written_cancels_the_turn() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (sender, receiver) = queue(8);
        sender.push("1".into()).unwrap();
        let cancel = CancellationToken::new();
        assert!(receiver.print(&mut Closed, &cancel).is_err());
        assert!(cancel.is_cancelled());
        assert!(sender.push("2".into()).is_err());
    }
}
