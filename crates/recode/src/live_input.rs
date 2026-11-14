//! Input lines bounded by a total byte limit for structured CLI modes.
//!
//! Dropping a `next` future preserves consumed bytes. This does not interrupt an underlying
//! operating-system read: Tokio stdin may still have a blocking read waiting in a worker thread.

use anyhow::{Context, Result, bail};
use std::io::{self, Read};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use tokio::sync::mpsc;

pub(super) enum LiveEvent {
    Line { number: u64, bytes: Vec<u8> },
    End,
    Limit { number: u64 },
    ReadError { number: u64 },
}

/// Reads stdin on a detached thread so a waiting OS read does not hold the async runtime open.
pub(super) struct LiveInput {
    receiver: mpsc::Receiver<LiveEvent>,
    next_number: u64,
    terminal_seen: bool,
}

impl LiveInput {
    pub(super) fn stdin(limit: usize) -> io::Result<Self> {
        Self::spawn(io::stdin(), limit)
    }

    fn spawn<R: Read + Send + 'static>(mut reader: R, limit: usize) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel(8);
        std::thread::Builder::new()
            .name("recode-live-input".into())
            .spawn(move || pump(&mut reader, sender, limit))?;
        Ok(Self {
            receiver,
            next_number: 1,
            terminal_seen: false,
        })
    }

    pub(super) async fn next(&mut self) -> Option<LiveEvent> {
        let event = self.receiver.recv().await;
        match &event {
            Some(LiveEvent::Line { number, .. }) => {
                self.next_number = number.saturating_add(1);
            }
            Some(LiveEvent::End | LiveEvent::Limit { .. } | LiveEvent::ReadError { .. }) => {
                self.terminal_seen = true;
            }
            None if !self.terminal_seen => {
                self.terminal_seen = true;
                return Some(LiveEvent::ReadError {
                    number: self.next_number,
                });
            }
            None => {}
        }
        event
    }
}

fn pump(reader: &mut impl Read, sender: mpsc::Sender<LiveEvent>, limit: usize) {
    let mut buffer = [0u8; 8192];
    let mut line = Vec::new();
    let mut number = 1u64;
    let mut total = 0usize;
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                let _ = sender.blocking_send(LiveEvent::ReadError { number });
                return;
            }
        };
        if count == 0 {
            if !line.is_empty()
                && sender
                    .blocking_send(LiveEvent::Line {
                        number,
                        bytes: line,
                    })
                    .is_err()
            {
                return;
            }
            let _ = sender.blocking_send(LiveEvent::End);
            return;
        }
        for byte in &buffer[..count] {
            if total == limit {
                let _ = sender.blocking_send(LiveEvent::Limit { number });
                return;
            }
            total += 1;
            if *byte == b'\n' {
                if sender
                    .blocking_send(LiveEvent::Line {
                        number,
                        bytes: std::mem::take(&mut line),
                    })
                    .is_err()
                {
                    return;
                }
                number = number.saturating_add(1);
            } else {
                line.push(*byte);
            }
        }
    }
}

pub(super) struct InputLines<R> {
    reader: R,
    pending: Vec<u8>,
    consumed: usize,
    limit: usize,
    done: bool,
}

impl<R: AsyncBufRead + Unpin> InputLines<R> {
    pub(super) fn new(reader: R, limit: usize) -> Self {
        Self {
            reader,
            pending: Vec::new(),
            consumed: 0,
            limit,
            done: false,
        }
    }

    /// Returns a line without its newline. A partial line is retained if this future is cancelled.
    /// A size error is final; callers must not resume reading the same input afterward.
    pub(super) async fn next(&mut self) -> Result<Option<Vec<u8>>> {
        if self.done {
            return Ok(None);
        }
        loop {
            let buffer = match self.reader.fill_buf().await {
                Ok(buffer) => buffer,
                Err(error) => {
                    self.done = true;
                    return Err(error).context("could not read JSON input");
                }
            };
            if buffer.is_empty() {
                self.done = true;
                return if self.pending.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(std::mem::take(&mut self.pending)))
                };
            }
            let newline = buffer.iter().position(|byte| *byte == b'\n');
            let data_len = newline.unwrap_or(buffer.len());
            let consumed = data_len + usize::from(newline.is_some());
            if consumed > self.limit.saturating_sub(self.consumed) {
                self.done = true;
                bail!("JSON input exceeds {} bytes", self.limit);
            }
            self.pending.extend_from_slice(&buffer[..data_len]);
            self.consumed += consumed;
            self.reader.consume(consumed);
            if newline.is_some() {
                return Ok(Some(std::mem::take(&mut self.pending)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn cancelling_a_partial_read_keeps_the_unfinished_line() {
        let (mut writer, reader) = tokio::io::duplex(64);
        let mut lines = InputLines::new(BufReader::new(reader), 64);
        writer.write_all(b"first ").await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), lines.next())
                .await
                .is_err()
        );
        writer.write_all(b"second\nlast").await.unwrap();
        drop(writer);
        assert_eq!(lines.next().await.unwrap(), Some(b"first second".to_vec()));
        assert_eq!(lines.next().await.unwrap(), Some(b"last".to_vec()));
        assert_eq!(lines.next().await.unwrap(), None);
    }

