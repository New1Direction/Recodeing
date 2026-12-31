//! Looking at the project's folder without following a link out of it, and what its files have besides
//! their content.

use super::SnapshotError;
use recode_core::paths::sensitive_project_path;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::Metadata;
use std::io::{Error, ErrorKind, Read, Result};
use std::path::{Path, PathBuf};

const ONLY_THE_PERSON: u32 = 0o600;
pub(in crate::changes_api) const MAX_NEW_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_NEW_BYTES: u64 = 64 * 1024 * 1024;

/// A plain file or a link, as it was looked at.
#[derive(Debug)]
pub(in crate::changes_api) struct There {
    pub size: u64,
    /// The permission bits of a plain file.
    pub bits: Option<u32>,
    pub stamp: Stamp,
}

/// What tells whether a file is still the one that was looked at, unchanged. The system sets the time of
/// the last change by itself, so an edit that gives the file its old time back is seen as well.
#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::changes_api) struct Stamp {
    /// The disk, and the file's number there.
    file: (u64, u64),
    kind_and_bits: u32,
    size: u64,
    /// In seconds and nanoseconds.
    written: (i64, i64),
    changed: (i64, i64),
}

#[cfg(unix)]
impl Stamp {
    fn of(meta: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            file: (meta.dev(), meta.ino()),
            kind_and_bits: meta.mode(),
            size: meta.size(),
            written: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }

    /// When the content was written, in nanoseconds since 1970.
    pub fn written(&self) -> Option<i64> {
        let (seconds, rest) = self.written;
        seconds.checked_mul(1_000_000_000)?.checked_add(rest)
    }

    /// Whether the file can have changed in this second, counted from 1970, or later. The clock of files
    /// is a little behind the one that programs read.
    pub fn can_be_since(&self, second: u64) -> bool {
        const BEHIND: i64 = 1;
        i64::try_from(second).map_or(true, |second| self.changed.0 + BEHIND >= second)
    }
}

#[cfg(not(unix))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::changes_api) struct Stamp {
    size: u64,
    written: Option<std::time::SystemTime>,
}

#[cfg(not(unix))]
impl Stamp {
    fn of(meta: &Metadata) -> Self {
        Self {
            size: meta.len(),
            written: meta.modified().ok(),
        }
    }

    /// Not known here to the nanosecond.
    pub fn written(&self) -> Option<i64> {
        None
    }

    /// Without that time, any file can have.
    pub fn can_be_since(&self, _: u64) -> bool {
        true
    }
}

/// The plain file or link at this place, or `None` when there is something else or nothing.
pub(super) fn there(file: &Path) -> Result<Option<There>> {
    let found = look(file)?.filter(|meta| meta.is_file() || meta.is_symlink());
    Ok(found.map(|meta| There {
        size: meta.len(),
        bits: meta.is_file().then(|| permission_bits(file, &meta)),
        stamp: Stamp::of(&meta),
    }))
}

