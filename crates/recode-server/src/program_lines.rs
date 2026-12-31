//! The lines that an agent program prints, whatever bytes they hold and however long they are.
//!
//! A program can print bytes that are no text, such as part of a file that it read. What reads its output
//! must go on after them: a program whose output nobody reads is stopped by the system, and what it says of
//! its cost would be missed.

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

/// The most that is kept of one line. What a program says of its cost is far shorter.
const MAX_LINE: usize = 1024 * 1024;
/// The most that the transcript shows of one line. It holds 256 KB, so longer ones would drive out the rest.
#[cfg(any(feature = "labs", test))]
const MAX_SHOWN: usize = 64 * 1024;

pub(crate) struct Lines<R> {
    from: BufReader<R>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) text: String,
    /// How many bytes at its end were left out.
    pub(crate) left_out: usize,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    pub(crate) fn new(from: R) -> Self {
        Self {
            from: BufReader::new(from),
        }
    }

    /// The next line without its end, or `None` after the last one. Bytes that are no text become `�`.
    pub(crate) async fn next(&mut self) -> Option<Line> {
        let (mut kept, mut left_out, mut is_begun) = (Vec::new(), 0, false);
        loop {
            // An output that cannot be read has ended.
            let chunk = self.from.fill_buf().await.unwrap_or_default();
            if chunk.is_empty() {
                break;
            }
            is_begun = true;
            let end = chunk.iter().position(|byte| *byte == b'\n');
            let part = &chunk[..end.unwrap_or(chunk.len())];
            let (keep, rest) = part.split_at(part.len().min(MAX_LINE - kept.len()));
            kept.extend_from_slice(keep);
            left_out += rest.len();
            let read = part.len() + usize::from(end.is_some());
            self.from.consume(read);
            if end.is_some() {
                break;
            }
        }
        if kept.last() == Some(&b'\r') && left_out == 0 {
            kept.pop();
        }
        is_begun.then(|| Line {
            text: String::from_utf8_lossy(&kept).into_owned(),
            left_out,
        })
    }
}

impl Line {
    /// The line as the transcript of a run shows it.
    #[cfg(any(feature = "labs", test))]
    pub(crate) fn shown(self) -> String {
        let end = self.text.floor_char_boundary(MAX_SHOWN);
        let left_out = self.left_out + self.text.len() - end;
        if left_out == 0 {
            return self.text;
        }
        format!("{} [{left_out} more bytes]", &self.text[..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn lines_of(output: &[u8]) -> Vec<Line> {
        let mut lines = Lines::new(output);
        let mut all = Vec::new();
        while let Some(line) = lines.next().await {
            all.push(line);
        }
        all
    }

    fn whole(text: &str) -> Line {
        Line {
            text: text.into(),
            left_out: 0,
        }
    }

    #[tokio::test]
    async fn every_line_is_read_whatever_bytes_it_holds() {
        let read = lines_of(b"a\r\n\ncaf\xe9\n\xff\nlast").await;
        assert_eq!(
            read,
            ["a", "", "caf\u{fffd}", "\u{fffd}", "last"].map(whole)
        );
        assert_eq!(lines_of(b"").await, []);
    }

    #[tokio::test]
    async fn a_line_without_an_end_does_not_fill_the_memory() {
        let mut output = vec![b'x'; 3 * MAX_LINE];
        output.extend_from_slice(b"\nnext\n");
        let mut read = lines_of(&output).await;
        assert_eq!(read.pop(), Some(whole("next")));
        let long = read.pop().unwrap();
        assert_eq!((long.text.len(), long.left_out), (MAX_LINE, 2 * MAX_LINE));
        let shown = long.shown();
        assert!(shown.len() < MAX_SHOWN + 100);
        assert!(shown.ends_with(&format!("[{} more bytes]", 3 * MAX_LINE - MAX_SHOWN)));
    }

    #[test]
    fn a_shown_line_ends_between_two_characters() {
        let line = whole(&"é".repeat(MAX_SHOWN));
        assert!(
            line.shown()
                .ends_with(&format!("é [{MAX_SHOWN} more bytes]"))
        );
    }
}
