//! Giving a place another file, or none, without losing what somebody saves meanwhile.
//!
//! A look at a file says nothing about the next moment: an editor or another program can write to it
//! right after. So a file is not written over. The new one is written beside its place, then the two
//! change places in one step, and what was in the place is read once more before it is removed. When that
//! is not what the caller knows, the two change back. Where the disk cannot do that in one step, the old
//! file is moved aside first, and the new one takes the place only as long as nothing else has it.
//!
//! The caller says how it knows a file, and looks at the place itself right before: that catches nearly
//! every change while nothing is written yet.
//!
//! # Limits
//!
//! - A program that has a file open and writes to it later writes into the old one, which is gone by then.
//! - Where two files cannot change places, the place is empty for a moment.
//! - Nothing waits until a file is on the disk itself: for thousands of files that would take minutes. After
//!   a power cut right afterwards some can be empty.
//! - On a disk that can neither do that nor give a file a second name, nothing is written: a file could
//!   only take a place by deleting what is there.
//! - When the program is killed in the middle, the new file or the old one can stay beside its place.

use recode_core::Coded;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

/// How the name of a file begins that is not in its place yet, or no longer.
const BESIDE: &str = ".recode-";

/// Whether this file is the one that is meant. An error stops the step.
pub type Knows<'a> = &'a dyn Fn(&Path) -> Result<bool>;

/// Where something else can write to the same files while a place gets another file, and where a disk can
/// be full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    /// The new file is about to be written beside its place.
    Writing,
    /// It is written, as a whole or in part.
    Written,
    /// The caller looked at the place for the last time, and nothing took it yet.
    Looked,
    /// The two are about to change places.
    Swapping,
    /// What was in the place is beside it now, and nobody has looked at that yet.
    Moved,
    /// The caller is about to give a file another spelling of its name.
    Naming,
}

/// Why a place still has what it had.
#[derive(Debug, thiserror::Error)]
pub enum ReplaceError {
    /// Something else wrote to it, made it or deleted it.
    #[error("it was changed by something else at that moment, and was left alone")]
    Changed,
    /// Two versions that the caller does not know: one is in the place, the other is in this file.
    #[error("it was changed by something else twice at that moment. The other of the two is in `{}`", .0.display())]
    SetAside(PathBuf),
    #[error("this kind of disk cannot give a file its place without deleting what is there")]
    Unsupported,
    #[error("{0}")]
    Io(Error),
}

impl Coded for ReplaceError {
    fn code(&self) -> &'static str {
        match self {
            Self::Changed => "file_changed",
            Self::SetAside(_) => "file_set_aside",
            Self::Unsupported => "disk_unsupported",
            Self::Io(_) => "file_io",
        }
    }
}

type Done = std::result::Result<(), ReplaceError>;

/// A file or link that was written beside its place. It stays there until it is given or discarded: from
/// the moment the two change places it can be somebody's work, which nothing removes by itself.
#[derive(Debug)]
#[must_use]
pub struct Beside(PathBuf);

impl Beside {
    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn discard(self) {
        drop_beside(&self.0);
    }
}

/// A place in a folder that a file has or is to have.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    file: &'a Path,
    at: &'a dyn Fn(Moment) -> Result<()>,
}

impl<'a> Place<'a> {
    pub fn new(file: &'a Path) -> Self {
        Self {
            file,
            at: &|_| Ok(()),
        }
    }

    /// `at` is called at every [`Moment`] that comes by here. What it returns happens to that step. This is
    /// for the caller's tests.
    pub fn watched(file: &'a Path, at: &'a dyn Fn(Moment) -> Result<()>) -> Self {
        Self { file, at }
    }