fn look(place: &Path) -> Result<Option<Metadata>> {
    match place.symlink_metadata() {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// What a place in the project has for a snapshot.
pub(in crate::changes_api) enum Found {
    File(There),
    /// Not a file or link, or nothing.
    Nothing,
    /// It cannot be looked at, so whether a file is there is not known.
    Unreadable,
}

/// Whether Git could read this file. One that is gone is not one that cannot be read.
pub(super) fn can_be_read(file: &Path) -> bool {
    let read = std::fs::File::open(file).and_then(|mut file| file.read(&mut [0]));
    read.map_or_else(|error| error.kind() == ErrorKind::NotFound, |_| true)
}

type Done<T> = std::result::Result<T, SnapshotError>;

pub(in crate::changes_api) struct Disk<'a> {
    project: &'a Path,
    /// Folders seen so far, each with its permission bits if it is a real one.
    folders: BTreeMap<PathBuf, Option<u32>>,
}

impl<'a> Disk<'a> {
    pub fn new(project: &'a Path) -> Self {
        Self {
            project,
            folders: BTreeMap::new(),
        }
    }

    /// The plain file or link at `path`. A file that a link among its folders leads to is not there.
    pub fn file(&mut self, path: &Path) -> Found {
        let found = self.in_real_folders(path).and_then(|real| match real {
            true => there(&self.project.join(path)),
            false => Ok(None),
        });
        match found {
            Ok(Some(file)) => Found::File(file),
            Ok(None) => Found::Nothing,
            Err(_) => Found::Unreadable,
        }
    }

    /// Of these new files, the ones a snapshot holds, and how many it leaves out. Those that cannot be read
    /// are added to `unreadable`.
    pub fn within_limits(
        &mut self,
        new: Vec<PathBuf>,
        unreadable: &mut BTreeSet<PathBuf>,
    ) -> (Vec<(PathBuf, There)>, usize) {
        let mut total = 0_u64;
        let mut held = Vec::new();
        let mut left_out = 0;
        for path in new {
            let file = match self.file(&path) {
                Found::File(file) => file,
                Found::Unreadable => {
                    unreadable.insert(path);
                    continue;
                }
                // A folder is listed only when it is a repository of its own.
                Found::Nothing => {
                    left_out += 1;
                    continue;
                }
            };
            let next = total.saturating_add(file.size);
            let small = file.size <= MAX_NEW_FILE_BYTES && next <= MAX_NEW_BYTES;
            if small && !sensitive_project_path(&path) {
                total = next;
                held.push((path, file));
            } else {
                left_out += 1;
            }
        }
        (held, left_out)
    }

    /// The real folders that were seen, with their permission bits.
    pub fn into_folders(self) -> impl Iterator<Item = (PathBuf, u32)> {
        let folders = self.folders.into_iter();
        folders.filter_map(|(folder, bits)| Some((folder, bits?)))
    }

    /// What Git would delete to make room for the file `path`: something by that name that is neither a
    /// file nor a link, or a file or link where one of its folders belongs.
    pub fn in_the_way(&mut self, path: &Path) -> Done<Option<PathBuf>> {
        let mut folder = path.parent();
        while let Some(parent) = folder.filter(|folder| !folder.as_os_str().is_empty()) {
            if self.look(parent)?.is_some_and(|meta| !meta.is_dir()) {
                return Ok(Some(parent.to_path_buf()));
            }
            folder = parent.parent();
        }
        let other = |meta: &Metadata| !meta.is_file() && !meta.is_symlink();
        Ok(self.look(path)?.filter(other).map(|_| path.to_path_buf()))
    }

    fn in_real_folders(&mut self, path: &Path) -> Result<bool> {
        let Some(folder) = path
            .parent()
            .filter(|folder| !folder.as_os_str().is_empty())
        else {
            return Ok(true);
        };
        if let Some(real) = self.folders.get(folder) {
            return Ok(real.is_some());
        }
        let place = self.project.join(folder);
        let real = match self.in_real_folders(folder)? {
            true => look(&place)?.filter(Metadata::is_dir),
            false => None,
        };
        let bits = real.map(|meta| permission_bits(&place, &meta));
        self.folders.insert(folder.to_path_buf(), bits);
        Ok(bits.is_some())
    }

    fn look(&self, path: &Path) -> Done<Option<Metadata>> {
        look(&self.project.join(path)).map_err(|error| about(path, &error))
    }
}

/// The permission bits of the folder `place` itself. `None` when there is none.
pub(in crate::changes_api) fn folder_bits(place: &Path) -> Option<u32> {
    let meta = place.symlink_metadata().ok().filter(Metadata::is_dir)?;
    Some(permission_bits(place, &meta))
}

/// Whether two names stand for one file, and not for two that are linked to the same content.
#[cfg(unix)]
pub(in crate::changes_api) fn is_same_file(one: &Path, other: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(one), Ok(other)) = (one.symlink_metadata(), other.symlink_metadata()) else {
        return false;
    };
    one.nlink() == 1 && (one.dev(), one.ino()) == (other.dev(), other.ino())
}

/// Not known here, so they count as two.
#[cfg(not(unix))]
pub(in crate::changes_api) fn is_same_file(_: &Path, _: &Path) -> bool {
    false
}

/// The permission bits for a file that Git holds as `git_mode`: `known`, except that Git's side decides
/// whether it can be run. Without any, only the person may open it.
pub(super) fn bits_for(git_mode: &str, known: Option<u32>) -> Option<u32> {
    let bits = known.unwrap_or(ONLY_THE_PERSON);
    match git_mode {
        "100755" if !can_be_run(bits) => Some(bits | 0o100 | ((bits & 0o444) >> 2)),
        "100644" if can_be_run(bits) => Some(bits & !0o111),
        "100755" | "100644" => Some(bits),
        // A link has no permission bits of its own.
        _ => None,
    }
}

/// As Git sees it: by the owner.
pub(super) fn can_be_run(bits: u32) -> bool {
    bits & 0o100 != 0
}

