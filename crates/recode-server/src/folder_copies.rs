//! [`recode_tools::folder_copies`] for the tasks of the dashboard: the same, without holding a thread that others need.

use crate::Shared;
use crate::worktree_commit::aside;
use recode_ext::turn_undo::TurnUndoGuard;
use recode_tools::folder_copies;
pub(crate) use recode_tools::folder_copies::{Start, begin, name_of_place, tidy};
use std::path::{Path, PathBuf};

/// Why there can be no copies of a folder.
pub(crate) use recode_tools::folder_copies::CopyError;

/// Gets `project` ready to be copied, or to take over what was done in a copy.
pub(crate) async fn ready(state: &Shared, project: &Path) -> Result<Start, CopyError> {
    let data = state.resolve_dirs().map(|dirs| dirs.data);
    let (project, home) = (project.to_path_buf(), state.home_folder());
    aside(move || folder_copies::ready(&project, data.as_deref(), home.as_deref())).await
}

/// To be asked right before `branch` is merged into the folder that `start` is of. The answer goes to [`entered`].
pub(crate) async fn before_merge(
    state: &Shared,
    project: &Path,
    start: &Start,
    branch: &str,
) -> Result<Option<TurnUndoGuard>, CopyError> {
    let data = state.resolve_dirs().map(|dirs| dirs.data);
    let (project, branch) = (project.to_path_buf(), branch.to_owned());
    let start = Start {
        kept: start.kept.clone(),
        note: None,
    };
    aside(move || folder_copies::before_merge(&project, data.as_deref(), &start, &branch)).await
}

/// How `files` of a folder without a repository are now, for who makes sure that no turn is at work and writes them.
pub(crate) async fn before_writing(
    state: &Shared,
    project: &Path,
    label: &'static str,
    files: Vec<PathBuf>,
) -> Option<TurnUndoGuard> {
    let data = state.resolve_dirs().map(|dirs| dirs.data);
    let project = project.to_path_buf();
    let looking = move || folder_copies::before_writing(&project, data.as_deref(), label, &files);
    tokio::task::spawn_blocking(looking).await.ok().flatten()
}

/// Enters what became of the files in the list of changes.
pub(crate) async fn entered(before: Option<TurnUndoGuard>) {
    // It is entered when it is dropped. That reads the files, so not on a thread that others need.
    let _ = tokio::task::spawn_blocking(move || drop(before)).await;
}
