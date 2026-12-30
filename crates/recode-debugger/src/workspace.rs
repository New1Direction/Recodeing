//! The project's files in the recording: how they were as a turn began, and what each call changed.
//!
//! Undo looks at the project before the turn and after each call that may change files, and [`Workspace`] hears what it
//! saw ([`recode_ext::turn_undo::Watch`]). So the project is not walked through a second time. This works on the threads
//! of those looks, not on the one of the turn.
//!
//! A start is always whole, whatever the starts before it said. Git's own list tells most of a project in one line, by
//! the ids of its trees ([`crate::checkout`]). The other files are told one by one in lists of about [`PART`] files, and
//! a list that is the same as before is not written again, nor is a copy.
//!
//! # Limits
//!
//! - What Git ignores is not told at a start. A call that changes such a file is told like any other.
//! - A file whose name says that it can hold credentials is never copied. It is told by its length and its time, and so
//!   is one of more than [`MOST_OF_ONE`] that undo did not read either.
//! - All copies of one start together have at most [`MOST_AT_A_START`], and in a folder without a repository
//!   [`MOST_OF_A_PLAIN_FOLDER`]: there every file is told, and most of them never change.
//! - A start tells no more than [`MOST_FILES`] files one by one. It then says how many more there are.
//! - What another program changes during a call counts as changed by the call.
//! - A file that only got other permissions is not seen by undo, and so not here.

mod changed;
mod start;

use crate::bodies::digest;
use crate::checkout::{Checkout, Cover, Stamp};
use crate::contents::Contents;
use crate::trace::{Held, Kept, Trace, Why};
use changed::Told;
use recode_core::paths::sensitive_project_path;
use recode_ext::turn_undo::{Changes, FileSeen, View, Watch};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, Metadata};
use std::io::Read as _;
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The longest file that is copied although undo did not read it.
pub const MOST_OF_ONE: u64 = 2 * 1024 * 1024;
pub const MOST_AT_A_START: u64 = 32 * 1024 * 1024;
pub const MOST_OF_A_PLAIN_FOLDER: u64 = 2 * 1024 * 1024;
/// Of files that undo did not read, after one call.
const MOST_AFTER_A_CALL: u64 = 16 * 1024 * 1024;
pub const MOST_FILES: usize = 20_000;
/// About how many files are in one list.
pub const PART: usize = 64;
/// The bits that a link has among its permission bits.
pub const LINK: u32 = 0o120_000;
/// A file that was written this shortly before it was read can be written again and keep its time.
const SETTLED: Duration = Duration::from_secs(2);

/// What a recording knows about the files of its project from one turn to the next.
pub struct Workspace {
    folder: PathBuf,
    state: Mutex<State>,
}

struct State {
    contents: Contents,
    /// Files that had to be read, as they were then, so that they are not read for every turn.
    read: HashMap<String, Copied>,
    /// What Git has of its list, for the list and the commit that it was asked about.
    cover: Option<(Option<Stamp>, Option<String>, Arc<Cover>)>,
}

/// The size and the time of a file, by which one version is told from another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    bytes: u64,
    time: Option<i64>,
}

#[derive(Clone)]
struct Copied {
    seen: Seen,
    held: Held<'static>,
    mode: Option<u32>,
}

impl Seen {
    fn of(file: &FileSeen<'_>) -> Self {
        let time = file.modified.and_then(nanos);
        Self {
            bytes: file.size,
            time,
        }
    }

    fn without(self, why: Why) -> Held<'static> {
        Held::Without {
            why,
            bytes: self.bytes,
            time: self.time,
        }
    }
}

/// Nanoseconds since the Unix epoch.
pub(crate) fn nanos(time: SystemTime) -> Option<i64> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(since) => i64::try_from(since.as_nanos()).ok(),
        Err(before) => i64::try_from(before.duration().as_nanos())
            .ok()
            .map(|before| -before),
    }
}

impl Workspace {
    /// For the recording in the folder `folder`. Nothing is made there before there is something to keep.
    pub fn of(folder: &Path) -> Arc<Self> {
        let state = State {
            contents: Contents::of(folder),
            read: HashMap::new(),
            cover: None,
        };
        Arc::new(Self {
            folder: folder.to_path_buf(),
            state: Mutex::new(state),
        })
    }

    /// Tells `trace` about the files of the turn `run`.
    pub fn turn(self: &Arc<Self>, trace: &Trace, run: &str) -> Arc<dyn Watch> {
        Arc::new(Turn {
            workspace: Arc::clone(self),
            trace: trace.clone(),
            run: run.to_owned(),
            now: Mutex::default(),
        })
    }
}

/// Listens to the looks of one turn.
struct Turn {
    workspace: Arc<Workspace>,
    trace: Trace,
    run: String,
    now: Mutex<Now>,
}

