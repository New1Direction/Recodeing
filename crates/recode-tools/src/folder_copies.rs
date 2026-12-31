//! Copies of a folder that has no repository, one for each agent that works beside others.
//!
//! **They are switched off for now** ([`IS_ON`]): [`ready`] refuses, before a copy is made and before a result comes into
//! the folder. One agent at a time works in such a folder itself.
//!
//! They are worktrees, as in any project, of a repository that Recodeing keeps in its own data folder
//! ([`recode_tape::checkout::private`]). [`ready`] puts the folder as it is now into that repository. This goes before
//! every new copy, and before the result of one comes into the folder, so what the person changed meanwhile is a part of
//! both. [`before_merge`] keeps how the files were, so that the list of changes shows a result and it can be undone.
//!
//! # Limits
//!
//! - A folder that is larger than [`folder_files`] lists has no copies, nor has a home folder. One agent at a time works in
//!   such a folder itself.
//! - Files over 8 MB, and those whose names say that they hold keys or passwords, are in no copy. A note says how many.
//! - The history of a repository inside the folder is in no copy. Its files are.
//! - The copies of threads are below `.recode/worktrees` in the folder until they are merged or removed.
//! - It takes the program Git on this computer.

use recode_core::Coded;
use recode_core::paths::sensitive_project_path;
use recode_ext::folder_files::{self, FolderError, MADE_AGAIN};
use recode_ext::home_folder;
use recode_ext::turn_undo::{Look, TurnUndoGuard};
use recode_tape::checkout::{self, private};
use std::path::{Path, PathBuf};

/// Where the repositories are, in Recodeing's folder for its data.
const KEPT_IN: &str = "copies";
/// Where the copies of threads are, in the folder itself.
const IN_PROJECT: &str = ".recode/worktrees";

/// Whether a folder without a repository can be copied. Before it can, a result has to come into the folder in another way
/// than by a merge. Git would take a file of the person's away that a `.gitignore` names since the copies were made, and
/// not keep who may read a file.
const IS_ON: bool = false;

/// Why there can be no copies of a folder.
#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    #[error("agents get a copy of their own only in a project with Git for now, and {0}")]
    NotYet(&'static str),
    #[error("agents cannot get copies of this folder, because {0}")]
    Folder(#[from] FolderError),
    #[error(
        "agents cannot get copies of this folder, because this computer lacks the program that makes them"
    )]
    NoProgram,
    #[error("agents cannot get copies of this folder, because Recodeing has no data folder")]
    NoDataFolder,
    #[error("a copy of this folder could not be made: {0}")]
    Failed(String),
    #[error("Git cannot tell what the agent changed: {0}")]
    Unknown(String),
}

impl Coded for CopyError {
    fn code(&self) -> &'static str {
        match self {
            Self::NotYet(_) => "copies_need_git",
            Self::Folder(why) => why.code(),
            Self::NoProgram => "no_program",
            Self::NoDataFolder => "no_data_folder",
            Self::Failed(_) => "copy_failed",
            Self::Unknown(_) => "changes_unknown",
        }
    }
}

