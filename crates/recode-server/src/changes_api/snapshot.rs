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
//! - Where upper and lower case are not told apart, a file whose name only changed in that comes back
//!   with its content, and its name can be in either form.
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
mod store;
#[cfg(all(test, unix))]
mod tests;

pub(super) use blob::id_of;
pub(super) use disk::{Disk, Found, Stamp, There};
pub(super) use disk::{MAX_NEW_FILE_BYTES, folder_bits, is_same_file, make_link, set_run};
pub(super) use go::{MOST_NAMES, NotBack, fill, go, names, unchanged};
pub(super) use modes::Modes;
#[cfg(test)]
pub(crate) use moments::{Moment, act};
use recode_core::Coded;
use recode_core::paths::sensitive_project_path;
use recode_ext::folder_files::{self, FolderError};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use store::{Belonging, in_project};
pub(super) use store::{
    Store, ask_new, ask_project, ask_project_long, files, first_line, git_path, in_place, joined,
    paths, quoted, remove,
};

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
    /// New files that are not held.
    pub left_out: usize,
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
    left_out: usize,
    unreadable: BTreeSet<PathBuf>,
    folders: BTreeMap<PathBuf, u32>,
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
    bits: Option<u32>,
}

impl Entry {
    fn has_content_of(&self, other: &Self) -> bool {
        (&self.mode, &self.id) == (&other.mode, &other.id)
    }
}

pub(super) type Files = BTreeMap<PathBuf, Entry>;

/// One file to write, or to remove. `None` where it is not there.
#[derive(Clone, Debug)]
struct Change {
    path: PathBuf,
    old: Option<Entry>,
    new: Option<Entry>,
    /// The file that was saved as `old`. `None` when it is not known.
    seen: Option<Stamp>,
}

/// What going back changes, with the files saved as they were before it.
#[derive(Debug)]
pub(super) struct Plan {
    pub before: Saved,
    /// Of the files gone back to.
    modes: Modes,
    /// The files to write, then those to remove.
    steps: Vec<Change>,
    /// Files that stay although the checkpoint does not have them.
    pub left_alone: usize,
}

impl Plan {
    pub fn written(&self) -> usize {
        self.steps.len() - self.removed()
    }

    pub fn removed(&self) -> usize {
        self.steps.iter().filter(|step| step.new.is_none()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// The files that are written or removed.
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.steps.iter().map(|step| step.path.as_path())
    }

    /// The permission bits for a folder that has to be made. The files before the rewind know those that
    /// it removed.
    fn folder_bits(&self, folder: &Path) -> Option<u32> {
        let before = self.before.modes.folder(folder);
        before.or_else(|| self.modes.folder(folder))
    }
}

/// Save the files Git tracks, the new ones within the limits, and those in `also` whatever they are.
pub(super) async fn save(store: &Store, also: &[PathBuf]) -> Result<Saved, SnapshotError> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let mut listed = list(store, also).await?;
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
    listed.left_out += left_out;
    Ok(saved(tree, listed))
}