    /// Write a new file next to the place, where only the person can open it. `finish` gives it its
    /// permission bits. When this is an error, nothing stays beside the place.
    pub fn file_beside(
        &self,
        write: impl FnOnce(&mut File) -> Result<()>,
        finish: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<Beside> {
        let mut new = beside().tempfile_in(self.folder()?).map_err(only_why)?;
        write(new.as_file_mut())?;
        (self.at)(Moment::Written)?;
        finish(new.path())?;
        kept(new.into_temp_path())
    }

    /// As [`file_beside`](Self::file_beside), for what `make` makes by the name it is given, such as a link.
    pub fn link_beside(&self, make: impl FnMut(&Path) -> Result<()>) -> Result<Beside> {
        let link = beside().make_in(self.folder()?, make);
        kept(link.map_err(only_why)?.into_temp_path())
    }

    /// Give the place the file `new`, which `is_new` knows. What is there has to be the file that `is_old`
    /// knows, or nothing when that is `None`.
    pub fn give(&self, new: Beside, is_old: Option<Knows<'_>>, is_new: Knows<'_>) -> Done {
        let given = match is_old {
            Some(is_old) => self.replace(&new.0, is_old, is_new),
            None => rename_to_new(&new.0, self.file).map_err(gone_or),
        };
        // Otherwise it is in its place, or holds what somebody else wrote, and the error names it.
        if !matches!(given, Ok(()) | Err(ReplaceError::SetAside(_))) {
            new.discard();
        }
        given
    }

    /// Remove what is in the place, which has to be the file that `is_old` knows.
    pub fn clear(&self, is_old: Knows<'_>) -> Done {
        let aside = move_aside(self.file).map_err(gone_or)?;
        self.let_go(&aside, is_old)
            .map_err(|why| self.move_back(why, &aside))
    }

    fn folder(&self) -> Result<&'a Path> {
        self.file
            .parent()
            .ok_or_else(|| ErrorKind::InvalidInput.into())
    }

    fn replace(&self, beside: &Path, is_old: Knows<'_>, is_new: Knows<'_>) -> Done {
        match self.swap(beside) {
            Ok(()) => self
                .let_go(beside, is_old)
                .map_err(|why| self.swap_back(why, beside, is_new)),
            Err(error) if error.kind() == ErrorKind::Unsupported => {
                self.one_after_the_other(beside, is_old)
            }
            Err(error) => Err(gone_or(error)),
        }
    }

    /// Remove `aside`, which was in the place, unless it is another file: then the caller does not have it.
    fn let_go(&self, aside: &Path, is_old: Knows<'_>) -> Done {
        match (self.at)(Moment::Moved).and_then(|()| is_old(aside)) {
            Ok(true) => {
                drop_beside(aside);
                Ok(())
            }
            Ok(false) => Err(ReplaceError::Changed),
            Err(error) => Err(failed(error)),
        }
    }

    /// Bring what is in `beside` back to its place, where the new file is now. `why` that has to be.
    fn swap_back(&self, why: ReplaceError, beside: &Path, is_new: Knows<'_>) -> ReplaceError {
        if self.swap(beside).is_err() {
            return self.move_back(why, beside);
        }
        match is_new(beside) {
            Ok(true) => why,
            // Somebody wrote to the new one as well.
            _ => ReplaceError::SetAside(beside.to_path_buf()),
        }
    }

    /// As [`swap_back`](Self::swap_back), when the place is empty.
    fn move_back(&self, why: ReplaceError, aside: &Path) -> ReplaceError {
        match rename_to_new(aside, self.file) {
            Ok(()) => why,
            Err(_) => ReplaceError::SetAside(aside.to_path_buf()),
        }
    }

