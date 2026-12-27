//! A state file together with what it is for, so that one place can offer the way out of a damaged
//! one for all of them.

use super::{StateFile, StateFileError};
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};

type Check = fn(&StateFile) -> Result<(), StateFileError>;
type SetAside = fn(&StateFile) -> Result<Option<PathBuf>, StateFileError>;

/// One state file, what it holds in the person's words, and how it is read.
#[derive(Clone, Debug)]
pub struct Store {
    what: &'static str,
    file: StateFile,
    check: Check,
    set_aside: SetAside,
}

impl Store {
    /// A file that holds a `T`.
    pub fn of<T: DeserializeOwned + Default>(what: &'static str, file: StateFile) -> Self {
        let check = |file: &StateFile| file.read::<T>().map(|_| ());
        Self::with(what, file, check, StateFile::set_aside::<T>)
    }

    /// A file that needs more than a rename when it is set aside.
    pub(crate) fn with(
        what: &'static str,
        file: StateFile,
        check: Check,
        set_aside: SetAside,
    ) -> Self {
        Self {
            what,
            file,
            check,
            set_aside,
        }
    }

    pub fn what(&self) -> &'static str {
        self.what
    }

    pub fn path(&self) -> &Path {
        self.file.path()
    }

    /// What is wrong with the file, when it is damaged. One that cannot be opened is not: that can
    /// pass, and nobody knows what is in it.
    pub fn damage(&self) -> Option<StateFileError> {
        let error = (self.check)(&self.file).err();
        error.filter(|error| matches!(error, StateFileError::Damaged { .. }))
    }

    /// See [`StateFile::set_aside`].
    pub fn set_aside(&self) -> Result<Option<PathBuf>, StateFileError> {
        (self.set_aside)(&self.file)
    }
}
