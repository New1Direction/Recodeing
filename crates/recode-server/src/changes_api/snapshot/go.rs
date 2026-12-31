//! Carrying out a plan, and putting back what was written when a file fails.

use super::disk::{self, Disk};
use super::place::{Places, is_as_known};
use super::spelling;
use super::store::{Contents, Store};
use super::{Change, Plan, SnapshotError};
use std::fmt::{Display, Formatter};
use std::path::{Path, PathBuf};

/// How many files a message names. It counts the others.
pub(in crate::changes_api) const MOST_NAMES: usize = 10;

/// The files that a stopped rewind changed and that are not as they were before it.
#[derive(Debug, Default)]
pub(in crate::changes_api) struct NotBack(pub Vec<PathBuf>, Vec<SnapshotError>);

impl Display for NotBack {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let Self(files, others) = self;
        write!(f, "Not put back ({}): {}.", files.len(), names(files))?;
        others
            .iter()
            .take(MOST_NAMES)
            .try_for_each(|other| write!(f, " {other}"))
    }
}

/// The first of `paths` by name, and how many more there are.
pub(in crate::changes_api) fn names(paths: &[PathBuf]) -> String {
    let first = paths.iter().take(MOST_NAMES);
    let first: Vec<String> = first.map(|path| format!("`{}`", path.display())).collect();
    let first = first.join(", ");
    match paths.len().saturating_sub(MOST_NAMES) {
        0 => first,
        more => format!("{first} and {more} more"),
    }
}

/// Refuse when a file the plan writes or removes is no longer as it was saved.
pub(in crate::changes_api) fn unchanged(store: &Store, plan: &Plan) -> Result<(), SnapshotError> {
    let mut disk = Disk::new(store.project());
    for change in &plan.steps {
        let path = &change.path;
        if let Some(other) = disk.in_the_way(path)? {
            return Err(SnapshotError::InTheWay(other));
        }
        let is_known = is_as_known(&store.project().join(path), change);
        if !is_known.map_err(|error| disk::about(path, &error))? {
            return Err(SnapshotError::Changing(path.clone()));
        }
    }
    Ok(())
}

/// Carry out the plan. When a file fails, those before it are put back, and the error names the ones for
/// which that did not work.
pub(in crate::changes_api) async fn go(store: &Store, plan: &Plan) -> Result<(), SnapshotError> {
    let mut places = Places::new(store.project(), plan);
    let (mut done, mut named) = (Vec::new(), Vec::new());
    let went = carry_out(store, &plan.steps, &mut places, &mut done).await;
    let went = went.and_then(|()| spelling::give(store.project(), &plan.names, &mut named));
    let Err(cause) = went else {
        return Ok(());
    };
    let cause = Box::new(cause);
    let mut not_named = NotBack::default();
    spelling::give_back(store.project(), &named, &mut not_named);
    let mut left = put_back(store, &done, &mut places).await;
    left.0.extend(not_named.0);
    Err(match left.0.is_empty() {
        true => SnapshotError::PutBack(cause),
        false => SnapshotError::HalfWay(cause, left),
    })
}

/// Write the files of a plan that has nothing else into a folder that nobody else knows of, to places where nothing is. That
/// is much faster than [`go`] with many files. When one fails, the folder is empty.
pub(in crate::changes_api) async fn fill(store: &Store, plan: &Plan) -> Result<(), SnapshotError> {
    let mut places = Places::new(store.project(), plan);
    let filled = fill_all(store, &plan.steps, &mut places).await;
    if filled.is_err() {
        empty(store.project());
    }
    filled
}

async fn fill_all(
    store: &Store,
    steps: &[Change],
    places: &mut Places<'_>,
) -> Result<(), SnapshotError> {
    let mut contents = contents_for(store, steps).await?;
    for step in steps {
        places.fill(step, &mut contents)?;
        tokio::task::yield_now().await;
    }
    closed(places)
}

/// Remove everything in `folder`.
fn empty(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let place = entry.path();
        let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let gone = match is_folder {
            true => std::fs::remove_dir_all(&place),
            false => std::fs::remove_file(&place),
        };
        if let Err(error) = gone {
            tracing::warn!(%error, "a file that was written half way stays");
        }
    }
}

/// Give the folders that were made their permission bits.
fn closed(places: &Places<'_>) -> Result<(), SnapshotError> {
    match &places.close_folders()[..] {
        [] => Ok(()),
        open => Err(SnapshotError::Files(format!(
            "the permission bits of {} could not be set",
            names(open)
        ))),
    }
}

/// Take `steps` one after another and stop at the first that fails, which changed nothing. Those that
/// changed something are added to `done`.
async fn carry_out(
    store: &Store,
    steps: &[Change],
    places: &mut Places<'_>,
    done: &mut Vec<Change>,
) -> Result<(), SnapshotError> {
    // All of it is read before the first write.
    let mut contents = contents_for(store, steps).await?;
    for step in steps {
        if places.take(step, &mut contents)? {
            done.push(step.clone());
        }
        if step.new.is_none() {
            disk::remove_empty_folders(store.project(), &step.path);
        }
        // Many files take a while, and the dashboard has more to do.
        tokio::task::yield_now().await;
    }
    closed(places)
}

async fn contents_for(store: &Store, steps: &[Change]) -> Result<Contents, SnapshotError> {
    let new = steps.iter().filter_map(|step| step.new.as_ref());
    store.contents(new.map(|new| new.id.as_str())).await
}

/// Bring the files that a stopped plan wrote or removed, the steps it had `done`, back to how they were
/// before it. One that is not as the plan left it holds the work of somebody else, on no checkpoint, and
/// stays.
pub(super) async fn put_back(store: &Store, done: &[Change], places: &mut Places<'_>) -> NotBack {
    let back: Vec<Change> = done
        .iter()
        .rev()
        .map(|step| Change {
            path: step.path.clone(),
            old: step.new.clone(),
            new: step.old.clone(),
            seen: None,
        })
        .collect();
    let mut left = NotBack::default();
    match contents_for(store, &back).await {
        Ok(mut contents) => {
            for step in back {
                // One that fails does not keep the others from coming back.
                if let Err(error) = places.take(&step, &mut contents) {
                    tracing::warn!(%error, "a file of a stopped rewind could not be put back");
                    left.0.push(step.path);
                    left.1.extend(
                        Some(error).filter(|error| matches!(error, SnapshotError::SetAside { .. })),
                    );
                }
            }
        }
        Err(error) => {
            tracing::warn!(%error, "the files of a stopped rewind could not be put back");
            left.0 = back.into_iter().map(|step| step.path).collect();
        }
    }
    places.remove_made();
    left.0.extend(places.close_folders());
    left
}
