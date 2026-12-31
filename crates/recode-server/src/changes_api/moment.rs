//! The project's files as they were at a step of a recorded chat, made into files again.
//!
//! The recording says how they were ([`Moment`]): trees that the project's Git has, and the files beside them, each with a
//! copy or with what Git calls its content. [`tree_of`] makes one tree of that in the project's [`Store`], byte for byte
//! as a checkpoint has files. [`write_out`] writes such a tree into an empty folder.
//!
//! | Part | What it does |
//! | --- | --- |
//! | [`files`](mod@files) | Says which files there were |
//! | [`work`], [`import`] | Tell Git what is in the tree |
//! | [`raw`] | Finds the very bytes of a file of which Git keeps another form |
//! | [`look`] | Compares the files that the chat changed since with the ones that are there now |
//! | [`back`] | Brings them back in the project |
//!
//! # Limits
//!
//! - A file of which there is no copy is not in the tree but named ([`Missing`]). The project can still have it.
//! - What Git ignored is not known, except for the files that the chat changed.
//! - Git knows of a file whether it can be run. The other permission bits are known when the file was not in Git as it was,
//!   or when the chat changed it. Otherwise the file gets those that it has now, or the usual ones. So does a folder.
//! - The right of a program to run as its owner or group is not given back.
//! - Of a repository inside the project the files are there as far as the recording tells them, and not the repository.
//! - Files that a sparse checkout leaves out are not in the tree.
//! - One at a time uses the store. While a moment is written out, a checkpoint waits, and gives up after half a minute.

mod back;
mod files;
mod import;
mod look;
mod raw;
mod work;

pub(crate) use back::{Asked, Preview, Recorded, difference, go_back, preview};
pub(super) use look::{Seen, State, look};

#[cfg(test)]
use super::checkpoints::{self, Answer, failed};
use super::snapshot::{self, Disk, Found, Modes, SnapshotError, Store, There};
#[cfg(test)]
use crate::Shared;
use raw::Versions;
use recode_debugger::index::{Moment, Part};
use recode_debugger::trace::{Held, Why};
use recode_debugger::workspace::LINK;
use recode_tools::HeldFolder;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use work::Work;

/// Gives the content of a version of which the recording has a copy.
pub(crate) type Contents = Arc<dyn Fn(&Held<'_>) -> Option<Vec<u8>> + Send + Sync>;
type Reader = Box<dyn Read + Send>;

/// What a [`Part`] has among its permission bits when it comes from a tree of Git: of these bits only the one that says
/// whether the owner can run it is known then.
const LISTED: u32 = 0o100_000;
/// The permission bits that a file gets back.
const GIVEN: u32 = 0o1777;
/// The largest file that is taken although Git keeps another form of it, in bytes.
const MOST_CONVERTED: u64 = 64 * 1024 * 1024;

/// The files of a moment.
#[derive(Debug)]
pub(super) struct Was {
    /// In the store, with all of them but the missing ones.
    pub tree: String,
    pub modes: Modes,
    pub missing: Vec<Missing>,
}

/// A file that was there and is not in the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Missing {
    pub path: PathBuf,
    pub why: NoCopy,
    /// Whether the project's folder still has it as it was.
    pub is_there: bool,
}

/// Why nobody has what was in a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoCopy {
    /// The recording has none.
    Recorded(Why),
    /// Git keeps what a program made of it.
    Filtered,
    /// Git had it and has deleted it.
    Forgotten,
    /// It cannot be written by this name.
    Name,
}

impl NoCopy {
    /// In one word, for a program.
    pub fn code(self) -> &'static str {
        match self {
            Self::Recorded(Why::Private) => "private",
            Self::Recorded(Why::Secret) => "secret",
            Self::Recorded(Why::Large) => "large",
            Self::Recorded(Why::Many) => "many",
            Self::Recorded(Why::Unread) => "unread",
            Self::Filtered => "filtered",
            Self::Forgotten => "forgotten",
            Self::Name => "name",
        }
    }

    /// In a sentence, for a person.
    pub fn said(self) -> &'static str {
        match self {
            Self::Recorded(Why::Private) => {
                "Its name says that it can hold credentials, so it is never copied or changed."
            }
            Self::Recorded(Why::Secret) => {
                "Something in it looked like a credential, so there is no copy of it."
            }
            Self::Recorded(Why::Large) => "It was too large for a copy.",
            Self::Recorded(Why::Many) => "There was no room left for a copy of it.",
            Self::Recorded(Why::Unread) => "It could not be read, so there is no copy of it.",
            Self::Filtered => {
                "Git keeps what a program made of it, and Recodeing does not start that program."
            }
            Self::Forgotten => "The project's Git has deleted what was in it.",
            Self::Name => "Its name cannot be written.",
        }
    }
}

/// What kind of file it was, and what is known of its permission bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Link,
    /// `None` for what is not known.
    File {
        runs: Option<bool>,
        bits: Option<u32>,
    },
}

