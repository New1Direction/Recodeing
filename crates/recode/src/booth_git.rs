//! The booth's guard on git's own files.
//!
//! A command in the booth may write inside `.git`, so that it can commit, branch, stash and tag.
//! What it may not change is what git runs or follows on a later git command. Where the booth
//! can keep a path read-only inside the writable project (macOS), a rule that goes by name
//! applies in every place a command may write, the temp folder included:
//!
//! - nothing named `.git` can be made or changed. A repository has hooks and settings of its
//!   own, and once it is listed in the project's index a plain `git status` looks inside it and
//!   runs them. The temp folder is covered because a repository built there could be moved into
//!   the project whole;
//! - in a folder of that name, `config`, `config.worktree`, `commondir`, `hooks`, and `modules`
//!   (the repositories of submodules) cannot be made or changed;
//! - nor can `worktrees`, an entry under it, or that entry's `commondir` and settings.
//!
//! A command may remove any of these, so that it can delete a build folder that holds a
//! repository: taking one away gives it nothing, because it cannot put another in its place.
//! The project's own are listed here as protected paths as well, which keeps them from being
//! removed. Where the booth cannot keep a path read-only (Linux), nothing of this is protected
//! and the run says so.
//!
//! `booth.protect_git_dir` keeps the whole of `.git` read-only as well. It is off by default:
//! with it on, no command in the booth can commit. A settings file that turns it on where the
//! booth cannot keep it stops the run before anything runs, instead of every command in the
//! repository being refused.
//!
//! Limits: a command can still delete or damage the rest of `.git` (commits, branches, the
//! index), as it can the project's files, and can leave an operation half done there (a rebase
//! whose next step runs a command). It can lay out a repository that has no `.git` folder (a
//! bare one), or change one that is already in the project; git uses that when run from inside
//! it, or when something is pushed to it. The same holds for a repository whose git folder was
//! put under another name inside the project (`--separate-git-dir`). A command that needs what
//! is kept (`git config`, `git remote add`, `git init` or `git clone` in the project or the
//! temp folder, a branch's upstream, a submodule, a worktree, a commit inside a submodule) has
//! to ask to run outside the booth. In a project that is a linked worktree, `.git` is a pointer
//! file: it stays read-only, and the repository it points to is outside the project, where the
//! booth lets nothing be written, so a command there cannot commit. A volume that ignores more
//! than letter case in names (HFS+) is not allowed for.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use recode_core::booth_platform::can_keep_git_read_only;
use recode_core::config::{BoothSettings, Settings};
use recode_tools::{EnvAllow, ExecutionOptions};

/// Inside the project's `.git`: what runs code on a later git command (`hooks`, and the commands
/// that `config` names), what sends git elsewhere for both (`commondir`), and the repositories
/// of submodules (`modules`). The rule by name keeps them from being made or changed; listing
/// them keeps them from being removed as well.
const CODE_PATHS: [&str; 5] = ["config", "config.worktree", "hooks", "commondir", "modules"];
/// The gate category that guards the same files. Lifting it in `gate.unguarded_files` lifts
/// this guard too.
const GATE_CATEGORY: &str = "git_internals";
/// In a linked worktree's entry under `.git/worktrees`: where that worktree's git finds its
/// hooks and settings (`commondir`), and the settings it keeps for itself.
const WORKTREE_PATHS: [&str; 2] = ["commondir", "config.worktree"];
/// Most linked worktrees looked at. Past this, `.git/worktrees` is kept read-only whole.
const MAX_WORKTREES: usize = 16;

/// What the booth keeps from commands for a run in `root`.
#[derive(Debug, Default, PartialEq, Eq)]
struct Guard {
    /// Paths kept read-only.
    paths: Vec<PathBuf>,
    /// Let nothing named `.git`, nor git's code paths in one, be made or changed wherever a
    /// command may write (see the module's top).
    names: bool,
}

/// Command options that carry this run's guard on git and the variables a person named: the base of a struct
/// update, so that a caller cannot set one half of the guard and forget the other.
pub(crate) fn guarded(root: &Path, settings: &Settings) -> ExecutionOptions {
    let unguarded = settings
        .gate
        .unguarded_files
        .iter()
        .any(|entry| entry == GATE_CATEGORY);
    let guard = guard_where(
        root,
        settings.booth.protect_git_dir,
        unguarded,
        can_keep_git_read_only(),
    );
    ExecutionOptions {
        protected_paths: guard.paths,
        git_guard: guard.names,
        // Checked when the run began (`permissions::env_allow`).
        env_allow: EnvAllow::new(&settings.booth.env_allow).unwrap_or_default(),
        ..ExecutionOptions::default()
    }
}

