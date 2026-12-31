//! Texts that a recording needs and that are saved nowhere else: the instructions and the tool list of a request, and
//! what a helper was told and found. They stand one after another in a file beside the recording, which says where each
//! of them is.
//!
//! What comes in here was checked for credentials by whoever sends it: it is what a request to the model carries.
//!
//! # Limits
//!
//! - A text of more than [`MOST_BYTES`] is not kept, and none is once the file has [`MOST_IN_ALL`].
//! - Nothing is forced to the disk. What a power cut damaged has another digest than the recording says, and counts as
//!   not there.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Write as _};
use std::os::unix::fs::{FileExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

/// The name of the file, in the folder of its conversation.
pub const FILE: &str = "bodies.jsonl";
/// The longest text that is kept.
pub const MOST_BYTES: u64 = 8 * 1024 * 1024;
/// When the file is as long as this, nothing more is kept.
pub const MOST_IN_ALL: u64 = 512 * 1024 * 1024;

/// The digest of `bytes`, as the recording has it.
pub fn digest(bytes: &[u8]) -> String {
    hex::encode(recode_ffi::sha256(bytes))
}

/// The text with this digest, which begins at `at` and has this many bytes, when it is there and whole.
pub fn read(folder: &Path, digest: &str, at: u64, bytes: u64) -> Option<Vec<u8>> {
    if bytes > MOST_BYTES {
        return None;
    }
    let mut text = vec![0; usize::try_from(bytes).ok()?];
    let file = File::open(folder.join(FILE)).ok()?;
    file.read_exact_at(&mut text, at).ok()?;
    (self::digest(&text) == digest).then_some(text)
}

/// Puts texts at the end of the file. Only the process that records the conversation does that.
pub(crate) struct Bodies {
    path: PathBuf,
    file: Option<File>,
    length: u64,
    /// Where the texts of this process are.
    known: HashMap<String, u64>,
}

impl Bodies {
    /// Nothing is made before the first text is kept.
    pub fn of(folder: &Path) -> Self {
        Self {
            path: folder.join(FILE),
            file: None,
            length: 0,
            known: HashMap::new(),
        }
    }

    /// Keep `text`, whose digest is `digest`. Where it begins, or `None` when it could not be kept.
    pub fn keep(&mut self, digest: &str, text: &[u8]) -> Option<u64> {
        if let Some(at) = self.known.get(digest) {
            return Some(*at);
        }
        let length = text.len() as u64;
        if length > MOST_BYTES || self.length + length > MOST_IN_ALL {
            return None;
        }
        let at = self.put(text).ok()?;
        self.known.insert(digest.to_owned(), at);
        Some(at)
    }

    fn put(&mut self, text: &[u8]) -> io::Result<u64> {
        let mut file = match self.file.take() {
            Some(file) => file,
            None => {
                let mut options = File::options();
                let options = options.append(true).create(true).mode(0o600);
                let file = options.open(&self.path)?;
                self.length = file.metadata()?.len();
                file
            }
        };
        let at = self.length;
        let mut line = Vec::with_capacity(text.len() + 1);
        line.extend_from_slice(text);
        line.push(b'\n');
        // After an error nobody knows how much of it is there, and the file is asked for its length again.
        file.write_all(&line)?;
        self.length += line.len() as u64;
        self.file = Some(file);
        Ok(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(bodies: &mut Bodies, text: &[u8]) -> Option<u64> {
        bodies.keep(&digest(text), text)
    }

    fn found(folder: &Path, text: &[u8], at: u64) -> Option<Vec<u8>> {
        read(folder, &digest(text), at, text.len() as u64)
    }

    #[test]
    fn a_text_is_kept_once_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut bodies = Bodies::of(dir.path());
        assert!(!dir.path().join(FILE).exists(), "nothing was kept yet");
        let first = kept(&mut bodies, b"[\"what it was told\"]").unwrap();
        let second = kept(&mut bodies, b"[\"what it found\"]").unwrap();
        assert_eq!(kept(&mut bodies, b"[\"what it was told\"]"), Some(first));
        let text = std::fs::read(dir.path().join(FILE)).unwrap();
        assert_eq!(text, b"[\"what it was told\"]\n[\"what it found\"]\n");
        for (text, at) in [
            (&b"[\"what it was told\"]"[..], first),
            (b"[\"what it found\"]", second),
        ] {
            assert_eq!(found(dir.path(), text, at).unwrap(), text);
        }
    }

    #[test]
    fn the_next_process_goes_on_behind_the_last() {
        let dir = tempfile::tempdir().unwrap();
        kept(&mut Bodies::of(dir.path()), b"one").unwrap();
        // It was killed in the middle of the next one.
        let mut file = File::options()
            .append(true)
            .open(dir.path().join(FILE))
            .unwrap();
        file.write_all(b"tw").unwrap();
        let at = kept(&mut Bodies::of(dir.path()), b"three").unwrap();
        assert_eq!(found(dir.path(), b"three", at).unwrap(), b"three");
        assert_eq!(found(dir.path(), b"one", 0).unwrap(), b"one");
    }

    #[test]
    fn a_text_that_is_not_what_it_should_be_counts_as_not_there() {
        let dir = tempfile::tempdir().unwrap();
        let mut bodies = Bodies::of(dir.path());
        assert_eq!(found(dir.path(), b"whole", 0), None, "there is no file");
        let at = kept(&mut bodies, b"whole").unwrap();
        assert_eq!(found(dir.path(), b"whole", at + 1), None);
        assert_eq!(found(dir.path(), b"whole", 1 << 40), None);
        assert_eq!(read(dir.path(), &digest(b"whole"), at, u64::MAX), None);
        std::fs::write(dir.path().join(FILE), b"whoLe\n").unwrap();
        assert_eq!(found(dir.path(), b"whole", at), None);
    }

    #[test]
    fn too_long_a_text_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut bodies = Bodies::of(dir.path());
        let long = vec![b'x'; usize::try_from(MOST_BYTES).unwrap() + 1];
        assert_eq!(kept(&mut bodies, &long), None);
        assert!(!dir.path().join(FILE).exists());
        assert!(kept(&mut bodies, b"short").is_some());
        bodies.length = MOST_IN_ALL;
        assert_eq!(kept(&mut bodies, b"one more"), None);
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_no_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(FILE)).unwrap();
        assert_eq!(kept(&mut Bodies::of(dir.path()), b"x"), None);
    }
}
