//! What is kept of what a program prints.

use std::io;
use tokio::io::{AsyncRead, AsyncReadExt};

/// How much is kept of the start of a stream, and how much of its end.
pub const KEPT_AT_EACH_END: usize = 1024 * 1024;
/// How much is read of a stream at once.
const READ_AT_ONCE: usize = 8 * 1024;

/// What is kept of one stream: its start, and its end.
#[derive(Default)]
pub(super) struct Kept {
    start: Vec<u8>,
    end: Vec<u8>,
    left_out: usize,
    /// More than this is an error. Without it, the middle is left out.
    most: Option<usize>,
}

impl Kept {
    /// All of the stream, which may have `most` bytes.
    pub(super) fn all_up_to(most: Option<usize>) -> Kept {
        Kept {
            most,
            ..Kept::default()
        }
    }

    /// Reads `stream` to its end, also past what is kept, so that the program is never stuck on a full pipe.
    pub(super) async fn take_all(
        &mut self,
        stream: &mut Option<impl AsyncRead + Unpin>,
    ) -> io::Result<()> {
        let Some(stream) = stream else { return Ok(()) };
        // Not in the future itself: that would be moved and kept with every wait for a program.
        let mut buffer = vec![0u8; READ_AT_ONCE];
        loop {
            match stream.read(&mut buffer).await? {
                0 => return Ok(()),
                read => self.take(&buffer[..read])?,
            }
        }
    }

    pub(super) fn take(&mut self, read: &[u8]) -> io::Result<()> {
        if let Some(most) = self.most {
            if self.start.len() + read.len() > most {
                let said = format!("it printed more than {most} bytes");
                return Err(io::Error::other(said));
            }
            self.start.extend_from_slice(read);
            return Ok(());
        }
        let room = KEPT_AT_EACH_END.saturating_sub(self.start.len());
        let (first, rest) = read.split_at(read.len().min(room));
        self.start.extend_from_slice(first);
        self.end.extend_from_slice(rest);
        // Twice as much is let in before the oldest goes, so that bytes are not moved at every read.
        if self.end.len() > 2 * KEPT_AT_EACH_END {
            self.cut();
        }
        Ok(())
    }

    fn cut(&mut self) {
        let over = self.end.len().saturating_sub(KEPT_AT_EACH_END);
        self.end.drain(..over);
        self.left_out += over;
    }

    pub(super) fn whole(mut self) -> Vec<u8> {
        self.cut();
        if self.left_out > 0 {
            let said = format!("\n[{} bytes left out here]\n", self.left_out);
            self.start.extend_from_slice(said.as_bytes());
        }
        self.start.append(&mut self.end);
        self.start
    }
}
