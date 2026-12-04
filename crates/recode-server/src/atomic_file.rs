//! Replacing a file in one step, for saves the person asks for from the page (Pick and Set, Climb
//! targets): a new temporary file beside it, flushed to disk, then renamed over it. A reader never
//! sees half a file, and a failed save leaves the old file as it was.

use std::fs;
use std::io;
use std::path::Path;

/// Replaces `target` with `bytes`, keeping its permissions. Refuses a read-only file. On failure the
/// temporary copy is removed, so no half-written file is left beside it.
pub(crate) fn replace(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let permissions = fs::metadata(target)?.permissions();
    if permissions.readonly() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the file is read-only",
        ));
    }
    write_beside(target, bytes, permissions)
}

/// Creates `target` with `bytes` in one step, refusing to replace a file that appeared meanwhile.
pub(crate) fn create(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = temporary_path(target)?;
    let result =
        write_new(&temporary, bytes, None).and_then(|()| fs::hard_link(&temporary, target));
    // The temporary name is only a staging copy: the link made the file, or the save failed.
    let _ = fs::remove_file(&temporary);
    result
}

fn write_beside(target: &Path, bytes: &[u8], permissions: fs::Permissions) -> io::Result<()> {
    let temporary = temporary_path(target)?;
    let result = write_new(&temporary, bytes, Some(permissions))
        .and_then(|()| fs::rename(&temporary, target));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// A name beside `target` no other save uses: this process, the time, and a counter.
fn temporary_path(target: &Path) -> io::Result<std::path::PathBuf> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path has no file name"))?;
    let count = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    Ok(target.with_file_name(format!(
        ".{}.save-{}-{nanos}-{count}.tmp",
        name.to_string_lossy(),
        std::process::id()
    )))
}

/// Writes a new file (never an existing one, nor through a link), flushed to disk. Without
/// `permissions` it keeps the defaults new files get.
fn write_new(path: &Path, bytes: &[u8], permissions: Option<fs::Permissions>) -> io::Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)?;
    }
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn replace_swaps_the_whole_file_and_leaves_nothing_beside_it() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.yaml");
        fs::write(&file, "old\n").unwrap();
        replace(&file, b"new\n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new\n");
        assert_eq!(names(temp.path()), ["a.yaml"]);
    }

    #[cfg(unix)]
    #[test]
    fn replace_refuses_a_read_only_file_and_a_missing_one() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.yaml");
        fs::write(&file, "old\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        assert_eq!(
            replace(&file, b"new\n").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "old\n");
        assert!(replace(&temp.path().join("missing.yaml"), b"x").is_err());
        assert_eq!(names(temp.path()), ["a.yaml"]);
    }

    #[test]
    fn create_makes_a_new_file_but_never_replaces_one() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("b.yaml");
        create(&file, b"first\n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "first\n");
        assert_eq!(
            create(&file, b"second\n").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "first\n");
        assert_eq!(names(temp.path()), ["b.yaml"]);
    }
}
