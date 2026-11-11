//! Small helpers shared inside the crate.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Lock a mutex. A poisoned mutex is used as it is: every critical section in this crate leaves
/// the data consistent at each step, so a panic elsewhere must not take MCP down with it.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The last `max` bytes written to it. Used for a server's stderr, which can be endless.
pub(crate) struct Tail {
    max: usize,
    state: Mutex<TailState>,
}

#[derive(Default)]
struct TailState {
    bytes: VecDeque<u8>,
    /// Older bytes were dropped, so the buffer may begin in the middle of a line.
    dropped: bool,
}

impl Tail {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            max,
            state: Mutex::new(TailState::default()),
        }
    }

    pub(crate) fn push(&self, chunk: &[u8]) {
        let mut state = lock(&self.state);
        // Only the end of a chunk larger than the whole buffer can survive.
        let kept = &chunk[chunk.len().saturating_sub(self.max)..];
        let overflow = (state.bytes.len() + kept.len()).saturating_sub(self.max);
        state.dropped |= overflow > 0 || kept.len() < chunk.len();
        state.bytes.drain(..overflow);
        state.bytes.extend(kept);
    }

    /// Everything kept, as text. Bytes that are not UTF-8 are replaced, never dropped silently.
    ///
    /// Once older output has been dropped, the text starts at the first whole line: the cut-off
    /// start of a line is left out, because half a word (or half a token) helps nobody.
    pub(crate) fn text(&self) -> String {
        let state = lock(&self.state);
        let (front, back) = state.bytes.as_slices();
        let mut joined = Vec::with_capacity(state.bytes.len());
        joined.extend_from_slice(front);
        joined.extend_from_slice(back);
        let whole_lines = match joined.iter().position(|byte| *byte == b'\n') {
            Some(newline) if state.dropped => &joined[newline + 1..],
            _ => &joined[..],
        };
        String::from_utf8_lossy(whole_lines).into_owned()
    }

    /// The end of the tail on one line, at most `max_bytes` long, for use inside a message.
    #[cfg(test)]
    pub(crate) fn quote(&self, max_bytes: usize) -> String {
        one_line_end(&self.text(), max_bytes)
    }
}

/// The end of `text` on one line, at most `max_bytes` long, for use inside a message.
pub(crate) fn one_line_end(text: &str, max_bytes: usize) -> String {
    let text = text.trim();
    let mut start = text.len().saturating_sub(max_bytes);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text`, or its first `max_bytes` bytes and a note of how much more there was. For text a
/// server wrote that ends up in an error or a log line.
pub(crate) fn clip(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} [and {} more bytes]", &text[..end], text.len() - end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tail_keeps_only_the_end() {
        let tail = Tail::new(8);
        assert_eq!(tail.text(), "");
        tail.push(b"abc");
        tail.push(b"defgh");
        assert_eq!(tail.text(), "abcdefgh");
        tail.push(b"ij");
        assert_eq!(tail.text(), "cdefghij");
        tail.push(b"0123456789ABCDEF");
        assert_eq!(tail.text(), "89ABCDEF");
        tail.push(b"");
        assert_eq!(tail.text(), "89ABCDEF");
    }

    #[test]
    fn once_output_was_dropped_the_tail_starts_at_a_whole_line() {
        let tail = Tail::new(16);
        tail.push(b"secret-abcdef\nline two\n");
        assert_eq!(
            tail.text(),
            "line two\n",
            "the cut-off end of the first line is left out"
        );
        tail.push(b"3\n");
        assert_eq!(tail.text(), "line two\n3\n");
        // Nothing dropped: the first line is whole and stays.
        let whole = Tail::new(64);
        whole.push(b"one\ntwo\n");
        assert_eq!(whole.text(), "one\ntwo\n");
    }

    #[test]
    fn clipping_keeps_the_start_and_says_how_much_is_missing() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("0123456789abc", 10), "0123456789 [and 3 more bytes]");
        assert_eq!(clip("ééé", 3), "é [and 4 more bytes]");
        assert_eq!(one_line_end("a\nb  c\n", 100), "a b c");
        assert_eq!(one_line_end("abcdef", 3), "def");
    }

    #[test]
    fn quoting_flattens_lines_and_respects_character_boundaries() {
        let tail = Tail::new(1024);
        tail.push("first line\nsecond  line\n  é fin\n".as_bytes());
        assert_eq!(tail.quote(1024), "first line second line é fin");
        assert_eq!(tail.quote(5), "fin");
        assert_eq!(tail.quote(0), "");
    }

    #[test]
    fn bytes_that_are_not_text_do_not_break_it() {
        let tail = Tail::new(16);
        tail.push(&[0xff, 0xfe, b'o', b'k']);
        assert!(tail.text().ends_with("ok"));
    }

    #[test]
    fn a_poisoned_lock_is_still_usable() {
        let shared = std::sync::Arc::new(Mutex::new(1));
        let clone = shared.clone();
        let _ = std::thread::spawn(move || {
            let _held = clone.lock().unwrap();
            panic!("poison it");
        })
        .join();
        assert!(shared.is_poisoned());
        *lock(&shared) += 1;
        assert_eq!(*lock(&shared), 2);
    }
}