fn guard_where(root: &Path, whole: bool, unguarded: bool, can_keep: bool) -> Guard {
    let git = root.join(".git");
    let names = can_keep && (whole || !unguarded);
    let paths = match std::fs::symlink_metadata(&git) {
        // No repository yet: the rule by name keeps a command from being the one to start it.
        Err(_) => Vec::new(),
        Ok(_) if whole => vec![git],
        Ok(_) if !can_keep => Vec::new(),
        // A pointer file, in a linked worktree or a submodule, or a link to a folder elsewhere:
        // the launcher follows a link, so the folder it leads to stays read-only whole.
        Ok(kind) if !kind.is_dir() => vec![git],
        Ok(_) if unguarded => Vec::new(),
        Ok(_) => CODE_PATHS
            .iter()
            .map(|name| git.join(name))
            .chain(worktree_paths(&git.join("worktrees")))
            .collect(),
    };
    Guard { paths, names }
}

/// The pointer and settings of every linked worktree's entry under `worktrees`, so that the
/// folders above them cannot be moved aside and replaced. Nothing where there is no such
/// folder. A folder that cannot be read through, holds a link, or holds more than
/// [`MAX_WORKTREES`] entries is kept read-only whole.
fn worktree_paths(worktrees: &Path) -> Vec<PathBuf> {
    if std::fs::symlink_metadata(worktrees).is_err() {
        return Vec::new();
    }
    let whole = || vec![worktrees.to_path_buf()];
    let Ok(listing) = std::fs::read_dir(worktrees) else {
        return whole();
    };
    let mut entries = Vec::new();
    for entry in listing {
        let Ok(entry) = entry else {
            return whole();
        };
        let Ok(kind) = entry.file_type() else {
            return whole();
        };
        if kind.is_symlink() || (kind.is_dir() && entries.len() == MAX_WORKTREES) {
            return whole();
        }
        if kind.is_dir() {
            entries.push(entry.path());
        }
    }
    entries
        .iter()
        .flat_map(|entry| WORKTREE_PATHS.iter().map(move |name| entry.join(name)))
        .collect()
}

/// Stop a run whose settings ask the booth to keep `.git` read-only where it cannot. Otherwise
/// `--booth required` would refuse every command in the repository, and `--booth auto` would
/// run every one of them with no sandbox, because of a setting meant to restrict them.
pub(crate) fn check(booth_on: bool, booth: &BoothSettings, root: &Path) -> Result<()> {
    let has_git = root.join(".git").exists();
    if unkeepable(
        booth_on,
        booth.protect_git_dir,
        has_git,
        can_keep_git_read_only(),
    ) {
        bail!(
            "booth.protect_git_dir is on, and the booth on this machine cannot keep .git \
             read-only inside the project: Landlock can only grant access, not take a folder back \
             out of a writable one. Nothing ran. Set booth.protect_git_dir to false in your \
             settings file, or run with --booth off."
        );
    }
    Ok(())
}

/// At the start of a run in a git repository whose booth cannot keep any of `.git` read-only.
pub(crate) fn notice(booth_on: bool, booth: &BoothSettings, root: &Path) -> Option<String> {
    let has_git = root.join(".git").exists();
    unprotected(
        booth_on,
        booth.protect_git_dir,
        has_git,
        can_keep_git_read_only(),
    )
    .then(|| {
        ".git is not protected: the booth on this machine cannot keep a path read-only inside \
         the project, so commands can change git's hooks and settings"
            .to_string()
    })
}

fn unkeepable(booth_on: bool, protect: bool, has_git: bool, can_keep: bool) -> bool {
    booth_on && protect && has_git && !can_keep
}

