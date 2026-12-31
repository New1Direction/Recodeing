//! One file of a plan: what is in its place is looked at once more, right before [`recode_ext::replace`]
//! gives the place another file, or none. What was there is removed only when it is what the copy has.

use super::blob::id_of;
use super::disk::{self, Disk, there};
use super::moments::{Moment, reached};
use super::store::Contents;
use super::{Change, Entry, Plan, SnapshotError, path_of};
use recode_ext::replace::{Beside, Knows, Place, ReplaceError};
use std::fs::OpenOptions;
use std::io::{ErrorKind, Result};
use std::path::{Path, PathBuf};

type Taken = std::result::Result<bool, SnapshotError>;

/// What a folder needs for files to be written into it.
const WRITABLE: u32 = 0o700;

pub(super) struct Places<'a> {
    project: &'a Path,
    plan: &'a Plan,
    /// The folders that were made, with the permission bits they are to have.
    made: Vec<(PathBuf, u32)>,
}

impl<'a> Places<'a> {
    pub fn new(project: &'a Path, plan: &'a Plan) -> Self {
        Self {
            project,
            plan,
            made: Vec::new(),
        }
    }

    /// Make one change and say whether it had to be made. When this is an error, the place has what it had.
    pub fn take(&mut self, change: &Change, contents: &mut Contents) -> Taken {
        self.is_free(&change.path)?;
        match &change.new {
            Some(new) => self.write(change, new, contents),
            None => self.remove(change),
        }
    }

    /// Write the new file of `change` into a folder that only has what this wrote and that nobody else knows of. So nothing
    /// is looked at a second time, and a file that was written half stays.
    pub fn fill(
        &mut self,
        change: &Change,
        contents: &mut Contents,
    ) -> std::result::Result<(), SnapshotError> {
        let path = &change.path;
        // Where upper and lower case are not told apart, a link can have the name of a folder.
        self.is_free(path)?;
        let Some(new) = &change.new else {
            return Ok(());
        };
        let place = self.project.join(path);
        let filled = reached(Moment::Writing, path)
            .and_then(|()| self.make_folders(path))
            .and_then(|()| put(&place, new, contents));
        let filled = match filled {
            // A tree can have two names that are one on this disk.
            Err(error) if error.kind() == ErrorKind::AlreadyExists => match holds(&place, new) {
                Ok(true) => Ok(()),
                _ => Err(error),
            },
            filled => filled,
        };
        filled.map_err(|error| disk::about(path, &error))
    }

    /// Whether nothing else is where the file `path` or one of its folders belongs.
    fn is_free(&self, path: &Path) -> std::result::Result<(), SnapshotError> {
        match Disk::new(self.project).in_the_way(path)? {
            None => Ok(()),
            Some(other) => Err(SnapshotError::Files(format!(
                "something else has the place of `{}` now",
                other.display()
            ))),
        }
    }

