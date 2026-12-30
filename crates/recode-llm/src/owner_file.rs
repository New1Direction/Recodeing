//! Replacing a file of the person's with new text in one step: a new file beside it that only its
//! owner can read, then renamed over it. A reader never sees half a file, and a failed write leaves
//! the old one.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `bytes` as `path`, making its folder (for its owner only) when there is none.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "the path names no file");
    let folder = path.parent().ok_or_else(invalid)?;
    let name = path.file_name().ok_or_else(invalid)?.to_string_lossy();
    if !folder.is_dir() {
        std::fs::create_dir_all(folder)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    let count = NEXT.fetch_add(1, Ordering::Relaxed);
    // The time as well, so that a file left by a program that was stopped is not in the way.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    let id = std::process::id();
    let temporary = folder.join(format!(".{name}.{id}-{nanos}-{count}.tmp"));
    let written = write_new(&temporary, bytes).and_then(|()| std::fs::rename(&temporary, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// A file that was not there before, never one behind a link.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file: File = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_writers_at_once_leave_one_whole_file_for_its_owner() {
        let top = tempfile::tempdir().unwrap();
        let path = top.path().join("made/list.json");
        let texts: Vec<String> = (0..8).map(|n| n.to_string().repeat(4_000)).collect();
        std::thread::scope(|scope| {
            for text in &texts {
                scope.spawn(|| replace(&path, text.as_bytes()).unwrap());
            }
        });
        let kept = std::fs::read_to_string(&path).unwrap();
        assert!(texts.contains(&kept), "a mix of two writes");
        let names = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(names, 1, "a temporary file was left");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
        }
    }

    #[test]
    fn a_failed_write_keeps_the_old_file() {
        let top = tempfile::tempdir().unwrap();
        let folder = top.path().join("list.json");
        std::fs::create_dir_all(folder.join("inside")).unwrap();
        assert!(replace(&folder, b"new").is_err());
        assert!(folder.join("inside").is_dir());
        assert_eq!(std::fs::read_dir(top.path()).unwrap().count(), 1);
    }
}