    /// Put `beside` in the place of the old file where they cannot change places.
    fn one_after_the_other(&self, beside: &Path, is_old: Knows<'_>) -> Done {
        // Tried on the new file first: without this, the old one could not go back either.
        let tried = move_aside(beside).and_then(|other| {
            let back = rename_to_new(&other, beside);
            back.inspect_err(|_| drop_beside(&other))
        });
        tried.map_err(failed)?;
        let aside = move_aside(self.file).map_err(gone_or)?;
        let is_old = (self.at)(Moment::Moved).and_then(|()| is_old(&aside));
        let why = match is_old {
            Ok(true) => match rename_to_new(beside, self.file) {
                Ok(()) => {
                    drop_beside(&aside);
                    return Ok(());
                }
                // Somebody made a new file in the empty place. It stays, and the caller has the old one.
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    drop_beside(&aside);
                    return Err(gone_or(error));
                }
                Err(error) => failed(error),
            },
            Ok(false) => ReplaceError::Changed,
            Err(error) => failed(error),
        };
        drop_beside(beside);
        Err(self.move_back(why, &aside))
    }

    /// Have the file in the place and `other` change places in one step, or say that it is
    /// [`ErrorKind::Unsupported`].
    fn swap(&self, other: &Path) -> Result<()> {
        (self.at)(Moment::Swapping)?;
        os::rename(other, self.file, os::Rename::Swap)
    }
}

fn beside() -> tempfile::Builder<'static, 'static> {
    let mut beside = tempfile::Builder::new();
    beside.prefix(BESIDE);
    beside
}

fn kept(written: tempfile::TempPath) -> Result<Beside> {
    written.keep().map(Beside).map_err(|error| error.error)
}

/// Give `file` a name of its own in the same folder.
fn move_aside(file: &Path) -> Result<PathBuf> {
    let folder = file.parent().ok_or(ErrorKind::InvalidInput)?;
    let moved = beside().make_in(folder, |name| rename_to_new(file, name));
    kept(moved.map_err(only_why)?.into_temp_path()).map(|moved| moved.0)
}

fn failed(error: Error) -> ReplaceError {
    match error.kind() {
        ErrorKind::Unsupported => ReplaceError::Unsupported,
        _ => ReplaceError::Io(error),
    }
}

/// A file that is no longer there was deleted by somebody, and one that is there now was made by somebody.
fn gone_or(error: Error) -> ReplaceError {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::AlreadyExists => ReplaceError::Changed,
        _ => failed(error),
    }
}

/// What is in this file is somewhere else too, so when it cannot be removed, it only takes up space.
fn drop_beside(file: &Path) {
    if let Err(error) = std::fs::remove_file(file)
        && error.kind() != ErrorKind::NotFound
    {
        tracing::warn!(%error, file = %file.display(), "a file that is not needed stays beside its place");
    }
}

/// Without the name of the file beside it, which says nothing to the person.
fn only_why(error: Error) -> Error {
    error.kind().into()
}

/// Give the file `from` the name `to`, unless something has it.
fn rename_to_new(from: &Path, to: &Path) -> Result<()> {
    match os::rename(from, to, os::Rename::ToNew) {
        Err(error) if error.kind() == ErrorKind::Unsupported => {
            std::fs::hard_link(from, to).map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists | ErrorKind::NotFound => error,
                _ => ErrorKind::Unsupported.into(),
            })?;
            drop_beside(from);
            Ok(())
        }
        done => done,
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod os {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;
    use std::io::{ErrorKind, Result};
    use std::path::Path;

    /// What Linux and macOS answer when the kernel or the kind of disk cannot do it.
    const CANNOT: [Errno; 4] = [Errno::NOSYS, Errno::INVAL, Errno::NOTSUP, Errno::OPNOTSUPP];

    pub enum Rename {
        Swap,
        ToNew,
    }

    pub fn rename(from: &Path, to: &Path, how: Rename) -> Result<()> {
        let flags = match how {
            Rename::Swap => RenameFlags::EXCHANGE,
            Rename::ToNew => RenameFlags::NOREPLACE,
        };
        renameat_with(CWD, from, CWD, to, flags).map_err(|error| match CANNOT.contains(&error) {
            true => ErrorKind::Unsupported.into(),
            false => error.into(),
        })
    }
}

/// Not known here, so the longer way is taken.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod os {
    pub enum Rename {
        Swap,
        ToNew,
    }

    pub fn rename(_: &std::path::Path, _: &std::path::Path, _: Rename) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests;
