//! What is said to the browser and by it: JSON messages, each ended by a zero byte.

use super::MOST_OF_A_PAGE;
use bytes::BytesMut;
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{Error, ErrorKind, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::task::coop::consume_budget;

/// The text of a page comes in one message, in which a character can take six bytes.
const LONGEST_MESSAGE: usize = 6 * MOST_OF_A_PAGE + (1 << 20);

/// Whoever stops waiting here loses nothing: what is not sent, or not taken, is kept.
pub(super) struct Pipes {
    to: ChildStdin,
    from: ChildStdout,
    unsent: VecDeque<u8>,
    read: BytesMut,
    /// So much of `read` is known to have no end of a message.
    searched: usize,
}

impl Pipes {
    pub(super) fn new(to: ChildStdin, from: ChildStdout) -> Pipes {
        Pipes {
            to,
            from,
            unsent: VecDeque::new(),
            read: BytesMut::new(),
            searched: 0,
        }
    }

    /// Has a message sent while the next one is waited for.
    pub(super) fn send(&mut self, message: &Value) {
        self.unsent.extend(message.to_string().into_bytes());
        self.unsent.push_back(0);
    }

    /// The next message, when all is sent. So of many files that a page asks for, one is in memory.
    pub(super) async fn next(&mut self) -> Result<Value> {
        loop {
            // A page can say something without end, and the time limit of a caller counts only in a pause.
            consume_budget().await;
            if self.unsent.is_empty()
                && let Some(message) = self.take()?
            {
                match parsed(&message) {
                    Ok(message) => return Ok(message),
                    // Whoever waits for it finds that there was no answer.
                    Err(_) => continue,
                }
            }
            // Both at once: otherwise each side could wait for the other to read.
            tokio::select! {
                sent = self.to.write_buf(&mut self.unsent), if !self.unsent.is_empty() => {
                    sent?;
                }
                read = self.from.read_buf(&mut self.read), if self.read.len() <= LONGEST_MESSAGE => {
                    if read? == 0 {
                        return Err(ErrorKind::UnexpectedEof.into());
                    }
                }
            }
        }
    }

    /// A message that is there already. What comes after it is not moved: with many of them, that would take ever longer.
    fn take(&mut self) -> Result<Option<BytesMut>> {
        let unsearched = &self.read[self.searched..];
        let Some(end) = unsearched.iter().position(|byte| *byte == 0) else {
            self.searched = self.read.len();
            if self.searched > LONGEST_MESSAGE {
                return Err(Error::new(ErrorKind::InvalidData, "it says too much"));
            }
            return Ok(None);
        };
        let mut message = self.read.split_to(self.searched + end + 1);
        message.truncate(message.len() - 1);
        self.searched = 0;
        Ok(Some(message))
    }
}

/// A text of a page can hold half of a character. The browser says it as it is, and here that is no JSON.
fn parsed(message: &[u8]) -> serde_json::Result<Value> {
    serde_json::from_slice(message)
        .or_else(|_| serde_json::from_slice(&with_whole_characters(message)))
}

/// Has U+FFFD in the place of each half.
fn with_whole_characters(message: &[u8]) -> Vec<u8> {
    let mut whole = Vec::with_capacity(message.len());
    let mut rest = message;
    while let Some(at) = rest.iter().position(|byte| *byte == b'\\') {
        let (before, escape) = rest.split_at(at);
        let next = escape.get(6..).and_then(code_unit);
        let (length, is_half) = match code_unit(escape) {
            Some(0xd800..=0xdbff) if matches!(next, Some(0xdc00..=0xdfff)) => (12, false),
            Some(0xd800..=0xdfff) => (6, true),
            Some(_) => (6, false),
            // Such as `\\`, after which `ud83d` is a text like any other.
            None => (2, false),
        };
        let (escape, after) = escape.split_at(length.min(escape.len()));
        whole.extend_from_slice(before);
        whole.extend_from_slice(if is_half { br"\ufffd" } else { escape });
        rest = after;
    }
    whole.extend_from_slice(rest);
    whole
}

/// What an escape such as `\ud83d` stands for, if `text` begins with one.
fn code_unit(text: &[u8]) -> Option<u16> {
    let digits = text.strip_prefix(br"\u")?.get(..4)?;
    u16::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}
