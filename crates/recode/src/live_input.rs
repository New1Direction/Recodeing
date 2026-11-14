//! Input lines bounded by a total byte limit for structured CLI modes.
//!
//! Dropping a `next` future preserves consumed bytes. This does not interrupt an underlying
//! operating-system read: Tokio stdin may still have a blocking read waiting in a worker thread.

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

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
}