    /// Give the folders that were made the permission bits which files could not be written with. The
    /// answer has those for which that failed.
    pub fn close_folders(&self) -> Vec<PathBuf> {
        let is_open = |(folder, bits): &&(PathBuf, u32)| {
            if bits & WRITABLE == WRITABLE {
                return false;
            }
            match disk::set_bits(&self.project.join(folder), *bits) {
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    tracing::warn!(%error, "a folder has other permission bits than it had");
                    true
                }
                _ => false,
            }
        };
        let open = self.made.iter().filter(is_open);
        open.map(|(folder, _)| folder.clone()).collect()
    }

    /// Remove the folders that were made and have nothing in them.
    pub fn remove_made(&self) {
        for (folder, _) in self.made.iter().rev() {
            // Fails for one that has something in it.
            let _ = std::fs::remove_dir(self.project.join(folder));
        }
    }

    /// Make the folders that the file `path` needs, none more open than it was. One of which nothing is
    /// known is for the person alone.
    fn make_folders(&mut self, path: &Path) -> Result<()> {
        let folders = path.ancestors().skip(1);
        let is_missing =
            |folder: &&Path| !folder.as_os_str().is_empty() && !self.project.join(folder).is_dir();
        let missing: Vec<&Path> = folders.take_while(is_missing).collect();
        for folder in missing.into_iter().rev() {
            let place = self.project.join(folder);
            match disk::make_folder(&place) {
                // Somebody else made it just now.
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                made => made?,
            }
            let bits = self.plan.folder_bits(folder).unwrap_or(WRITABLE);
            self.made.push((folder.to_path_buf(), bits));
            disk::set_bits(&place, bits | WRITABLE)?;
        }
        Ok(())
    }

    fn write(&mut self, change: &Change, new: &Entry, contents: &mut Contents) -> Taken {
        let path = &change.path;
        let file = self.project.join(path);
        let at = |moment| reached(moment, path);
        let place = Place::watched(&file, &at);
        let beside = reached(Moment::Writing, path)
            .and_then(|()| self.make_folders(path))
            .and_then(|()| beside(&place, new, contents))
            .map_err(|error| disk::about(path, &error))?;
        match self.last_look(change) {
            Ok(true) => {}
            not_needed => {
                beside.discard();
                return not_needed;
            }
        }
        let is_old = change
            .old
            .as_ref()
            .map(|old| |file: &Path| holds(file, old));
        let is_old = is_old.as_ref().map(|is_old| is_old as Knows<'_>);
        let given = place.give(beside, is_old, &|file| holds(file, new));
        given.map_err(|why| stopped(path, why)).map(|()| true)
    }

    fn remove(&self, change: &Change) -> Taken {
        let path = &change.path;
        let file = self.project.join(path);
        reached(Moment::Writing, path).map_err(|error| disk::about(path, &error))?;
        let is_needed = self.last_look(change)?;
        if let Some(old) = change.old.as_ref().filter(|_| is_needed) {
            let at = |moment| reached(moment, path);
            let cleared = Place::watched(&file, &at).clear(&|file| holds(file, old));
            cleared.map_err(|why| stopped(path, why))?;
        }
        Ok(is_needed)
    }

    /// Whether the place still has what the change is about. When it has what it is to have already, the
    /// change is not needed: where upper and lower case are not told apart, one file can have two names.
    fn last_look(&self, change: &Change) -> Taken {
        let path = &change.path;
        let place = self.project.join(path);
        let look = || -> Result<Option<bool>> {
            Ok(match is_as_known(&place, change)? {
                true => Some(true),
                false => is_there(&place, change.new.as_ref())?.then_some(false),
            })
        };
        let is_needed = look().map_err(|error| disk::about(path, &error))?;
        let is_needed = is_needed.ok_or_else(|| SnapshotError::Changed(path.clone()))?;
        reached(Moment::Looked, path).map_err(|error| disk::about(path, &error))?;
        Ok(is_needed)
    }
}

/// Write a new file or link next to `place`.
fn beside(place: &Place<'_>, new: &Entry, contents: &mut Contents) -> Result<Beside> {
    let Some(bits) = new.bits else {
        let mut to = Vec::new();
        contents.copy(&new.id, &mut to)?;
        let to = path_of(&to);
        return place.link_beside(|link| disk::make_link(&to, link));
    };
    place.file_beside(
        |file| contents.copy(&new.id, file),
        |file| disk::set_bits(file, bits),
    )
}

/// Write a new file or link to `place`, where nothing is.
fn put(place: &Path, new: &Entry, contents: &mut Contents) -> Result<()> {
    let Some(bits) = new.bits else {
        let mut to = Vec::new();
        contents.copy(&new.id, &mut to)?;
        return disk::make_link(&path_of(&to), place);
    };
    let mut open = OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    contents.copy(&new.id, &mut open.open(place)?)?;
    disk::set_bits(place, bits)
}

/// Whether what is at `place` is what `change` expects there: the very file that was saved, or one with
/// the same content and permission bits.
pub(super) fn is_as_known(place: &Path, change: &Change) -> Result<bool> {
    let seen = change.seen.as_ref().filter(|_| change.old.is_some());
    let is_the_same =
        seen.is_some() && there(place)?.is_some_and(|there| Some(&there.stamp) == seen);
    Ok(is_the_same || is_there(place, change.old.as_ref())?)
}

/// Whether `place` has the file `entry`, or none.
fn is_there(place: &Path, entry: Option<&Entry>) -> Result<bool> {
    match entry {
        Some(entry) => holds(place, entry),
        None => Ok(there(place)?.is_none()),
    }
}

/// Whether `file` has the content and the permission bits of `entry`.
fn holds(file: &Path, entry: &Entry) -> Result<bool> {
    let Some(there) = there(file)?.filter(|there| there.bits == entry.bits) else {
        return Ok(false);
    };
    Ok(id_of(file, there.bits.is_none(), &entry.id)? == entry.id)
}

/// The same, about the file `path` of the project.
fn stopped(path: &Path, why: ReplaceError) -> SnapshotError {
    match why {
        ReplaceError::Changed => SnapshotError::Changed(path.to_path_buf()),
        ReplaceError::SetAside(beside) => SnapshotError::SetAside {
            path: path.to_path_buf(),
            beside: path.with_file_name(beside.file_name().unwrap_or_default()),
        },
        ReplaceError::Unsupported => SnapshotError::Files(format!("`{}`: {why}", path.display())),
        ReplaceError::Io(error) => disk::about(path, &error),
    }
}