    #[tokio::test]
    async fn byte_limit_counts_newlines_and_stops_on_excess() {
        let mut exact = InputLines::new(BufReader::new(&b"a\nb\n"[..]), 4);
        assert_eq!(exact.next().await.unwrap(), Some(b"a".to_vec()));
        assert_eq!(exact.next().await.unwrap(), Some(b"b".to_vec()));
        assert_eq!(exact.next().await.unwrap(), None);
        let mut excess = InputLines::new(BufReader::new(&b"a\nb\n"[..]), 3);
        assert_eq!(excess.next().await.unwrap(), Some(b"a".to_vec()));
        assert!(excess.next().await.is_err());
        assert_eq!(excess.next().await.unwrap(), None);
    }

    #[tokio::test]
    async fn read_errors_are_final() {
        use std::pin::Pin;
        use std::task::{Context, Poll};
        use tokio::io::{AsyncRead, ReadBuf};

        struct BrokenReader;
        impl AsyncRead for BrokenReader {
            fn poll_read(
                self: Pin<&mut Self>,
                _: &mut Context<'_>,
                _: &mut ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Err(std::io::Error::other("fixture failure")))
            }
        }
        let mut lines = InputLines::new(BufReader::new(BrokenReader), 64);
        assert!(lines.next().await.is_err());
        assert_eq!(lines.next().await.unwrap(), None);
    }

    #[tokio::test]
    async fn live_reader_delivers_complete_lines_and_partial_eof() {
        let mut input = LiveInput::spawn(io::Cursor::new(b"first\nsecond".to_vec()), 64).unwrap();
        assert!(
            matches!(input.next().await, Some(LiveEvent::Line { number: 1, bytes }) if bytes == b"first")
        );
        assert!(
            matches!(input.next().await, Some(LiveEvent::Line { number: 2, bytes }) if bytes == b"second")
        );
        assert!(matches!(input.next().await, Some(LiveEvent::End)));
        assert!(input.next().await.is_none());
    }

    #[tokio::test]
    async fn live_reader_stops_at_the_total_byte_limit() {
        let mut input = LiveInput::spawn(io::Cursor::new(b"one\ntwo\n".to_vec()), 5).unwrap();
        assert!(
            matches!(input.next().await, Some(LiveEvent::Line { number: 1, bytes }) if bytes == b"one")
        );
        assert!(matches!(
            input.next().await,
            Some(LiveEvent::Limit { number: 2 })
        ));
        assert!(input.next().await.is_none());
    }

    #[tokio::test]
    async fn live_reader_reports_a_read_error_and_stops() {
        struct Broken;
        impl io::Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("fixture failure"))
            }
        }
        let mut input = LiveInput::spawn(Broken, 64).unwrap();
        assert!(matches!(
            input.next().await,
            Some(LiveEvent::ReadError { number: 1 })
        ));
        assert!(input.next().await.is_none());
    }

    #[tokio::test]
    async fn unexpected_reader_exit_is_not_treated_as_eof() {
        let (sender, receiver) = mpsc::channel(2);
        assert!(
            sender
                .send(LiveEvent::Line {
                    number: 1,
                    bytes: b"first".to_vec()
                })
                .await
                .is_ok()
        );
        drop(sender);
        let mut input = LiveInput {
            receiver,
            next_number: 1,
            terminal_seen: false,
        };
        assert!(matches!(
            input.next().await,
            Some(LiveEvent::Line { number: 1, .. })
        ));
        assert!(matches!(
            input.next().await,
            Some(LiveEvent::ReadError { number: 2 })
        ));
        assert!(input.next().await.is_none());
    }
}