impl From<String> for CopyError {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

/// What the copies of a project start from.
#[derive(Debug, Default)]
pub struct Start {
    /// The commit with the folder as it is now. `None` in a project with a repository of its own.
    pub kept: Option<String>,
    /// What is in no copy, in words for the person.
    pub note: Option<String>,
}

/// From now on the copies made before are known. `data` is Recodeing's folder for its data.
pub fn begin(data: &Path) {
    private::keep_in(&data.join(KEPT_IN));
}

/// Whether Recodeing keeps the repository of `project`.
pub fn is_kept(project: &Path) -> bool {
    private::is_kept(project)
}

/// Gets `project` ready to be copied, or to take over what was done in a copy. A project with a repository of its own is
/// left as it is. `home` is the person's home folder.
///
/// # Errors
///
/// Why there can be no copies. Nothing was changed.
pub fn ready(project: &Path, data: Option<&Path>, home: Option<&Path>) -> Result<Start, CopyError> {
    ready_when(IS_ON, project, data, home)
}

fn ready_when(
    is_on: bool,
    project: &Path,
    data: Option<&Path>,
    home: Option<&Path>,
) -> Result<Start, CopyError> {
    let above = match checkout::is_in_repository(project) {
        true if is_in_a_commit(project) => {
            private::give_way(project);
            return Ok(Start::default());
        }
        true => private::Above::WithoutIt,
        false => private::Above::Nothing,
    };
    if !is_on {
        // Said first, so that nobody makes a repository of a home folder for this.
        if home_folder::wide(project, home).is_some() {
            return Err(FolderError::Home.into());
        }
        return Err(CopyError::NotYet(match above {
            private::Above::WithoutIt => "nothing in this folder is committed yet",
            private::Above::Nothing => "this folder has none",
        }));
    }
    let data = data.ok_or(CopyError::NoDataFolder)?;
    let found = folder_files::list(project, home)?;
    if !checkout::is_git_there() {
        return Err(CopyError::NoProgram);
    }
    let count = found.files.len();
    let mut files = found.files;
    files.retain(|file| !sensitive_project_path(file));
    let commit = private::save(project, &data.join(KEPT_IN), &files, &MADE_AGAIN, above);
    let commit = commit.map_err(|why| CopyError::Failed(why.to_string()))?;
    Ok(Start {
        kept: Some(commit),
        note: left_out(
            found.too_large.len(),
            count - files.len(),
            found.closed.len(),
        ),
    })
}

/// Whether a worktree of the repository that `project` is in has the files of `project`. One with a `.git` of its own is
/// never taken for a plain folder, whatever state that is in.
fn is_in_a_commit(project: &Path) -> bool {
    let has_own = project.join(".git").symlink_metadata().is_ok();
    // Not `checkout::git`: that asks the repository which Recodeing keeps, when there is one.
    let asked = || {
        let mut git = checkout::git_command();
        git.args(["rev-parse", "--verify", "--quiet", "HEAD:./"]);
        git.current_dir(project).output()
    };
    has_own || asked().is_ok_and(|answer| answer.status.success())
}

fn left_out(too_large: usize, keys: usize, closed: usize) -> Option<String> {
    let counted = |count: usize, one: &str, more: &str| {
        let name = if count == 1 { one } else { more };
        (count > 0).then(|| format!("{count} {name}"))
    };
    let left: Vec<String> = [
        counted(too_large, "file over 8 MB", "files over 8 MB"),
        counted(
            keys,
            "file with a name for keys or passwords",
            "files with names for keys or passwords",
        ),
        counted(
            closed,
            "folder that cannot be read",
            "folders that cannot be read",
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!left.is_empty()).then(|| format!("Not in the copy: {}.", left.join(", ")))
}

/// What a result came into, for the person: the folder where Recodeing keeps the repository, or else the branch.
pub fn name_of_place(project: &Path, branch: String) -> String {
    let folder = project.file_name().filter(|_| is_kept(project));
    folder.map_or(branch, |name| name.to_string_lossy().into_owned())
}

/// To be asked right before `branch` is merged into the folder that `start` is of. When the answer is dropped, after the
/// merge, what became of the files is entered in the list of changes. `None` in a project with a repository of its own:
/// that has the merge.
///
/// # Errors
///
/// Why Git cannot tell what `branch` changes.
pub fn before_merge(
    project: &Path,
    data: Option<&Path>,
    start: &Start,
    branch: &str,
) -> Result<Option<TurnUndoGuard>, CopyError> {
    let (Some(data), Some(_)) = (data, &start.kept) else {
        return Ok(None);
    };
    let since = format!("HEAD...{branch}");
    let changed = ["diff", "--name-only", "--no-renames", "-z", &since];
    let changed = checkout::git(project, &changed).map_err(CopyError::Unknown)?;
    let (undo, label) = (data.join("undo"), "The work of an agent");
    let mut guard = TurnUndoGuard::capture_by(project, &undo, label, Look::NamedFiles);
    for file in changed.split('\0').filter(|file| !file.is_empty()) {
        guard.capture_before_edit(file);
    }
    Ok(Some(guard))
}

/// How `files` of `project` are now, for who makes sure that no turn is at work and writes them. As with
/// [`before_merge`], what became of them is entered when the answer is dropped. `None` in a project with a repository:
/// there the changes are what Git says.
pub fn before_writing(
    project: &Path,
    data: Option<&Path>,
    label: &str,
    files: &[PathBuf],
) -> Option<TurnUndoGuard> {
    let undo = data?.join("undo");
    let is_plain = is_kept(project) || !checkout::is_in_repository(project);
    is_plain.then(|| TurnUndoGuard::of_files(project, &undo, label, files))
}

/// Takes away the folders that copies were in, once the last one is gone. In a project with a repository they stay.
pub fn tidy(project: &Path) {
    if is_kept(project) {
        let folders = Path::new(IN_PROJECT).ancestors();
        for folder in folders.filter(|part| !part.as_os_str().is_empty()) {
            // One with something in it stays.
            let _ = std::fs::remove_dir(project.join(folder));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_in_no_copy_is_counted() {
        assert_eq!(left_out(0, 0, 0), None);
        assert_eq!(
            left_out(2, 1, 0).as_deref(),
            Some("Not in the copy: 2 files over 8 MB, 1 file with a name for keys or passwords.")
        );
    }

    /// Also where there are copies from before: nothing of them comes into the folder.
    #[test]
    fn there_are_no_copies_of_a_folder_without_git_for_now() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, data) = (dir.path().join("notes"), dir.path().join("data"));
        write(&folder, "a.txt");
        for has_copies in [false, true] {
            assert_eq!(is_kept(&folder), has_copies);
            let refused = ready(&folder, Some(&data), None).unwrap_err();
            assert_eq!(refused.code(), "copies_need_git");
            let said = refused.to_string();
            assert!(said.ends_with("and this folder has none"), "{said}");
            assert_eq!(data.join(KEPT_IN).exists(), has_copies);
            ready_when(true, &folder, Some(&data), None).unwrap();
        }

        assert!(matches!(
            ready(&folder, Some(&data), Some(&folder)),
            Err(CopyError::Folder(FolderError::Home))
        ));

        let top = dir.path().join("top");
        write(&top, "notes/a.txt");
        checkout::git(&top, &["--git-dir=.git", "init", "-q"]).unwrap();
        let refused = ready(&top.join("notes"), Some(&data), None).unwrap_err();
        let said = refused.to_string();
        assert!(
            said.ends_with("and nothing in this folder is committed yet"),
            "{said}"
        );
        assert!(ready(&top, Some(&data), None).unwrap().kept.is_none());
    }

    #[test]
    fn no_reason_asks_for_a_repository() {
        for why in [
            CopyError::Folder(FolderError::Home),
            CopyError::Folder(FolderError::TooMany),
            CopyError::NoProgram,
            CopyError::NoDataFolder,
        ] {
            let said = why.to_string();
            assert!(!said.to_lowercase().contains("git"), "{said}");
            assert!(!why.code().is_empty());
        }
    }

    fn write(root: &Path, file: &str) {
        let file = root.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "x\n").unwrap();
    }

    fn in_commit(folder: &Path, commit: &str) -> Vec<String> {
        let list = ["ls-tree", "-r", "--name-only", commit];
        let names = checkout::git(folder, &list).unwrap();
        names.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_copy_has_the_files_of_the_folder_without_keys() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, data) = (dir.path().join("notes"), dir.path().join("data"));
        for file in ["a.txt", ".env", "node_modules/x.js", "inner/b.txt"] {
            write(&folder, file);
        }
        let ready = |home| ready_when(true, &folder, Some(&data), home);
        let start = ready(None).unwrap();
        let commit = start.kept.unwrap();
        assert_eq!(in_commit(&folder, &commit), ["a.txt", "inner/b.txt"]);
        let note = "Not in the copy: 1 file with a name for keys or passwords.";
        assert_eq!(start.note.as_deref(), Some(note));
        assert!(is_kept(&folder) && !folder.join(".git").exists());
        assert_eq!(name_of_place(&folder, "main".to_owned()), "notes");
        assert!(matches!(
            ready(Some(&folder)),
            Err(CopyError::Folder(FolderError::Home))
        ));
    }

    /// `web` is in a repository that has it, `notes` in the same one, which does not know it.
    #[test]
    fn a_folder_in_a_repository_is_copied_with_it_only_when_that_has_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let (top, data) = (dir.path().join("top"), dir.path().join("data"));
        let ready = |project: &Path| ready_when(true, project, Some(&data), None);
        write(&top, "web/a.txt");
        checkout::git(&top, &["--git-dir=.git", "init", "-q"]).unwrap();
        let web = ready(&top.join("web")).unwrap();
        assert!(web.kept.is_some(), "the one above has no commit yet");

        checkout::git(&top, &["add", "web"]).unwrap();
        let commit = ["commit", "-qm", "Web"];
        checkout::git(&top, &[checkout::OWN_NAME, &commit[..]].concat()).unwrap();
        write(&top, "notes/b.txt");
        let web = ready(&top.join("web")).unwrap();
        assert!(web.kept.is_none() && !is_kept(&top.join("web")));
        let notes = ready(&top.join("notes")).unwrap();
        assert_eq!(
            in_commit(&top.join("notes"), &notes.kept.unwrap()),
            ["b.txt"]
        );
        assert!(ready(&top).unwrap().kept.is_none());
    }
}
