//! Reading one project file whole, for the tools that go through many.

use std::fs::File;
use std::io::Read;

/// The bytes of an open file, or `None` when it is not a regular file, cannot be read, holds a
/// zero byte (so it is not text) or has more than `max` bytes.
///
/// The buffer is sized from the file, so a file takes one read and one more that finds its end.
/// Growing a buffer from nothing takes about eight reads for one kilobyte.
pub(crate) fn read_text_bytes(mut file: File, max: u64) -> Option<Vec<u8>> {
    let info = file.metadata().ok()?;
    if !info.is_file() || info.len() > max {
        return None;
    }
    let mut bytes = vec![0; usize::try_from(info.len()).ok()?.checked_add(1)?];
    let mut filled = 0;
    while let Some(room) = bytes.get_mut(filled..).filter(|room| !room.is_empty()) {
        match file.read(room) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    bytes.truncate(filled);
    // It grew since it was inspected: read the rest, up to one byte past the limit.
    if filled as u64 > info.len() {
        let room = max.saturating_add(1).saturating_sub(filled as u64);
        file.take(room).read_to_end(&mut bytes).ok()?;
    }
    (bytes.len() as u64 <= max && !bytes.contains(&0)).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, Write};

    fn file(bytes: &[u8]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        file.rewind().unwrap();
        file
    }

    #[test]
    fn a_file_is_read_whole_up_to_the_limit() {
        for size in [0, 1, 1180, 8192, 100_000] {
            let text = vec![b'a'; size];
            assert_eq!(read_text_bytes(file(&text), 100_000), Some(text));
        }
        assert_eq!(read_text_bytes(file(&[b'a'; 101]), 100), None);
        assert_eq!(read_text_bytes(file(b"a\0b"), 100), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_whose_size_reads_as_zero_is_still_read() {
        let status = File::open("/proc/self/status").unwrap();
        assert_eq!(status.metadata().unwrap().len(), 0);
        let bytes = read_text_bytes(status, 1 << 20).unwrap();
        assert!(bytes.starts_with(b"Name:") && bytes.ends_with(b"\n"));
        assert_eq!(
            read_text_bytes(File::open("/proc/self/status").unwrap(), 100),
            None
        );
    }

    #[test]
    fn a_directory_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(
            read_text_bytes(File::open(folder.path()).unwrap(), 100),
            None
        );
    }
}