impl Kind {
    fn of(part: &Part) -> Self {
        let runs = |mode: u32| Some(mode & 0o100 != 0);
        match part.mode {
            Some(mode) if mode & LINK == LINK => Self::Link,
            Some(mode) if mode & LISTED == LISTED => Self::File {
                runs: runs(mode),
                bits: None,
            },
            Some(mode) => Self::File {
                runs: runs(mode),
                bits: Some(mode & GIVEN),
            },
            None => Self::File {
                runs: None,
                bits: None,
            },
        }
    }

    /// As a tree of Git says it.
    fn git_mode(self) -> &'static str {
        match self {
            Self::Link => "120000",
            Self::File {
                runs: Some(true), ..
            } => "100755",
            Self::File { .. } => "100644",
        }
    }
}

/// Runs what waits for the disk where nothing else has to wait for it.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, SnapshotError> + Send + 'static,
) -> Result<T, SnapshotError> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|error| SnapshotError::Files(error.to_string()))?
}

/// Whether a file can have this name in a project: it leads nowhere else, and is not in Git's own folder. Some systems
/// take other names for that folder too, and Git refuses them everywhere.
fn is_ours(path: &Path) -> bool {
    let is_unseen = |letter: &char| matches!(letter, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}');
    let is_name = |part: Component<'_>| match part {
        Component::Normal(name) => {
            let name = name.to_string_lossy().to_lowercase();
            let name: String = name.chars().filter(|letter| !is_unseen(letter)).collect();
            let name = name.split(':').next().unwrap_or_default();
            !matches!(name.trim_end_matches(['.', ' ']), ".git" | "git~1")
        }
        _ => false,
    };
    path.file_name().is_some() && path.components().all(is_name)
}

/// Make a tree of the files as they were at `moment`, or of those in `only` alone. The store keeps it until it is
/// cleaned up, which happens at the earliest when this value of it is gone.
pub(super) async fn tree_of(
    store: &Store,
    moment: &Moment,
    contents: &Contents,
    only: Option<&[PathBuf]>,
) -> Result<Was, SnapshotError> {
    let project = store.project();
    let (trees, others, files) = match only {
        Some(only) => (
            Vec::new(),
            Vec::new(),
            files::some_files(project, moment, only).await?,
        ),
        None => files::all_files(project, moment).await?,
    };
    let versions = Versions::of(files.iter().map(|(path, wanted)| (path, &wanted.part)));
    let work = Work {
        raws: versions.find(project).await?,
        project: project.to_path_buf(),
        trees,
        others,
        files,
        contents: Arc::clone(contents),
    };
    let to = store.unnamed()?;
    let (told, modes, missing) = blocking(move || work.tell(to)).await?;
    let tree = import::run(store, told).await?;
    Ok(Was {
        tree,
        modes,
        missing,
    })
}

/// Whether the project's folder still has the file of which nobody made a copy, as its size and its time say.
fn is_still(disk: &mut Disk<'_>, path: &Path, held: &Held<'_>) -> bool {
    let Held::Without {
        bytes,
        time: Some(time),
        ..
    } = held
    else {
        return false;
    };
    match disk.file(path) {
        Found::File(There {
            size,
            bits: Some(_),
            stamp,
        }) => size == *bytes && stamp.written() == Some(*time),
        _ => false,
    }
}

/// Open a file of the project for reading, without following a link on the way to it.
fn open(project: &Path, path: &Path) -> std::io::Result<File> {
    let folder = HeldFolder::open(project).map_err(std::io::Error::other)?;
    folder.open_file(path)
}

/// Write the files of `was` into the folder `into`, which has to be empty. When that fails, it is empty again.
pub(super) async fn write_out(store: &Store, was: Was, into: &Path) -> Result<(), SnapshotError> {
    if std::fs::read_dir(into)
        .map_err(snapshot::files)?
        .next()
        .is_some()
    {
        let said = format!("`{}` is not empty", into.display());
        return Err(SnapshotError::Files(said));
    }
    let nothing = snapshot::save_only(store, into, &[]).await?;
    let into = store.aside(into)?;
    let plan = snapshot::plan_to(&into, nothing, &was.tree, was.modes, &[]).await?;
    snapshot::unchanged(&into, &plan)?;
    snapshot::go(&into, &plan).await
}

/// The files of the project as they were at a moment, all that are known.
pub(super) async fn was(store: &Store, recorded: Recorded) -> Result<Was, SnapshotError> {
    let Recorded {
        moment,
        later,
        contents,
    } = recorded;
    let moment = look::completed(store.project(), moment, later, &contents).await?;
    tree_of(store, &moment, &contents, None).await
}

/// Write the files of `project` as they were at a moment into the empty folder `into`. The answer names those that nobody
/// has a copy of.
#[cfg(test)]
pub(crate) async fn write_out_moment(
    state: &Shared,
    project: &Path,
    recorded: Recorded,
    into: &Path,
) -> Result<Vec<Missing>, Answer> {
    let cannot = |cause: SnapshotError| failed("not_written_out", &cause);
    let store = checkpoints::open(state, project).await.map_err(cannot)?;
    let was = was(&store, recorded).await.map_err(cannot)?;
    let missing = was.missing.clone();
    write_out(&store, was, into).await.map_err(cannot)?;
    Ok(missing)
}
