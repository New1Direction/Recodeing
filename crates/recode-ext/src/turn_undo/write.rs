//! Writing project files back: everything is looked at before anything is written, each file is
//! replaced in one step, and a write that fails takes back the ones before it.

use super::{read_blob, safe_project_target, sha256_hex};
use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// How the name of a file begins that is still being written.
const UNFINISHED: &str = ".recode-restore-";

/// A file's content at one moment, by its digest. `None` when there was no file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct State {
    pub blob: Option<String>,
    pub mode: Option<u32>,
}

impl State {
    pub fn new(blob: &Option<String>, mode: Option<u32>) -> Self {
        let blob = blob.clone();
        Self { blob, mode }
    }
}

/// One file to bring from `expected` to `target`.
#[derive(Clone, Debug)]
pub(super) struct Change {
    pub path: String,
    pub target: State,
    pub expected: State,
}

/// A change that was looked at and can be made.
struct Ready<'a> {
    change: &'a Change,
    file: PathBuf,
    /// What is there now, to put it back.
    now: Option<Vec<u8>>,
    target: Option<Vec<u8>>,
}

/// Make every change, or none. `done` says what the changes do, for the error: "undone".
///
/// A file that is neither as expected nor already at its target holds somebody's later work, and is
/// never written.
pub(super) fn apply(
    root: &Path,
    blobs: &Path,
    changes: &[Change],
    done: &str,
) -> Result<(), String> {
    let mut ready = Vec::new();
    let mut later_work = Vec::new();
    for change in changes {
        let file = safe_project_target(root, &change.path)?;
        let target = change.target.blob.as_deref();
        let target = target.map(|hash| read_blob(blobs, hash)).transpose()?;
        let now = read(&file).map_err(|error| format!("cannot read `{}`: {error}", change.path))?;
        let found = now.as_deref().map(sha256_hex);
        if found == change.target.blob {
            continue;
        }
        if found != change.expected.blob {
            later_work.push(format!("`{}`", change.path));
        }
        ready.push(Ready {
            change,
            file,
            now,
            target,
        });
    }
    if !later_work.is_empty() {
        return Err(format!(
            "{} changed after the agent's turn, so nothing was {done}. Save that work elsewhere or \
             put the file back as the turn left it, then try again.",
            later_work.join(", ")
        ));
    }
    remove_unfinished(&ready);
    make_all(&ready, done)
}

/// Remove what an earlier attempt left that was killed while it wrote.
fn remove_unfinished(ready: &[Ready<'_>]) {
    let folders: BTreeSet<&Path> = ready.iter().filter_map(|step| step.file.parent()).collect();
    for entry in folders
        .into_iter()
        .flat_map(fs::read_dir)
        .flatten()
        .flatten()
    {
        if entry.file_name().to_string_lossy().starts_with(UNFINISHED) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn make_all(ready: &[Ready<'_>], done: &str) -> Result<(), String> {
    for (at, step) in ready.iter().enumerate() {
        let Err(error) = make(step) else { continue };
        let left: Vec<String> = ready[..at]
            .iter()
            .rev()
            .filter(|step| put(&step.file, step.now.as_deref(), step.change.expected.mode).is_err())
            .map(|step| format!("`{}`", step.change.path))
            .collect();
        let path = &step.change.path;
        return Err(if left.is_empty() {
            format!("cannot restore `{path}`: {error}. Nothing was {done}.")
        } else {
            format!(
                "cannot restore `{path}`: {error}. These files could not be put back either: {}. \
                 Try again to go on from here.",
                left.join(", ")
            )
        });
    }
    Ok(())
}

fn read(file: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match fs::read(file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn make(step: &Ready<'_>) -> std::io::Result<()> {
    // Somebody may have saved the file while the others were being looked at.
    if read(&step.file)? != step.now {
        return Err(std::io::Error::other("it is being changed right now"));
    }
    put(&step.file, step.target.as_deref(), step.change.target.mode)
}

/// Make `file` hold `bytes`, or be gone. A file that is there keeps its permissions.
fn put(file: &Path, bytes: Option<&[u8]>, mode: Option<u32>) -> std::io::Result<()> {
    let Some(bytes) = bytes else {
        return match fs::remove_file(file) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    };
    let folder = file.parent().ok_or(ErrorKind::InvalidInput)?;
    fs::create_dir_all(folder)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(UNFINISHED);
    #[cfg(unix)]
    {
        // What any new file gets. The umask takes its part away.
        let usual = std::os::unix::fs::PermissionsExt::from_mode(0o666);
        builder.permissions(usual);
    }
    let mut new = builder.tempfile_in(folder)?;
    new.write_all(bytes)?;
    if let Ok(there) = fs::metadata(file) {
        fs::set_permissions(new.path(), there.permissions())?;
    } else if let Some(mode) = mode {
        #[cfg(unix)]
        fs::set_permissions(
            new.path(),
            std::os::unix::fs::PermissionsExt::from_mode(mode),
        )?;
        #[cfg(not(unix))]
        let _ = mode;
    }
    new.persist(file).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_that_fails_takes_back_the_ones_before_it() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        for (name, text) in [("a", "new a"), ("c", "saved by somebody just now")] {
            fs::write(at(name), text).unwrap();
        }
        let change = |path: &str| Change {
            path: path.into(),
            target: State::default(),
            expected: State::default(),
        };
        let changes = ["a", "b", "c"].map(change);
        let step = |at_change: usize, now: Option<&str>, target: Option<&str>| Ready {
            change: &changes[at_change],
            file: at(&changes[at_change].path),
            now: now.map(|text| text.as_bytes().to_vec()),
            target: target.map(|text| text.as_bytes().to_vec()),
        };
        // `a` is changed and `b` is made; then `c` is no longer what it was when it was looked at.
        let steps = [
            step(0, Some("new a"), Some("old a")),
            step(1, None, Some("old b")),
            step(2, Some("new c"), None),
        ];
        let error = make_all(&steps, "rewound").unwrap_err();
        assert!(
            error.contains("`c`") && error.contains("Nothing was rewound"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(at("a")).unwrap(), "new a");
        assert!(!at("b").exists());
        assert_eq!(
            fs::read_to_string(at("c")).unwrap(),
            "saved by somebody just now"
        );
        // Nothing half-written is left either.
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }
}
