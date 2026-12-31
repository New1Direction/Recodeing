//! The project's files at one moment, saved in the project's [`Store`], and going back to them.
//!
//! Going back is three steps. [`plan`] saves the files as they are and works out what would change.
//! [`unchanged`] checks, right before the first write, that nobody wrote to those files meanwhile.
//! [`go`] writes, and puts everything back when a file fails. A step that fails is an error, never a
//! smaller snapshot.
//!
//! Every file is written beside its place and then takes it as a whole ([`recode_ext::replace`]). What was
//! there is removed only when its content was read once more and is the one that was saved. So an edit that
//! somebody makes while the files are written stays, stops the rewind, and is named.
//!
//! # Limits
//!
//! - New files are held only while they are plain, not private by name ([`sensitive_project_path`]), at
//!   most 8 MiB each and 64 MiB together. The others are counted. New means that the project's Git does
//!   not track them.
//! - In a folder without a repository every file is new, and all of them are held within the limits of
//!   [`recode_ext::folder_files`]: at most 10,000 files with 256 MiB together. A larger folder has no
//!   checkpoints. Folders such as `node_modules` are passed over.
//! - Files the project ignores are held only when going back would write over them. Repositories inside
//!   the project, submodules too, are not held.
//! - What cannot be read is not held, and named. Going back leaves it as it is, also when the snapshot
//!   has it: it could not be saved first.
//! - What a file has besides its content and permission bits is not kept: owner, extended attributes,
//!   access lists, hard links. Empty folders are not kept either.
//! - A folder that is there keeps the permission bits it has. One that has to be made gets those it had,
//!   and is for the person alone when the snapshot, made by 1.31.0 or earlier, does not know them.
//! - What the project's last commit has is read from the project's own objects. When that commit is
//!   dropped and Git has deleted it, the checkpoint is refused as a whole.
//! - Where upper and lower case are not told apart, a file that Git tracks is held by the name that Git
//!   has for it. When only the case of its name changed since, it comes back with its content, and its
//!   name can be in either form. The same goes for the two ways to write an accent.
//! - A program that opened a file before a rewind replaced it, and writes to it after that, writes into
//!   the old one, which is gone. [`recode_ext::replace`] has the limits of a single write. After a power
//!   cut right after a rewind some files can be empty: both checkpoints have them.
//! - When Recodeing is killed while it writes a file, that file or the one it replaces can stay beside its
//!   place as `.recode-…`.

mod blob;
mod disk;
mod go;
mod modes;
mod moments;
mod place;
mod plan;
mod spelling;
mod store;
#[cfg(all(test, unix))]
mod tests;

pub(super) use blob::id_of;
pub(super) use disk::{Disk, Found, Stamp, There};
pub(super) use disk::{MAX_NEW_FILE_BYTES, folder_bits, make_link, set_run};
pub(super) use go::{MOST_NAMES, NotBack, fill, go, names, unchanged};
pub(super) use modes::Modes;
#[cfg(test)]
pub(crate) use moments::{Moment, act};
use plan::Change;
pub(super) use plan::{Plan, found_by, plan, plan_for, plan_to, refuse_in_the_way, versions};
use recode_core::Coded;
use recode_core::paths::sensitive_project_path;
use recode_ext::folder_files::{self, FolderError};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
pub(super) use store::{
    Belonging, Store, ask_new, ask_project, ask_project_long, files, first_line, git_path,
    in_place, joined, paths, quoted, remove,
};
use store::{all_in, in_project};