/// Some file systems refuse to change what they do not keep, so what is right is left alone.
pub(super) fn set_bits(file: &Path, bits: u32) -> Result<()> {
    match permission_bits(file, &file.symlink_metadata()?) == bits {
        true => Ok(()),
        false => change_bits(file, bits),
    }
}

/// Say whether the file can be run, and leave the rest of its bits.
pub(in crate::changes_api) fn set_run(file: &Path, can: bool) -> Result<()> {
    let bits = permission_bits(file, &file.symlink_metadata()?);
    let git_mode = if can { "100755" } else { "100644" };
    bits_for(git_mode, Some(bits)).map_or(Ok(()), |bits| set_bits(file, bits))
}

/// Make a folder that only the person can open. Its permission bits come afterwards, so that they are the
/// same whatever the umask is.
pub(super) fn make_folder(folder: &Path) -> Result<()> {
    let mut new = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut new, 0o700);
    new.create(folder)
}

/// Remove the folders that `path` was in and that have nothing left in them.
pub(super) fn remove_empty_folders(project: &Path, path: &Path) {
    let folders = path.ancestors().skip(1);
    for folder in folders.filter(|folder| !folder.as_os_str().is_empty()) {
        // Fails for a folder that still has something in it.
        if std::fs::remove_dir(project.join(folder)).is_err() {
            break;
        }
    }
}

pub(super) fn about(path: &Path, error: &Error) -> SnapshotError {
    SnapshotError::Files(format!("`{}`: {error}", path.display()))
}

/// With these a program runs as the owner or the group of its file, whoever starts it.
#[cfg(unix)]
const AS_THE_OWNER: u32 = 0o4000;
#[cfg(unix)]
const AS_THE_GROUP: u32 = 0o2000;

/// All permission bits of a file or folder, with this exception: a file that is written again belongs to
/// whoever writes it. So the right to run as its owner or group counts only when they would be the same.
/// `cp -p` does it like this too. On a folder these bits give nobody a right.
#[cfg(unix)]
fn permission_bits(place: &Path, meta: &Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt;
    let bits = meta.mode() & 0o7777;
    if meta.is_dir() || bits & (AS_THE_OWNER | AS_THE_GROUP) == 0 {
        return bits;
    }
    let is_own = meta.uid() == rustix::process::geteuid().as_raw();
    let folder = place.parent().and_then(|folder| folder.metadata().ok());
    let is_usual_group = folder.is_some_and(|folder| group_of_new(&folder) == meta.gid());
    that_a_copy_may_have(bits, is_own, is_usual_group)
}

#[cfg(unix)]
fn that_a_copy_may_have(bits: u32, is_own: bool, is_usual_group: bool) -> u32 {
    match (is_own, is_usual_group) {
        (true, true) => bits,
        (true, false) => bits & !AS_THE_GROUP,
        (false, _) => bits & !(AS_THE_OWNER | AS_THE_GROUP),
    }
}

/// The group of a new file in `folder`. Linux takes the folder's only when the folder asks for that.
#[cfg(unix)]
fn group_of_new(folder: &Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt;
    match cfg!(target_os = "linux") && folder.mode() & AS_THE_GROUP == 0 {
        true => rustix::process::getegid().as_raw(),
        false => folder.gid(),
    }
}

#[cfg(unix)]
fn change_bits(file: &Path, mode: u32) -> Result<()> {
    std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(mode))
}

#[cfg(unix)]
pub(in crate::changes_api) fn make_link(to: &Path, link: &Path) -> Result<()> {
    std::os::unix::fs::symlink(to, link)
}

#[cfg(not(unix))]
pub(in crate::changes_api) fn make_link(to: &Path, link: &Path) -> Result<()> {
    std::os::windows::fs::symlink_file(to, link)
}

/// Without permission bits every file counts as readable by everyone.
#[cfg(not(unix))]
fn permission_bits(_: &Path, _: &Metadata) -> u32 {
    0o644
}

#[cfg(not(unix))]
fn change_bits(_: &Path, _: u32) -> Result<()> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_copy_never_runs_as_somebody_else_than_the_file_did() {
        assert_eq!(that_a_copy_may_have(0o6755, true, true), 0o6755);
        assert_eq!(that_a_copy_may_have(0o6755, true, false), 0o4755);
        assert_eq!(that_a_copy_may_have(0o6755, false, true), 0o755);
        assert_eq!(that_a_copy_may_have(0o7755, false, false), 0o1755);
    }
}
