//! Writing project files back. Everything is looked at first, and each file's new content is written out
//! beside where it goes, so that a full disk is noticed before anything moved. Then each file is replaced
//! in one step, and a step that fails takes back the ones before it.
//!
//! Files that are made come before files that are removed: a crash in between rather leaves two than none.
//! Only what is in the way goes first, such as the files of a folder where a file is to be. A file that only
//! got another spelling is renamed ([`crate::spelling`]).
//!
//! # Limits
//!
//! - Each file is looked at right before it is replaced or put back, and not in one step with that, so what
//!   somebody saves in between is lost. [`crate::replace`] can do both at once, but not on every kind of disk,
//!   and an undo has to work on all of them.

use super::spelling::others;
use super::{read_blob, safe_project_target, sha256_hex, write_blob};
use crate::spelling::respell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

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
struct Step<'a> {
    change: &'a Change,
    file: PathBuf,
    /// What is there now, to put it back.
    now: Option<Vec<u8>>,
    /// What is to be there, in a file of its own that only has to be renamed. `None` for a file that goes.
    new: Option<NamedTempFile>,
    /// The other spelling that the file has now.
    spelled: Option<&'a str>,
}

/// Changes that can be made, or taken back once they are.
pub(super) struct Steps<'a> {
    root: &'a Path,
    /// What they do, for the errors: "undone".
    done: &'a str,
    steps: Vec<Step<'a>>,
}

/// Looks at every file and gets the changes ready. Nothing in the project is different after it.
///
/// A file that is neither as expected nor already at its target holds somebody's later work, and is
/// never written.
pub(super) fn ready<'a>(
    root: &'a Path,
    blobs: &Path,
    changes: &'a [Change],
    done: &'a str,
) -> Result<Steps<'a>, String> {
    let mut found = Vec::new();
    let mut later_work = Vec::new();
    let others = others(root, changes);
    let half_done = half_respelled(changes, &others);
    for change in changes {
        let path = change.path.as_str();
        let file = safe_project_target(root, path)?;
        let spelled = others.get(path).copied();
        // What is there under another spelling belongs to that one.
        let now = match spelled {
            Some(_) => Ok(None),
            None => read(&file),
        };
        let now = now.map_err(|error| format!("cannot read `{path}`: {error}"))?;
        let hash = now.as_deref().map(sha256_hex);
        if hash == change.target.blob {
            continue;
        }
        let is_half_done = hash.is_some() && hash.as_ref() == half_done.get(path).copied();
        if hash != change.expected.blob && !is_half_done {
            later_work.push(format!("`{path}`"));
        }
        found.push(Step {
            change,
            file,
            now,
            new: None,
            spelled,
        });
    }
    if !later_work.is_empty() {
        return Err(format!(
            "{} changed after the agent's turn, so nothing was {done}. Save that work elsewhere or \
             put the file back as the turn left it, then try again.",
            later_work.join(", ")
        ));
    }
    let steps = prepared(blobs, with_respelled(found, done)?, done)?;
    Ok(Steps { root, done, steps })
}

/// Writes what the steps need, so that making them only takes renames.
fn prepared<'a>(
    blobs: &Path,
    mut steps: Vec<Step<'a>>,
    done: &str,
) -> Result<Vec<Step<'a>>, String> {
    in_order(&mut steps);
    keep_present(blobs, &steps, done)?;
    remove_unfinished(&steps);
    for step in &mut steps {
        let path = &step.change.path;
        step.new = written(blobs, step)
            .map_err(|error| format!("cannot restore `{path}`: {error}. Nothing was {done}."))?;
    }
    Ok(steps)
}

/// The files that lack only their old name, each with the content they are to have. A crash between the
/// two leaves such a one.
fn half_respelled<'a>(
    changes: &'a [Change],
    others: &BTreeMap<&str, &'a str>,
) -> BTreeMap<&'a str, &'a String> {
    let old = changes.iter().filter_map(|change| {
        let name = others.get(change.path.as_str())?;
        Some((*name, change.target.blob.as_ref()?))
    });
    old.collect()
}