#[derive(Debug, thiserror::Error)]
pub(super) enum SnapshotError {
    #[error("Git could not be run: {0}.")]
    Io(String),
    #[error("The files could not be read or written: {0}.")]
    Files(String),
    #[error("Git did not finish in time.")]
    TimedOut,
    #[error("Git refused: {0}.")]
    Failed(String),
    /// The index may be to blame: it is made anew once.
    #[error("Git could not save the files: {0}.")]
    Index(String),
    #[error("Recodeing has no data folder to keep checkpoints in.")]
    NoDataFolder,
    #[error(
        "This folder is too large for a checkpoint: {0}. Undo and the list of changes work here all the same."
    )]
    NoList(#[from] FolderError),
    #[error(
        "This computer has no program that saves checkpoints (`git`). Undo and the list of changes work without it."
    )]
    NoProgram,
    #[error(
        "Another Recodeing is saving or putting back this project's files. Try again in a moment."
    )]
    Busy,
    #[error("`{}` cannot be saved: Git refuses its name.", .0.display())]
    Unsaved(PathBuf),
    #[error(
        "This checkpoint is no longer complete: it needs a commit that the project's Git has deleted. \
         Nothing was changed."
    )]
    Incomplete,
    /// A step of a chat.
    #[error(
        "The project's Git has deleted a commit that the files of this step were in. Nothing was changed."
    )]
    Forgotten,
    #[error(
        "`{}` is in the way: something else is to be there by that name, and writing it would delete this. \
         Move or rename it, then try again. Nothing was changed.",
        .0.display()
    )]
    InTheWay(PathBuf),
    #[error(
        "`{}` was changed by something else at the same moment. Nothing was changed. Try again.",
        .0.display()
    )]
    Changing(PathBuf),
    /// While the files are written.
    #[error("`{}` was changed by something else at that moment, and was left alone.", .0.display())]
    Changed(PathBuf),
    #[error(
        "`{}` was changed by something else twice at that moment. The other of the two is in `{}`.",
        .path.display(), .beside.display()
    )]
    SetAside { path: PathBuf, beside: PathBuf },
    #[error("`{}` cannot be read, so it could not be saved first. Nothing was changed.", .0.display())]
    Unreadable(PathBuf),
    #[error("It stopped: {0} All files that were written were put back as they were.")]
    PutBack(Box<SnapshotError>),
    #[error("It stopped half way: {0} Not all files could be put back as they were. {1}")]
    HalfWay(Box<SnapshotError>, NotBack),
}

impl Coded for SnapshotError {
    fn code(&self) -> &'static str {
        match self {
            Self::Io(_) | Self::Files(_) => "snapshot_io",
            Self::TimedOut => "snapshot_timed_out",
            Self::Failed(_) | Self::Index(_) => "snapshot_failed",
            Self::NoDataFolder => "no_data_folder",
            Self::NoList(why) => why.code(),
            Self::NoProgram => "no_program",
            Self::Busy => "checkpoints_busy",
            Self::Unsaved(_) => "file_not_saved",
            Self::Incomplete => "checkpoint_incomplete",
            Self::Forgotten => "files_forgotten",
            Self::InTheWay(_) => "rewind_blocked",
            Self::Unreadable(_) => "file_unreadable",
            Self::Changing(_) | Self::Changed(_) | Self::SetAside { .. } => "files_changing",
            Self::PutBack(_) => "rewind_failed",
            Self::HalfWay(..) => "rewind_half_way",
        }
    }
}

/// Files as they were at one moment.
#[derive(Debug)]
pub(super) struct Saved {
    pub tree: String,
    /// New files that are not held, and repositories in the project.
    pub left_out: Vec<PathBuf>,
    /// Files and folders that cannot be read. They are not held either, and nothing is known about them.
    pub unreadable: Vec<PathBuf>,
    /// Of the plain files, not of links.
    pub modes: Modes,
    /// Each file as it was before its content was read.
    seen: HashMap<PathBuf, Stamp>,
}

impl Saved {
    /// Whether this file was there.
    pub fn has(&self, path: &Path) -> bool {
        self.seen.contains_key(path)
    }
}

/// Which of the project's files a snapshot is to hold.
struct Listed {
    held: BTreeMap<PathBuf, There>,
    new: HashSet<PathBuf>,
    left_out: Vec<PathBuf>,
    unreadable: BTreeSet<PathBuf>,
    folders: BTreeMap<PathBuf, u32>,
    /// The permission bits of files that are held, by other spellings of their names.
    spelled: Vec<(PathBuf, u32)>,
}

impl Listed {
    /// Leave out the files that cannot be read. Whether there were any.
    fn leave_out_unreadable(&mut self, project: &Path) -> bool {
        let is_link = |file: &There| file.bits.is_none();
        let held = std::mem::take(&mut self.held);
        let (held, cannot): (BTreeMap<_, _>, BTreeMap<_, _>) = held
            .into_iter()
            .partition(|(path, file)| is_link(file) || disk::can_be_read(&project.join(path)));
        self.held = held;
        let found = !cannot.is_empty();
        self.unreadable.extend(cannot.into_keys());
        found
    }
}