/// How far the turn is told.
#[derive(Default)]
struct Now {
    /// The checkout as the turn began.
    checkout: Option<Checkout>,
    commit: Option<String>,
    /// The files that are not as the turn began.
    told: BTreeMap<String, Told>,
    /// Folders of which it was said that nobody knows what is in them.
    doubt: BTreeSet<String>,
}

fn locked<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Watch for Turn {
    fn begins(&self, project: &View<'_>, is_last: bool) -> bool {
        let (mut state, mut now) = (locked(&self.workspace.state), locked(&self.now));
        let started = start::tell(&mut state, &self.workspace.folder, project, is_last);
        let Some(started) = started else {
            return false;
        };
        now.commit = started
            .checkout
            .as_ref()
            .and_then(|checkout| checkout.commit.clone());
        now.checkout = started.checkout;
        self.trace.note(crate::trace::What::Start {
            run: (&self.run).into(),
            commit: now.commit.as_deref().map(Into::into),
            trees: started.trees,
            files: started.files,
            doubt: started
                .doubt
                .iter()
                .map(|folder| folder.as_str().into())
                .collect(),
            more: started.more,
        });
        now.doubt = started.doubt;
        true
    }

    fn looked(&self, call: Option<&str>, changes: &Changes<'_>) {
        let (mut state, mut now) = (locked(&self.workspace.state), locked(&self.now));
        let found = changed::tell(&mut state, &mut now, changes);
        // The end of a turn only says what is new. After a call it is worth knowing that nothing is.
        if call.is_none() && found.is_nothing() {
            return;
        }
        let call = call.map(|call| format!("{}/{call}", self.run));
        self.trace.note(crate::trace::What::Files {
            run: (&self.run).into(),
            after: call.map(Into::into),
            commit: found.commit.map(Into::into),
            changed: found.changed,
            doubt: found.doubt.into_iter().map(Into::into).collect(),
        });
    }
}

impl State {
    /// A copy of `bytes`, told by its difference from `like` when that is shorter.
    fn copy(&mut self, bytes: &[u8], like: Option<&[u8]>) -> Option<Held<'static>> {
        let name = digest(bytes);
        let like = like.map(|like| (digest(like), like));
        let like = like.as_ref().map(|(name, like)| (name.as_str(), *like));
        let at = self.contents.keep(&name, bytes, like)?;
        Some(Held::Copy(Kept(name.into(), bytes.len() as u64, Some(at))))
    }

    /// A copy of a file that undo did not read, or why there is none. `room` is for how many bytes there is some left.
    fn read(
        &mut self,
        root: &Path,
        file: &FileSeen<'_>,
        room: &mut u64,
    ) -> (Held<'static>, Option<u32>) {
        let seen = Seen::of(file);
        if let Some(copied) = self.read.get(file.path)
            && copied.seen == seen
        {
            return (copied.held.clone(), copied.mode);
        }
        let without = |why| (seen.without(why), file.mode);
        if is_private(file.path) {
            return without(Why::Private);
        }
        if seen.bytes > MOST_OF_ONE {
            return without(Why::Large);
        }
        if seen.bytes > *room {
            return without(Why::Many);
        }
        let Some((bytes, mode)) = as_seen(root, file) else {
            return without(Why::Unread);
        };
        *room -= seen.bytes;
        let Some(held) = self.copy(&bytes, None) else {
            return without(Why::Many);
        };
        let is_settled = file.modified.and_then(|time| time.elapsed().ok());
        if is_settled.is_some_and(|age| age > SETTLED) {
            let (held, path) = (held.clone(), file.path.to_owned());
            self.read.insert(path, Copied { seen, held, mode });
        }
        (held, mode)
    }
}

fn is_private(path: &str) -> bool {
    sensitive_project_path(Path::new(path))
}

/// What is in `file` and its permission bits, when it still is the one that was seen.
fn as_seen(root: &Path, file: &FileSeen<'_>) -> Option<(Vec<u8>, Option<u32>)> {
    let seen = Seen::of(file);
    let is_same = |about: &Metadata| {
        about.len() == seen.bytes && about.modified().ok().and_then(nanos) == seen.time
    };
    let path = root.join(file.path);
    let about = fs::symlink_metadata(&path).ok().filter(is_same)?;
    if about.is_symlink() {
        let to = fs::read_link(&path).ok()?.into_os_string().into_vec();
        return Some((to, file.mode.map(|mode| mode | LINK)));
    }
    let folder = File::open(root).ok()?;
    let mut open = recode_ffi::open_regular_beneath(&folder, Path::new(file.path)).ok()?;
    let mut bytes = Vec::with_capacity(usize::try_from(seen.bytes).ok()?);
    (&mut open)
        .take(seen.bytes + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let is_whole =
        bytes.len() as u64 == seen.bytes && open.metadata().is_ok_and(|now| is_same(&now));
    is_whole.then_some((bytes, file.mode))
}

#[cfg(test)]
mod tests;