/// Makes one step of two that are about the same file: one gives it back its old name, and the other
/// would remove the new one, and the file with it.
fn with_respelled<'a>(ready: Vec<Step<'a>>, done: &str) -> Result<Vec<Step<'a>>, String> {
    let (mut old, mut rest): (Vec<_>, Vec<_>) =
        ready.into_iter().partition(|step| step.spelled.is_some());
    for step in &mut old {
        let is_new_name = |new: &Step<'_>| {
            Some(new.change.path.as_str()) == step.spelled && new.change.target.blob.is_none()
        };
        let Some(new) = rest.iter().position(is_new_name) else {
            return Err(format!(
                "`{}` and `{}` are one file on this disk, so nothing was {done}.",
                step.change.path,
                step.spelled.unwrap_or_default()
            ));
        };
        step.now = rest.remove(new).now;
    }
    old.extend(rest);
    Ok(old)
}

/// What is in the way first, then what is made, then the rest of what goes.
fn in_order(steps: &mut [Step<'_>]) {
    let made: BTreeSet<PathBuf> = steps
        .iter()
        .filter(|step| step.change.target.blob.is_some())
        .map(|step| step.file.clone())
        .collect();
    let above: BTreeSet<&Path> = made.iter().flat_map(|file| file.ancestors()).collect();
    steps.sort_by_key(|step| {
        let mut up = step.file.ancestors();
        let is_in_the_way = above.contains(step.file.as_path()) || up.any(|up| made.contains(up));
        match (&step.change.target.blob, is_in_the_way) {
            (None, true) => 0,
            (Some(_), _) => 1,
            (None, false) => 2,
        }
    });
}

/// Keep a copy of what is about to be replaced. A turn that was cut off has none yet of how it left its
/// files, and what is gone could not be put forward again.
fn keep_present(blobs: &Path, steps: &[Step<'_>], done: &str) -> Result<(), String> {
    for now in steps.iter().filter_map(|step| step.now.as_deref()) {
        write_blob(blobs, &sha256_hex(now), now)
            .map_err(|error| format!("{error}. Nothing was {done}."))?;
    }
    Ok(())
}

/// Remove what an earlier attempt left that was killed while it wrote.
fn remove_unfinished(steps: &[Step<'_>]) {
    let folders: BTreeSet<&Path> = steps.iter().filter_map(|step| near(&step.file)).collect();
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

/// What the step's file is to hold, written out.
fn written(blobs: &Path, step: &Step<'_>) -> Result<Option<NamedTempFile>, String> {
    let State { blob, mode } = &step.change.target;
    let Some(hash) = blob else {
        return Ok(None);
    };
    let bytes = read_blob(blobs, hash)?;
    let new = new_file(&step.file, &bytes, *mode).map_err(|error| error.to_string())?;
    Ok(Some(new))
}

impl Steps<'_> {
    /// Make every change, or none.
    pub(super) fn make(&mut self) -> Result<(), String> {
        for at in 0..self.steps.len() {
            let Err(error) = make(self.root, &mut self.steps[at]) else {
                continue;
            };
            let (path, done) = (&self.steps[at].change.path, self.done);
            let left = self.put_back_first(at);
            return Err(if left.is_empty() {
                format!("cannot restore `{path}`: {error}. Nothing was {done}.")
            } else {
                format!(
                    "cannot restore `{path}`: {error}. These files could not be put back either: \
                     {}. Try again to go on from here.",
                    left.join(", ")
                )
            });
        }
        Ok(())
    }

    /// Takes every change back. Returns the files for which that failed.
    pub(super) fn put_back(&self) -> Vec<String> {
        self.put_back_first(self.steps.len())
    }

    fn put_back_first(&self, count: usize) -> Vec<String> {
        let made = self.steps[..count].iter().rev();
        made.filter(|step| put_back(self.root, step).is_err())
            .map(|step| format!("`{}`", step.change.path))
            .collect()
    }
}

/// What a file holds. A folder in its place, or a file in the place of its folder, is no file.
fn read(file: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(_) if file.is_dir() => Ok(None),
        Err(error) => Err(error),
    }
}

/// The content comes before the name, so that a crash between the two leaves a file that holds what it
/// should ([`half_respelled`]).
fn make(root: &Path, step: &mut Step<'_>) -> io::Result<()> {
    // Somebody may have saved the file while the others were being looked at.
    if read(&step.file)? != step.now {
        return Err(io::Error::other("it is being changed right now"));
    }
    match step.new.take() {
        Some(new) => place(new, &step.file)?,
        None => remove(&step.file)?,
    }
    let Some(spelled) = step.spelled else {
        return Ok(());
    };
    respell(root, Path::new(spelled), Path::new(&step.change.path)).inspect_err(|_| {
        // The error says that nothing was done, and the next attempt starts from what is there.
        let _ = put(&step.file, step.now.as_deref(), step.change.expected.mode);
    })
}

/// Takes back what [`make`] did, unless somebody changed the file since.
fn put_back(root: &Path, step: &Step<'_>) -> io::Result<()> {
    if read(&step.file)?.as_deref().map(sha256_hex) != step.change.target.blob {
        return Err(io::Error::other("it was changed since"));
    }
    put(&step.file, step.now.as_deref(), step.change.expected.mode)?;
    match step.spelled {
        Some(spelled) => respell(root, Path::new(&step.change.path), Path::new(spelled)),
        None => Ok(()),
    }
}

/// Make `file` hold `bytes`, or be gone.
fn put(file: &Path, bytes: Option<&[u8]>, mode: Option<u32>) -> io::Result<()> {
    match bytes {
        Some(bytes) => place(new_file(file, bytes, mode)?, file),
        None => remove(file),
    }
}

fn remove(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The folder nearest to `file` that is there.
fn near(file: &Path) -> Option<&Path> {
    file.ancestors().skip(1).find(|up| up.is_dir())
}

/// A file that holds `bytes` and can take the place of `file`, which keeps its permissions.
fn new_file(file: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(UNFINISHED);
    #[cfg(unix)]
    {
        // What any new file gets. The umask takes its part away.
        let usual = std::os::unix::fs::PermissionsExt::from_mode(0o666);
        builder.permissions(usual);
    }
    let mut new = builder.tempfile_in(near(file).ok_or(ErrorKind::NotFound)?)?;
    new.write_all(bytes)?;
    if let Some(there) = fs::metadata(file).ok().filter(fs::Metadata::is_file) {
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
    Ok(new)
}

/// Gives `new` the place of `file`, also when folders are missing or an empty one is there.
fn place(new: NamedTempFile, file: &Path) -> io::Result<()> {
    if fs::symlink_metadata(file).is_ok_and(|there| there.is_dir()) {
        remove_empty(file)?;
    }
    fs::create_dir_all(file.parent().ok_or(ErrorKind::InvalidInput)?)?;
    new.persist(file).map_err(|error| error.error)?;
    Ok(())
}

/// Removes a folder in which there are no files. Fails at the first one.
fn remove_empty(folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            return Err(ErrorKind::DirectoryNotEmpty.into());
        }
        remove_empty(&entry.path())?;
    }
    fs::remove_dir(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(root: &Path, steps: Vec<Step<'_>>, done: &str) -> Result<(), String> {
        Steps { root, done, steps }.make()
    }

    /// The rename is taken back as well, with the text.
    #[test]
    fn a_write_that_fails_gives_a_respelled_file_its_name_and_text_back() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("README.md"), "new").unwrap();
        let change = |path: &str| Change {
            path: path.into(),
            target: State::default(),
            expected: State::default(),
        };
        let mut changes = ["Readme.md", "other"].map(change);
        changes[0].target.blob = Some(sha256_hex(b"old"));
        let step = |at: usize, now: &str, spelled| {
            let file = folder.path().join(&changes[at].path);
            Step {
                change: &changes[at],
                now: Some(now.into()),
                new: Some(new_file(&file, b"old", None).unwrap()),
                file,
                spelled,
            }
        };
        // `other` is not there, so its step fails.
        let steps = vec![step(0, "new", Some("README.md")), step(1, "was here", None)];
        let error = made(folder.path(), steps, "undone").unwrap_err();
        assert!(error.contains("Nothing was undone"), "{error}");
        let left = fs::read_dir(folder.path()).unwrap();
        let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, ["README.md"]);
        let text = fs::read_to_string(folder.path().join("README.md")).unwrap();
        assert_eq!(text, "new");
    }

    #[cfg(unix)]
    #[test]
    fn what_cannot_be_put_back_is_named() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = tempfile::tempdir().unwrap();
        let blobs = folder.path().join("blobs");
        let change = |path: &str| {
            fs::create_dir(folder.path().join(path)).unwrap();
            fs::write(folder.path().join(path).join("file"), "new").unwrap();
            let state = |text: &str| {
                let hash = sha256_hex(text.as_bytes());
                write_blob(&blobs, &hash, text.as_bytes()).unwrap();
                State::new(&Some(hash), None)
            };
            Change {
                path: format!("{path}/file"),
                target: state("old"),
                expected: state("new"),
            }
        };
        let changes = ["a", "b", "c"].map(change);
        let mut steps = ready(folder.path(), &blobs, &changes, "undone").unwrap();
        steps.make().unwrap();
        struct RestoreDir(PathBuf);
        impl Drop for RestoreDir {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            }
        }
        let _restore = RestoreDir(folder.path().join("b"));
        let closed = |mode| {
            let mode = fs::Permissions::from_mode(mode);
            fs::set_permissions(folder.path().join("b"), mode).unwrap();
            fs::write(folder.path().join("b/other"), "").is_err()
        };
        if closed(0o500) {
            assert_eq!(steps.put_back(), ["`b/file`"]);
            let texts = ["a", "b", "c"].map(|name| folder.path().join(name).join("file"));
            let texts = texts.map(|file| fs::read_to_string(file).unwrap());
            assert_eq!(texts, ["new", "old", "new"]);
        }
        closed(0o700);
    }

    /// The files are put back because the list could not be saved, or a later one not be written.
    #[test]
    fn putting_back_leaves_what_somebody_saved_since() {
        let folder = tempfile::tempdir().unwrap();
        let blobs = folder.path().join("blobs");
        let state = |text: Option<&str>| {
            let hash = text.map(|text| sha256_hex(text.as_bytes()));
            if let (Some(hash), Some(text)) = (&hash, text) {
                write_blob(&blobs, hash, text.as_bytes()).unwrap();
            }
            State::new(&hash, None)
        };
        let changes = [
            ("edited", Some("new"), Some("old")),
            ("gone", Some("new"), None),
            ("made", None, Some("old")),
            ("kept", Some("new"), Some("old")),
        ];
        let at = |name: &str| folder.path().join(name);
        let changes = changes.map(|(name, there, target)| {
            if let Some(text) = there {
                fs::write(at(name), text).unwrap();
            }
            Change {
                path: name.into(),
                target: state(target),
                expected: state(there),
            }
        });
        let mut steps = ready(folder.path(), &blobs, &changes, "undone").unwrap();
        steps.make().unwrap();
        for name in ["edited", "gone", "made"] {
            fs::write(at(name), "an hour of work").unwrap();
        }
        let mut left = steps.put_back();
        left.sort();
        assert_eq!(left, ["`edited`", "`gone`", "`made`"]);
        let texts = ["edited", "gone", "made", "kept"].map(|name| fs::read_to_string(at(name)));
        let work = "an hour of work";
        assert_eq!(texts.map(Result::unwrap), [work, work, work, "new"]);
    }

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
        let mut changes = ["a", "b", "c"].map(change);
        changes[0].target.blob = Some(sha256_hex(b"old a"));
        changes[1].target.blob = Some(sha256_hex(b"old b"));
        let step = |at_change: usize, now: Option<&str>, target: Option<&str>| {
            let file = at(&changes[at_change].path);
            Step {
                change: &changes[at_change],
                now: now.map(|text| text.as_bytes().to_vec()),
                new: target.map(|text| new_file(&file, text.as_bytes(), None).unwrap()),
                file,
                spelled: None,
            }
        };
        // `a` is changed and `b` is made; then `c` is no longer what it was when it was looked at.
        let steps = vec![
            step(0, Some("new a"), Some("old a")),
            step(1, None, Some("old b")),
            step(2, Some("new c"), None),
        ];
        let error = made(folder.path(), steps, "rewound").unwrap_err();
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