fn unprotected(booth_on: bool, protect: bool, has_git: bool, can_keep: bool) -> bool {
    booth_on && !protect && has_git && !can_keep
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn repository() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join(".git");
        fs::create_dir(&git).unwrap();
        (dir, git)
    }

    fn by_name() -> Guard {
        Guard {
            paths: Vec::new(),
            names: true,
        }
    }

    #[test]
    fn only_a_guard_the_booth_cannot_keep_stops_the_run() {
        assert!(unkeepable(true, true, true, false));
        assert!(!unkeepable(true, true, true, true));
        assert!(!unkeepable(true, false, true, false));
        assert!(!unkeepable(false, true, true, false));
        assert!(!unkeepable(true, true, false, false));
    }

    #[test]
    fn the_notice_is_for_an_unprotected_git_the_booth_cannot_protect() {
        assert!(unprotected(true, false, true, false));
        assert!(!unprotected(true, false, true, true));
        assert!(!unprotected(true, true, true, false));
        assert!(!unprotected(false, false, true, false));
        assert!(!unprotected(true, false, false, false));
    }

    #[test]
    fn the_projects_own_hooks_and_settings_are_kept_and_the_rest_of_git_is_left_to_write() {
        let (dir, git) = repository();

        let guard = guard_where(dir.path(), false, false, true);

        assert!(guard.names);
        let kept: Vec<PathBuf> = CODE_PATHS.iter().map(|name| git.join(name)).collect();
        assert_eq!(guard.paths, kept);
        assert!(!guard.paths.contains(&git.join("index")));
    }

    #[test]
    fn a_folder_that_is_not_a_repository_cannot_be_made_one() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(guard_where(dir.path(), false, false, true), by_name());
        assert_eq!(guard_where(dir.path(), true, false, true), by_name());
    }

    #[test]
    fn the_setting_keeps_the_whole_of_git_read_only_as_well() {
        let (dir, git) = repository();
        let whole = Guard {
            paths: vec![git],
            names: true,
        };
        assert_eq!(guard_where(dir.path(), true, false, true), whole);
        assert_eq!(guard_where(dir.path(), true, true, true), whole);
    }

    #[test]
    fn where_the_booth_cannot_keep_a_path_nothing_is_asked_of_it() {
        let (dir, _git) = repository();
        assert_eq!(
            guard_where(dir.path(), false, false, false),
            Guard::default()
        );
    }

    #[test]
    fn lifting_the_gates_guard_on_git_files_lifts_the_booths() {
        let (dir, _git) = repository();
        assert_eq!(guard_where(dir.path(), false, true, true), Guard::default());

        let mut lifted = Settings::default();
        lifted.gate.unguarded_files = vec![GATE_CATEGORY.to_string()];
        if can_keep_git_read_only() {
            assert!(!guarded(dir.path(), &lifted).git_guard);
            assert!(guarded(dir.path(), &Settings::default()).git_guard);
        }
    }

    #[test]
    fn a_pointer_file_stays_read_only_even_with_the_guard_lifted() {
        let dir = tempfile::tempdir().unwrap();
        let pointer = dir.path().join(".git");
        fs::write(&pointer, "gitdir: /elsewhere/.git/worktrees/w\n").unwrap();
        let whole = [pointer];
        assert_eq!(guard_where(dir.path(), false, false, true).paths, whole);
        assert_eq!(guard_where(dir.path(), false, true, true).paths, whole);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_git_folder_elsewhere_is_kept_whole() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("real")).unwrap();
        let link = dir.path().join(".git");
        std::os::unix::fs::symlink("real", &link).unwrap();
        assert_eq!(guard_where(dir.path(), false, false, true).paths, [link]);
    }

    #[test]
    fn each_linked_worktree_keeps_its_pointer_and_settings() {
        let (dir, git) = repository();
        let entry = git.join("worktrees/feature");
        fs::create_dir_all(&entry).unwrap();
        fs::write(git.join("worktrees/a-file"), "").unwrap();

        let guard = guard_where(dir.path(), false, false, true);

        assert!(guard.names);
        assert_eq!(
            guard.paths[CODE_PATHS.len()..],
            [entry.join("commondir"), entry.join("config.worktree")]
        );
    }

    #[test]
    fn too_many_worktrees_keep_the_whole_folder_read_only() {
        let (dir, git) = repository();
        let worktrees = git.join("worktrees");
        for index in 0..=MAX_WORKTREES {
            fs::create_dir_all(worktrees.join(format!("w{index}"))).unwrap();
        }
        assert_eq!(
            guard_where(dir.path(), false, false, true).paths[CODE_PATHS.len()..],
            [worktrees]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_worktree_entry_that_is_a_link_keeps_the_whole_folder_read_only() {
        let (dir, git) = repository();
        let worktrees = git.join("worktrees");
        fs::create_dir_all(worktrees.join("real")).unwrap();
        std::os::unix::fs::symlink("real", worktrees.join("linked")).unwrap();
        assert_eq!(
            guard_where(dir.path(), false, false, true).paths[CODE_PATHS.len()..],
            [worktrees]
        );
    }
}
