//! What going back changes, and what bringing files in from somewhere else does. Nothing is written here.

use super::disk::{Disk, Stamp};
use super::spelling::{self, Respelled};
use super::{Entry, Files, Modes, Saved, SnapshotError, Store, entries, paths, save};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One file to write, or to remove. `None` where it is not there.
#[derive(Clone, Debug)]
pub(super) struct Change {
    pub path: PathBuf,
    pub old: Option<Entry>,
    pub new: Option<Entry>,
    /// The file that was saved as `old`. `None` when it is not known.
    pub seen: Option<Stamp>,
}

/// What going back changes, with the files saved as they were before it.
#[derive(Debug)]
pub(in crate::changes_api) struct Plan {
    pub before: Saved,
    /// Of the files gone back to.
    modes: Modes,
    /// The files to write, then those to remove.
    pub(super) steps: Vec<Change>,
    /// The files that get another spelling of their names, once that is done.
    pub(super) names: Vec<Respelled>,
    /// Files that stay although the checkpoint does not have them.
    pub left_alone: usize,
}

impl Plan {
    /// Also those of which only the name is written in another way.
    pub fn written(&self) -> usize {
        let steps: HashSet<&PathBuf> = self.steps.iter().map(|step| &step.path).collect();
        let names = self.names.iter().filter(|name| !steps.contains(&name.to));
        self.steps.len() - self.removed() + names.count()
    }

    pub fn removed(&self) -> usize {
        self.steps.iter().filter(|step| step.new.is_none()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty() && self.names.is_empty()
    }

    /// The files that are written or removed. One that gets another spelling is among them by both.
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        let steps = self.steps.iter().map(|step| step.path.as_path());
        let names = self.names.iter().flat_map(|name| [&name.from, &name.to]);
        let all: BTreeSet<&Path> = names.map(PathBuf::as_path).collect();
        let named: HashSet<&Path> = steps.clone().collect();
        steps.chain(all.into_iter().filter(move |path| !named.contains(path)))
    }

    /// The permission bits for a folder that has to be made. The files before the rewind know those that
    /// it removed.
    pub(super) fn folder_bits(&self, folder: &Path) -> Option<u32> {
        let before = self.before.modes.folder(folder);
        before.or_else(|| self.modes.folder(folder))
    }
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
pub(in crate::changes_api) async fn plan(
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
    let mut before = save(store, &also).await?;
    let mut there = entries(store, &before.tree, &[&before.modes]).await?;
    let wanted = entries(store, target, &[modes, &before.modes]).await?;
    let names = spelling::other_names(store.project(), &there, &before.seen, wanted.keys());
    let goes = |path: &PathBuf| !wanted.contains_key(path);
    let names = spelling::rename(&mut there, &mut before.seen, names, goes);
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
    let others = spelling::of_their_own(store.project(), &held, &before.seen, others);
    let (remove, stay): (Vec<Change>, Vec<Change>) = others
        .into_iter()
        .partition(|change| is_as_brought(change, &brought));
    Ok(Plan {
        left_alone: stay.len() + before.left_out.len(),
        before,
        modes: modes.clone(),
        steps: write.into_iter().chain(remove).collect(),
        names,
    })
}

/// Work out what brings `paths`, which are saved in `before`, to how they are in `wanted`. A file that is
/// there keeps its permission bits, except those that say whether it can be run.
pub(in crate::changes_api) async fn plan_for(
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
pub(in crate::changes_api) async fn plan_to(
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
    mut before: Saved,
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
    let names = spelling::other_names(store.project(), &there, &before.seen, new.keys());
    let goes = |path: &PathBuf| asked.contains(path) && !new.contains_key(path);
    let names = spelling::rename(&mut there, &mut before.seen, names, goes);
    there.retain(|path, _| asked.contains(path));
    let (write, remove): (Vec<Change>, Vec<Change>) = between(&there, &before.seen, &new)
        .into_iter()
        .partition(|change| change.new.is_some());
    refuse_in_the_way(store, write.iter().map(|change| &change.path))?;
    let held: Vec<PathBuf> = new.into_keys().collect();
    let remove = spelling::of_their_own(store.project(), &held, &before.seen, remove);
    Ok(Plan {
        left_alone: 0,
        before,
        modes,
        steps: write.into_iter().chain(remove).collect(),
        names,
    })
}

/// The files as they were `saved`. Those of `paths` that lead to one which is held by another spelling of its name are in here
/// as well.
pub(in crate::changes_api) async fn found_by(
    store: &Store,
    saved: &Saved,
    paths: &[PathBuf],
    known: &[&Modes],
) -> Result<Files, SnapshotError> {
    let mut files = entries(store, &saved.tree, known).await?;
    let names = spelling::other_names(store.project(), &files, &saved.seen, paths.iter());
    for Respelled { from, to } in names {
        files.extend(files.get(&from).cloned().map(|file| (to, file)));
    }
    Ok(files)
}

/// What names each of `paths` as it was `saved`: its kind, its content and its permission bits. `None` for one that
/// was not there.
pub(in crate::changes_api) async fn versions(
    store: &Store,
    saved: &Saved,
    paths: &[PathBuf],
) -> Result<Vec<Option<String>>, SnapshotError> {
    let files = found_by(store, saved, paths, &[&saved.modes]).await?;
    let version = |path: &PathBuf| {
        let Entry { mode, id, bits } = files.get(path)?;
        Some(format!("{mode} {id} {:o}", bits.unwrap_or(0)))
    };
    Ok(paths.iter().map(version).collect())
}

/// Refuse when something else is where one of these files is to be.
pub(in crate::changes_api) fn refuse_in_the_way<'a>(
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

/// Whether a file that is there is exactly as a rewind brought it.
fn is_as_brought(there: &Change, brought: &Files) -> bool {
    let brought = brought.get(&there.path);
    let same = there.old.as_ref().zip(brought);
    same.is_some_and(|(there, brought)| there.has_content_of(brought))
}