/// A file as it is, or is to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    /// What Git keeps of its kind and permission bits.
    pub mode: String,
    pub id: String,
    /// All its permission bits. A link has none of its own.
    pub bits: Option<u32>,
}

impl Entry {
    fn has_content_of(&self, other: &Self) -> bool {
        (&self.mode, &self.id) == (&other.mode, &other.id)
    }
}

pub(super) type Files = BTreeMap<PathBuf, Entry>;

/// Save the files Git tracks, the new ones within the limits, and those in `also` whatever they are.
pub(super) async fn save(store: &Store, also: &[PathBuf]) -> Result<Saved, SnapshotError> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let mut listed = list(
        store.project(),
        store.belonging(),
        store.all_checkpoints(),
        also,
    )
    .await?;
    let mut is_new_index = false;
    let (tree, left_out) = loop {
        match record(store, &listed).await {
            // The index can be damaged, or name content that is gone with a commit it was borrowed from.
            Err(SnapshotError::Index(_)) if !is_new_index => {
                store.forget_index()?;
                is_new_index = true;
            }
            // Git stops at the first file it cannot read.
            Err(SnapshotError::Failed(_)) if listed.leave_out_unreadable(store.project()) => {}
            done => break done?,
        }
    };
    store.note_look(now.map_or(0, |now| now.as_secs()))?;
    listed.left_out.extend(left_out);
    Ok(saved(tree, listed))
}

fn saved(tree: String, listed: Listed) -> Saved {
    let modes = listed.held.iter();
    let modes = modes.filter_map(|(path, file)| Some((path.clone(), file.bits?)));
    let modes = modes.chain(listed.spelled);
    let modes = Modes::of(modes, listed.folders.into_iter());
    let seen = listed.held.into_iter();
    Saved {
        tree,
        left_out: listed.left_out,
        unreadable: listed.unreadable.into_iter().collect(),
        modes,
        seen: seen.map(|(path, file)| (path, file.stamp)).collect(),
    }
}

/// Save these files of `folder` alone, whatever they are. One that is not there is not held.
pub(super) async fn save_only(
    store: &Store,
    folder: &Path,
    paths: &[PathBuf],
) -> Result<Saved, SnapshotError> {
    save_found(store, folder, paths, &[]).await
}

/// As [`save_only`], for the files that were `found` in the folder and those that are `known` from before. One of these that
/// was found by another spelling of its name is only held by that one.
pub(super) async fn save_found(
    store: &Store,
    folder: &Path,
    known: &[PathBuf],
    found: &[PathBuf],
) -> Result<Saved, SnapshotError> {
    let store = store.aside(folder)?;
    let mut disk = Disk::new(store.project());
    let mut held = BTreeMap::new();
    for path in known.iter().chain(found) {
        match disk.file(path) {
            Found::File(file) => {
                held.insert(path.clone(), file);
            }
            Found::Unreadable => return Err(SnapshotError::Unreadable(path.clone())),
            Found::Nothing => {}
        }
    }
    let spelled = spelling::by_one_name(store.project(), &mut held, &found.iter().collect());
    let mut listed = Listed {
        held,
        new: HashSet::new(),
        left_out: Vec::new(),
        unreadable: BTreeSet::new(),
        folders: disk.into_folders().collect(),
        spelled,
    };
    match record(&store, &listed).await {
        Ok((tree, _)) => Ok(saved(tree, listed)),
        Err(cause) => {
            // Git stops at the first file it cannot read.
            listed.leave_out_unreadable(store.project());
            let closed = listed.unreadable.into_iter().next();
            Err(closed.map_or(cause, SnapshotError::Unreadable))
        }
    }
}

/// What a snapshot of `project` would leave out of its files. Nothing is written. `data` is Recodeing's own folder.
pub(super) async fn left_out(
    data: &Path,
    project: &Path,
    belonging: Belonging,
) -> Result<Vec<PathBuf>, SnapshotError> {
    let listed = list(&in_place(project)?, &belonging, &all_in(data)?, &[]).await?;
    let unreadable = listed.unreadable.into_iter();
    Ok(listed.left_out.into_iter().chain(unreadable).collect())
}

