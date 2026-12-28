//! A folder for what Recodeing writes itself and then runs, or has another program read, outside the sandbox.
//!
//! Commands may write among the temporary files, and one that an agent left running can wait there for a script, or for
//! the settings of a program, and change it before it is read. No command can write where these folders are.

use std::io;
use std::path::Path;
use std::time::Duration;

/// What a run that was killed left is removed at this age.
const LONGEST_KEPT: Duration = Duration::from_secs(24 * 60 * 60);

/// A new folder in `place`, which is in Recodeing's folder for its data, such as [`recode_core::paths::Dirs::work_dir`].
/// It is removed with its handle. Others whose name begins with `prefix` are removed when they are old.
pub fn work_folder(place: &Path, prefix: &str) -> io::Result<tempfile::TempDir> {
    std::fs::create_dir_all(place)?;
    remove_old(place, prefix)?;
    let mut folder = tempfile::Builder::new();
    folder.prefix(prefix);
    #[cfg(unix)]
    folder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    folder.tempdir_in(place)
}

fn remove_old(place: &Path, prefix: &str) -> io::Result<()> {
    for entry in std::fs::read_dir(place)? {
        let entry = entry?;
        let age = entry
            .metadata()
            .and_then(|about| about.modified())
            .map(|at| at.elapsed().unwrap_or_default());
        let is_ours = entry.file_name().to_string_lossy().starts_with(prefix);
        if is_ours && age.is_ok_and(|age| age > LONGEST_KEPT) {
            // Another run can be removing it as well.
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::time::SystemTime;

    #[test]
    fn a_work_folder_is_new_and_ends_with_its_handle() {
        let data = tempfile::tempdir().unwrap();
        let place = data.path().join("made/work");

        let (one, other) = (
            work_folder(&place, "recode-test-").unwrap(),
            work_folder(&place, "recode-test-").unwrap(),
        );

        assert_ne!(one.path(), other.path());
        assert_eq!(one.path().parent(), Some(place.as_path()));
        drop(one);
        let left: Vec<_> = fs::read_dir(&place).unwrap().collect();
        assert_eq!(left.len(), 1);
    }

    #[test]
    #[cfg(unix)]
    fn what_a_run_left_there_long_ago_is_removed() {
        let data = tempfile::tempdir().unwrap();
        let old = SystemTime::now() - LONGEST_KEPT - Duration::from_secs(60);
        let folder = |name: &str, is_old: bool| {
            let folder = data.path().join(name);
            fs::create_dir(&folder).unwrap();
            if is_old {
                File::open(&folder).unwrap().set_modified(old).unwrap();
            }
            folder
        };
        let left = folder("recode-test-old", true);
        let kept = [
            folder("recode-test-new", false),
            folder("something-else", true),
        ];

        let _new = work_folder(data.path(), "recode-test-").unwrap();

        assert!(!left.exists());
        assert!(kept.iter().all(|folder| folder.exists()));
    }
}
