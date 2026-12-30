//! Texts that a recording needs and that are saved nowhere else, such as the instructions and the tool list of a
//! request, and what a helper was told and found. Each is a file with the SHA-256 of its content as its name, so the
//! same text is there once.
//!
//! What comes in here was checked for credentials by whoever sends it: it is what a request to the model carries.
//!
//! # Limits
//!
//! - A text of more than [`MOST_BYTES`] is not kept.
//! - Nothing is forced to the disk. What a power cut damaged has another digest than its name says, and counts as not
//!   there.

use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The longest text that is kept.
pub const MOST_BYTES: usize = 8 * 1024 * 1024;
const FOLDER: &str = "bodies";

/// The digest of `bytes`, as the name of its file.
pub fn digest(bytes: &[u8]) -> String {
    hex::encode(recode_ffi::sha256(bytes))
}

/// The texts of one conversation.
#[derive(Clone, Debug)]
pub struct Bodies {
    folder: PathBuf,
}

impl Bodies {
    /// Those in the folder of the conversation. Nothing is made before the first text is kept.
    pub fn of(conversation: &Path) -> Self {
        Self {
            folder: conversation.join(FOLDER),
        }
    }

    /// Keep `bytes`, whose digest is `digest`. Whether they are there afterwards.
    pub fn keep(&self, digest: &str, bytes: &[u8]) -> bool {
        bytes.len() <= MOST_BYTES
            && (self.path(digest).is_some_and(|path| path.exists())
                || self.write(digest, bytes).is_ok())
    }

    fn write(&self, digest: &str, bytes: &[u8]) -> io::Result<()> {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let path = self.path(digest).ok_or(io::ErrorKind::InvalidInput)?;
        crate::trace::private_folder(&self.folder)?;
        let number = MADE.fetch_add(1, Ordering::Relaxed);
        let unfinished = path.with_extension(format!("{}-{number}", std::process::id()));
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = options
            .open(&unfinished)
            .and_then(|mut file| file.write_all(bytes))
            .and_then(|()| fs::rename(&unfinished, &path));
        written.inspect_err(|_| {
            let _ = fs::remove_file(&unfinished);
        })
    }

    /// The text with this digest, when it is there and whole.
    pub fn read(&self, digest: &str) -> Option<Vec<u8>> {
        let file = File::open(self.path(digest)?).ok()?;
        let mut bytes = Vec::new();
        file.take(MOST_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (self::digest(&bytes) == digest).then_some(bytes)
    }

    /// Where the text with this digest is. `None` for what is no digest, which could lead anywhere.
    fn path(&self, digest: &str) -> Option<PathBuf> {
        let is_digest = digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit());
        is_digest.then(|| self.folder.join(digest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_kept_once_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let bodies = Bodies::of(dir.path());
        let name = digest(b"what the helper was told");
        assert_eq!(bodies.read(&name), None);
        assert!(!dir.path().join(FOLDER).exists(), "asking makes nothing");
        assert!(bodies.keep(&name, b"what the helper was told"));
        assert!(bodies.keep(&name, b"what the helper was told"));
        assert_eq!(bodies.read(&name).unwrap(), b"what the helper was told");
        assert_eq!(fs::read_dir(dir.path().join(FOLDER)).unwrap().count(), 1);
    }

    #[test]
    fn a_damaged_text_counts_as_not_there() {
        let dir = tempfile::tempdir().unwrap();
        let bodies = Bodies::of(dir.path());
        let name = digest(b"whole");
        bodies.keep(&name, b"whole");
        fs::write(dir.path().join(FOLDER).join(&name), b"who").unwrap();
        assert_eq!(bodies.read(&name), None);
    }

    #[test]
    fn a_name_that_is_no_digest_leads_nowhere() {
        let dir = tempfile::tempdir().unwrap();
        let bodies = Bodies::of(&dir.path().join("one"));
        fs::write(dir.path().join("secret"), "s").unwrap();
        for name in ["../../secret", "", "/etc/hosts", &"g".repeat(64)] {
            assert_eq!(bodies.read(name), None, "{name}");
            assert!(!bodies.keep(name, b"x"), "{name}");
        }
    }

    #[test]
    fn too_long_a_text_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let bodies = Bodies::of(dir.path());
        let long = vec![b'x'; MOST_BYTES + 1];
        assert!(!bodies.keep(&digest(&long), &long));
        assert!(!dir.path().join(FOLDER).exists());
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_no_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FOLDER), "a file in its place").unwrap();
        let bodies = Bodies::of(dir.path());
        assert!(!bodies.keep(&digest(b"x"), b"x"));
    }
}