/// The files of a folder without a repository, by their names. `home` is the person's home folder.
async fn list_by_name(
    project: &Path,
    home: Option<PathBuf>,
    copies: &Path,
    also: &[PathBuf],
) -> Result<Listed, SnapshotError> {
    let folder = project.to_path_buf();
    let listing = move || folder_files::list(&folder, home.as_deref());
    let found = tokio::task::spawn_blocking(listing).await;
    let found = found.map_err(|error| SnapshotError::Files(error.to_string()))??;
    let mut disk = Disk::new(project);
    let mut held = BTreeMap::new();
    let mut left_out = found.too_large;
    // Written with a `/` at its end, a folder stands for everything in it.
    let closed = found.closed.iter().map(|folder| folder.join(""));
    let mut unreadable: BTreeSet<PathBuf> = closed.collect();
    let asked = but_for(also, &found.files);
    for path in found.files.into_iter().chain(also.iter().cloned()) {
        if project.join(&path).starts_with(copies) {
            continue;
        }
        if sensitive_project_path(&path) && !also.contains(&path) {
            left_out.push(path);
            continue;
        }
        match disk.file(&path) {
            Found::File(file) => {
                held.insert(path, file);
            }
            Found::Unreadable => {
                unreadable.insert(path);
            }
            Found::Nothing => {}
        }
    }
    let spelled = spelling::by_one_name(project, &mut held, &asked);
    Ok(Listed {
        new: held.keys().cloned().collect(),
        held,
        left_out,
        unreadable,
        folders: disk.into_folders().collect(),
        spelled,
    })
}

/// Those of `also` that are not among the files that are `known`.
fn but_for<'a>(also: &'a [PathBuf], known: &[PathBuf]) -> HashSet<&'a PathBuf> {
    let mut asked: HashSet<&PathBuf> = also.iter().collect();
    if !asked.is_empty() {
        known.iter().for_each(|path| {
            asked.remove(path);
        });
    }
    asked
}

async fn list(
    project: &Path,
    belonging: &Belonging,
    copies: &Path,
    also: &[PathBuf],
) -> Result<Listed, SnapshotError> {
    if let Belonging::Names { home } = belonging {
        return list_by_name(project, home.clone(), copies, also).await;
    }
    let mut disk = Disk::new(project);
    let tracked = in_project(project, &["ls-files", "-z", "--cached", "--", "."]).await?;
    let tracked = paths(&tracked.stdout);
    let asked = but_for(also, &tracked);
    let mut held = BTreeMap::new();
    let mut unreadable = BTreeSet::new();
    for path in tracked.into_iter().chain(also.iter().cloned()) {
        match disk.file(&path) {
            Found::File(file) => {
                held.insert(path, file);
            }
            Found::Unreadable => {
                unreadable.insert(path);
            }
            Found::Nothing => {}
        }
    }
    let others = [
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard",
        "--",
        ".",
    ];
    let others = in_project(project, &others).await?;
    let closed = closed_folders(project, &others.stderr).await?;
    let others: Vec<PathBuf> = paths(&others.stdout)
        .into_iter()
        .filter(|path| !held.contains_key(path))
        .filter(|path| !project.join(path).starts_with(copies))
        .collect();
    let (within, left_out) = disk.within_limits(others, &mut unreadable);
    // The folder stands for everything in it.
    unreadable.retain(|path| !closed.iter().any(|folder| path.starts_with(folder)));
    unreadable.extend(closed);
    let new = within.iter().map(|(path, _)| path.clone()).collect();
    held.extend(within);
    let spelled = spelling::by_one_name(project, &mut held, &asked);
    Ok(Listed {
        held,
        new,
        left_out,
        unreadable,
        folders: disk.into_folders().collect(),
        spelled,
    })
}

/// The folders Git `said` it could not open. It names them as seen from the top of the repository.
pub(super) async fn closed_folders(
    project: &Path,
    said: &[u8],
) -> Result<Vec<PathBuf>, SnapshotError> {
    let said = String::from_utf8_lossy(said);
    let folder = |line: &str| {
        let folder = line.strip_prefix("warning: could not open directory '")?;
        let (folder, _) = folder.rsplit_once("': ")?;
        Some(PathBuf::from(folder))
    };
    let folders: Vec<PathBuf> = said.lines().filter_map(folder).collect();
    if folders.is_empty() {
        return Ok(folders);
    }
    let above = in_project(project, &["rev-parse", "--show-prefix"]).await?;
    let above = first_line(&above.stdout);
    let own = folders.iter().map(|folder| {
        let below = folder.strip_prefix(&above);
        // Written with a `/` at its end.
        below.unwrap_or(folder).join("")
    });
    Ok(own.collect())
}