fn saved(tree: String, listed: Listed) -> Saved {
    let modes = listed.held.iter();
    let modes = modes.filter_map(|(path, file)| Some((path.clone(), file.bits?)));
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
    let store = store.aside(folder)?;
    let mut disk = Disk::new(store.project());
    let mut held = BTreeMap::new();
    for path in paths {
        match disk.file(path) {
            Found::File(file) => {
                held.insert(path.clone(), file);
            }
            Found::Unreadable => return Err(SnapshotError::Unreadable(path.clone())),
            Found::Nothing => {}
        }
    }
    let mut listed = Listed {
        held,
        new: HashSet::new(),
        left_out: 0,
        unreadable: BTreeSet::new(),
        folders: disk.into_folders().collect(),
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

/// The files of a folder without a repository, by their names. `home` is the person's home folder.
async fn list_by_name(
    store: &Store,
    home: Option<PathBuf>,
    also: &[PathBuf],
) -> Result<Listed, SnapshotError> {
    let project = store.project().to_path_buf();
    let listing = move || folder_files::list(&project, home.as_deref());
    let found = tokio::task::spawn_blocking(listing).await;
    let found = found.map_err(|error| SnapshotError::Files(error.to_string()))??;
    let mut disk = Disk::new(store.project());
    let mut held = BTreeMap::new();
    let mut left_out = found.too_large;
    // Written with a `/` at its end, a folder stands for everything in it.
    let closed = found.closed.iter().map(|folder| folder.join(""));
    let mut unreadable: BTreeSet<PathBuf> = closed.collect();
    for path in found.files.into_iter().chain(also.iter().cloned()) {
        let is_own = store
            .project()
            .join(&path)
            .starts_with(store.all_checkpoints());
        if is_own || (sensitive_project_path(&path) && !also.contains(&path)) {
            left_out += usize::from(!is_own);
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
    Ok(Listed {
        new: held.keys().cloned().collect(),
        held,
        left_out,
        unreadable,
        folders: disk.into_folders().collect(),
    })
}

async fn list(store: &Store, also: &[PathBuf]) -> Result<Listed, SnapshotError> {
    if let Belonging::Names { home } = store.belonging() {
        return list_by_name(store, home.clone(), also).await;
    }
    let project = store.project();
    let mut disk = Disk::new(project);
    let tracked = in_project(project, &["ls-files", "-z", "--cached", "--", "."]).await?;
    let mut held = BTreeMap::new();
    let mut unreadable = BTreeSet::new();
    for path in paths(&tracked.stdout)
        .into_iter()
        .chain(also.iter().cloned())
    {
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
        .filter(|path| !project.join(path).starts_with(store.all_checkpoints()))
        .collect();
    let (within, left_out) = disk.within_limits(others, &mut unreadable);
    // The folder stands for everything in it.
    unreadable.retain(|path| !closed.iter().any(|folder| path.starts_with(folder)));
    unreadable.extend(closed);
    let new = within.iter().map(|(path, _)| path.clone()).collect();
    held.extend(within);
    Ok(Listed {
        held,
        new,
        left_out,
        unreadable,
        folders: disk.into_folders().collect(),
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

/// Bring the index to `listed` and return its tree, and how many of the new files Git left out.
///
/// Git reads a file again when its times, in whole seconds, or its size have changed. An edit of the same
/// length that keeps the time, as `cp -p` does, cannot be told in the second in which the last look was. So
/// files that can have changed since then are read whatever Git makes of them.
async fn record(store: &Store, listed: &Listed) -> Result<(String, usize), SnapshotError> {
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
    let mut left_out = 0;
    let mut disk = Disk::new(store.project());
    for path in held {
        if kept.contains(path) || !matches!(disk.file(path), Found::File(_)) {
            continue;
        }
        if !listed.new.contains(path) {
            return Err(SnapshotError::Unsaved(path.clone()));
        }
        left_out += 1;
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

/// What to do to get from the files `there`, which were `seen` like this, to those `wanted`.
fn between(there: &Files, seen: &HashMap<PathBuf, Stamp>, wanted: &Files) -> Vec<Change> {
    let paths: BTreeSet<&PathBuf> = there.keys().chain(wanted.keys()).collect();
    let changes = paths.into_iter().map(|path| Change {
        path: path.clone(),
        old: there.get(path).cloned(),
        new: wanted.get(path).cloned(),
        seen: seen.get(path).cloned(),
    });
    changes.filter(|change| change.old != change.new).collect()
}

/// Save the files as they are and work out what going back to `target` changes, where the files have the
/// permission bits `modes`. `brought`, when the target is the copy a rewind made, is what that rewind
/// went to: the files it brought are removed again, as long as they are exactly as it wrote them.
pub(super) async fn plan(
    store: &Store,
    target: &str,
    modes: &Modes,
    brought: Option<&str>,
) -> Result<Plan, SnapshotError> {
    store.check(target).await.map_err(|error| match error {
        SnapshotError::Failed(_) => SnapshotError::Incomplete,
        other => other,
    })?;
    let names = ["ls-tree", "-r", "-z", "--name-only", target];
    let held = paths(&store.git(&names).await?);
    let mut brought = match brought {
        // When this is gone, those files stay and are counted.
        Some(tree) => entries(store, tree, &[]).await.unwrap_or_default(),
        None => Files::new(),
    };
    for path in &held {
        brought.remove(path);
    }
    let also: Vec<PathBuf> = held.iter().chain(brought.keys()).cloned().collect();
    let before = save(store, &also).await?;
    let there = entries(store, &before.tree, &[&before.modes]).await?;
    let wanted = entries(store, target, &[modes, &before.modes]).await?;
    // What cannot be read cannot be saved first, so it stays as it is.
    let is_known = |change: &Change| {
        let mut unreadable = before.unreadable.iter();
        !unreadable.any(|closed| change.path.starts_with(closed))
    };
    let (write, others): (Vec<Change>, Vec<Change>) = between(&there, &before.seen, &wanted)
        .into_iter()
        .filter(is_known)
        .partition(|change| change.new.is_some());
    refuse_in_the_way(store, write.iter().map(|change| &change.path))?;
    let (remove, stay): (Vec<Change>, Vec<Change>) = of_their_own(store.project(), &held, others)
        .into_iter()
        .partition(|change| is_as_brought(change, &brought));
    Ok(Plan {
        left_alone: stay.len() + before.left_out,
        before,
        modes: modes.clone(),
        steps: write.into_iter().chain(remove).collect(),
    })
}

/// Work out what brings `paths`, which are saved in `before`, to how they are in `wanted`. A file that is
/// there keeps its permission bits, except those that say whether it can be run.
pub(super) async fn plan_for(
    store: &Store,
    before: Saved,
    wanted: Saved,
    paths: &[PathBuf],
) -> Result<Plan, SnapshotError> {
    let known = [&before.modes, &wanted.modes];
    let new = entries(store, &wanted.tree, &known).await?;
    bring(store, before, new, wanted.modes, paths).await
}

/// As [`plan_for`], to how they are in `tree`, with all the permission bits that `modes` has for them.
pub(super) async fn plan_to(
    store: &Store,
    before: Saved,
    tree: &str,
    modes: Modes,
    paths: &[PathBuf],
) -> Result<Plan, SnapshotError> {
    let new = entries(store, tree, &[&modes, &before.modes]).await?;
    bring(store, before, new, modes, paths).await
}

/// Work out what brings `paths`, which are saved in `before`, to `new`.
async fn bring(
    store: &Store,
    before: Saved,
    new: Files,
    modes: Modes,
    paths: &[PathBuf],
) -> Result<Plan, SnapshotError> {
    let is_closed = |path: &&PathBuf| before.unreadable.iter().any(|by| path.starts_with(by));
    if let Some(closed) = paths.iter().find(is_closed) {
        return Err(SnapshotError::Unreadable(closed.clone()));
    }
    let asked: HashSet<&PathBuf> = paths.iter().collect();
    let mut there = entries(store, &before.tree, &[&before.modes]).await?;
    there.retain(|path, _| asked.contains(path));
    let (write, remove): (Vec<Change>, Vec<Change>) = between(&there, &before.seen, &new)
        .into_iter()
        .partition(|change| change.new.is_some());
    refuse_in_the_way(store, write.iter().map(|change| &change.path))?;
    let held: Vec<PathBuf> = new.into_keys().collect();
    let remove = of_their_own(store.project(), &held, remove);
    Ok(Plan {
        left_alone: 0,
        before,
        modes,
        steps: write.into_iter().chain(remove).collect(),
    })
}

/// What names each of `paths` as it was `saved`: its kind, its content and its permission bits. `None` for one that
/// was not there.
pub(super) async fn versions(
    store: &Store,
    saved: &Saved,
    paths: &[PathBuf],
) -> Result<Vec<Option<String>>, SnapshotError> {
    let files = entries(store, &saved.tree, &[&saved.modes]).await?;
    let version = |path: &PathBuf| {
        let Entry { mode, id, bits } = files.get(path)?;
        Some(format!("{mode} {id} {:o}", bits.unwrap_or(0)))
    };
    Ok(paths.iter().map(version).collect())
}

/// Refuse when something else is where one of these files is to be.
pub(super) fn refuse_in_the_way<'a>(
    store: &Store,
    paths: impl IntoIterator<Item = &'a PathBuf>,
) -> Result<(), SnapshotError> {
    let mut disk = Disk::new(store.project());
    for path in paths {
        if let Some(other) = disk.in_the_way(path)? {
            return Err(SnapshotError::InTheWay(other));
        }
    }
    Ok(())
}

/// The files `there` without second names of the same file. Where upper and lower case are not told
/// apart, a file that was renamed from `a.txt` to `A.txt` is found under both, and `held` has one.
fn of_their_own(project: &Path, held: &[PathBuf], mut there: Vec<Change>) -> Vec<Change> {
    let lower = |path: &Path| path.to_string_lossy().to_lowercase();
    let mut first: HashMap<String, PathBuf> = there
        .iter()
        .map(|change| (lower(&change.path), change.path.clone()))
        .collect();
    for path in held {
        if let Some(first) = first.get_mut(&lower(path)) {
            first.clone_from(path);
        }
    }
    there.retain(|Change { path, .. }| {
        let first = first.get(&lower(path)).filter(|first| *first != path);
        !first.is_some_and(|first| disk::is_same_file(&project.join(first), &project.join(path)))
    });
    there
}

/// Whether a file that is there is exactly as a rewind brought it.
fn is_as_brought(there: &Change, brought: &Files) -> bool {
    let brought = brought.get(&there.path);
    let same = there.old.as_ref().zip(brought);
    same.is_some_and(|(there, brought)| there.has_content_of(brought))
}