/// Bring the index to `listed` and return its tree, and the new files that Git left out.
///
/// Git reads a file again when its times, in whole seconds, or its size have changed. An edit of the same
/// length that keeps the time, as `cp -p` does, cannot be told in the second in which the last look was. So
/// files that can have changed since then are read whatever Git makes of them.
async fn record(store: &Store, listed: &Listed) -> Result<(String, Vec<PathBuf>), SnapshotError> {
    let there = |out: Vec<u8>| paths(&out);
    let before = store.git(&["ls-files", "-z"]).await.map(there);
    let last_look = store.last_look();
    let is_kept = |path: &PathBuf| {
        let file = listed.held.get(path);
        file.is_some_and(|file| !file.stamp.can_be_since(last_look))
    };
    let forget: Vec<PathBuf> = before
        .map_err(index)?
        .into_iter()
        .filter(|path| !is_kept(path))
        .collect();
    if !forget.is_empty() {
        let remove = ["update-index", "--force-remove", "-z", "--stdin"];
        store.git_with(&remove, joined(&forget)).await?;
    }
    // `--remove`: a file that went away since it was listed is not an error.
    let add = ["update-index", "--add", "--remove", "-z", "--stdin"];
    let held: Vec<&PathBuf> = listed.held.keys().collect();
    store.git_with(&add, joined(&held)).await?;

    let tree = store.git(&["write-tree"]).await.map_err(index)?;
    let tree = first_line(&tree);
    store.check(&tree).await.map_err(index)?;
    store.keep(&tree).await?;
    // Git only warns about a name it refuses, such as `git~1`.
    let kept: HashSet<PathBuf> = store
        .git(&["ls-files", "-z"])
        .await
        .map(there)?
        .into_iter()
        .collect();
    let mut left_out = Vec::new();
    let mut disk = Disk::new(store.project());
    for path in held {
        if kept.contains(path) || !matches!(disk.file(path), Found::File(_)) {
            continue;
        }
        if !listed.new.contains(path) {
            return Err(SnapshotError::Unsaved(path.clone()));
        }
        left_out.push(path.clone());
    }
    Ok((tree, left_out))
}

/// What a file has, or where a link leads.
pub(super) struct Content {
    pub bytes: Vec<u8>,
    pub is_link: bool,
    pub can_run: bool,
}

/// What `path` had when it was `saved`, or `None` when it was not there.
pub(super) async fn content(
    store: &Store,
    saved: &Saved,
    path: &Path,
) -> Result<Option<Content>, SnapshotError> {
    let files = entries(store, &saved.tree, &[]).await?;
    let Some(file) = files.get(path) else {
        return Ok(None);
    };
    Ok(Some(Content {
        bytes: store.git(&["cat-file", "blob", &file.id]).await?,
        is_link: file.bits.is_none(),
        can_run: file.mode == "100755",
    }))
}

fn index(error: SnapshotError) -> SnapshotError {
    match error {
        SnapshotError::Failed(said) => SnapshotError::Index(said),
        other => other,
    }
}

pub(super) fn path_of(name: &[u8]) -> PathBuf {
    PathBuf::from(crate::project_git::os_str(name))
}

/// The files of `tree`, each with the permission bits that the first of `known` has for it.
pub(super) async fn entries(
    store: &Store,
    tree: &str,
    known: &[&Modes],
) -> Result<Files, SnapshotError> {
    let listed = store.git(&["ls-tree", "-r", "-z", tree]).await?;
    let mut files = Files::new();
    for line in listed.split(|byte| *byte == 0).filter(|l| !l.is_empty()) {
        // `<mode> <type> <id>`, a tab, then the path.
        let mut parts = line.splitn(2, |byte| *byte == b'\t');
        let what = String::from_utf8_lossy(parts.next().unwrap_or_default());
        let what: Vec<&str> = what.split(' ').collect();
        let ([mode, _, id], Some(path)) = (&what[..], parts.next()) else {
            return Err(SnapshotError::Failed("an unknown answer".to_owned()));
        };
        let path = path_of(path);
        let bits = Modes::first_known(known, &path, mode);
        let entry = Entry {
            mode: (*mode).to_owned(),
            id: (*id).to_owned(),
            bits: disk::bits_for(mode, bits),
        };
        files.insert(path, entry);
    }
    Ok(files)
}
