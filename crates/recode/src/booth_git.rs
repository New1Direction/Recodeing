//! The booth's guard on `<project>/.git`.
//!
//! A command in the booth may write inside `.git`, so that it can commit, branch, stash and tag.
//! What it may not change is the part of `.git` that runs code on a later git command, or sends
//! git to another folder for its settings and hooks: in `.git` itself, in each submodule's folder
//! under `.git/modules`, and in each linked worktree's entry under `.git/worktrees`. Where the booth can keep a path read-only
//! inside the writable project (macOS), that part stays read-only. Where it cannot (Linux),
//! nothing in `.git` is protected and the run says so.
//!
//! `booth.protect_git_dir` keeps the whole of `.git` read-only instead. It is off by default:
//! with it on, no command in the booth can commit. A settings file that turns it on where the
//! booth cannot keep it stops the run before anything runs, instead of every command in the
//! repository being refused.
//!
//! Limits: a command can still delete or damage the rest of `.git` (commits, branches, the
//! index), as it can the project's files, and can leave an operation half done there (a rebase
//! whose next step runs a command). A submodule folder or worktree entry made after the run
//! started is not covered. In a project that is a linked worktree, `.git` is a pointer file: it stays
//! read-only, and the repository it points to is outside the project, where the booth lets
//! nothing be written, so a command there cannot commit.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use recode_core::booth_platform::can_keep_git_read_only;
use recode_core::config::{BoothSettings, Settings};

/// Inside a git folder, what runs code on a later git command (`hooks`, and the commands that
/// `config` names) or sends git elsewhere for both (`commondir`).
const CODE_PATHS: [&str; 4] = ["config", "config.worktree", "hooks", "commondir"];
/// The gate category that guards the same files. Lifting it in `gate.unguarded_files` lifts
/// this guard too.
const GATE_CATEGORY: &str = "git_internals";
/// Most submodule folders looked for. Past this, `.git/modules` is kept read-only whole, to
/// stay well inside the sandbox profile's size limit.
const MAX_MODULES: usize = 16;
/// How far below `.git/modules` a submodule's folder may sit: its name may hold slashes.
const MODULE_DEPTH: usize = 4;
/// In a linked worktree's entry under `.git/worktrees`: where that worktree's git finds its
/// hooks and settings (`commondir`), and the settings it keeps for itself.
const WORKTREE_PATHS: [&str; 2] = ["commondir", "config.worktree"];
/// Most linked worktrees looked at. Past this, `.git/worktrees` is kept read-only whole.
const MAX_WORKTREES: usize = 16;

/// The paths the booth keeps read-only for a run in `root`.
pub(crate) fn protected_paths(root: &Path, settings: &Settings) -> Vec<PathBuf> {
    let unguarded = settings
        .gate
        .unguarded_files
        .iter()
        .any(|entry| entry == GATE_CATEGORY);
    protected_where(
        root,
        settings.booth.protect_git_dir,
        unguarded,
        can_keep_git_read_only(),
    )
}

fn protected_where(root: &Path, whole: bool, unguarded: bool, can_keep: bool) -> Vec<PathBuf> {
    let git = root.join(".git");
    let Ok(kind) = std::fs::symlink_metadata(&git) else {
        return Vec::new();
    };
    if whole {
        return vec![git];
    }
    if !can_keep {
        return Vec::new();
    }
    if !kind.is_dir() {
        // A pointer file, in a linked worktree or a submodule: rewriting it would send git to
        // a repository of the command's choosing.
        return vec![git];
    }
    if unguarded {
        return Vec::new();
    }
    let mut paths = code_paths(&git);
    paths.extend(module_paths(&git.join("modules")));
    paths.extend(worktree_paths(&git.join("worktrees")));
    paths
}

fn code_paths(git_dir: &Path) -> Vec<PathBuf> {
    CODE_PATHS.iter().map(|name| git_dir.join(name)).collect()
}

/// The code paths of every submodule folder under `modules`. A `modules` folder that does not
/// exist is itself protected, so a command cannot make one and fill it.
fn module_paths(modules: &Path) -> Vec<PathBuf> {
    if !modules.is_dir() || std::fs::read_dir(modules).is_err() {
        return vec![modules.to_path_buf()];
    }
    let mut found = Vec::new();
    find_modules(modules, MODULE_DEPTH, &mut found);
    if found.len() > MAX_MODULES {
        return vec![modules.to_path_buf()];
    }
    let mut paths = Vec::new();
    for module in found {
        paths.extend(code_paths(&module));
        let inner = module.join("modules");
        if !inner.is_dir() {
            paths.push(inner);
        }
    }
    paths
}

/// The pointer and settings of every linked worktree's entry under `worktrees`. Nothing where
/// there is no such folder: a command may add a worktree, and an entry it makes belongs to a
/// worktree nobody else uses. A folder that cannot be listed is kept read-only whole.
fn worktree_paths(worktrees: &Path) -> Vec<PathBuf> {
    if !worktrees.is_dir() {
        return Vec::new();
    }
    let Ok(listing) = std::fs::read_dir(worktrees) else {
        return vec![worktrees.to_path_buf()];
    };
    let entries: Vec<PathBuf> = listing
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .take(MAX_WORKTREES + 1)
        .collect();
    if entries.len() > MAX_WORKTREES {
        return vec![worktrees.to_path_buf()];
    }
    entries
        .iter()
        .flat_map(|entry| WORKTREE_PATHS.iter().map(move |name| entry.join(name)))
        .collect()
}

/// Collect the git folders below `dir`: a folder with a `HEAD` is one, and may hold submodules
/// of its own. Stops once there are more than [`MAX_MODULES`].
fn find_modules(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if found.len() > MAX_MODULES {
            return;
        }
        let path = entry.path();
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !is_dir {
            continue;
        }
        if path.join("HEAD").is_file() {
            find_modules(&path.join("modules"), MODULE_DEPTH, found);
            found.push(path);
        } else if depth > 1 {
            find_modules(&path, depth - 1, found);
        }
    }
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

    fn module(at: &Path) {
        fs::create_dir_all(at).unwrap();
        fs::write(at.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    }

    #[test]
    fn only_a_guard_the_booth_cannot_keep_stops_the_run() {
        assert!(unkeepable(true, true, true, false));
        assert!(!unkeepable(true, true, true, true), "the booth can keep it");
        assert!(!unkeepable(true, false, true, false), "the guard is off");
        assert!(!unkeepable(true, true, false, false), "no .git to keep");
        assert!(!unkeepable(false, true, true, false), "the booth is off");
    }

    #[test]
    fn the_notice_is_for_an_unprotected_git_the_booth_cannot_protect() {
        assert!(unprotected(true, false, true, false));
        assert!(
            !unprotected(true, false, true, true),
            "the booth protects git's hooks and settings"
        );
        assert!(
            !unprotected(true, true, true, false),
            "the run stops instead"
        );
        assert!(!unprotected(true, false, false, false), "no .git");
        assert!(!unprotected(false, false, true, false), "the booth is off");
    }

    #[test]
    fn a_folder_that_is_not_a_repository_has_nothing_to_protect() {
        let dir = tempfile::tempdir().unwrap();
        assert!(protected_where(dir.path(), false, false, true).is_empty());
        assert!(protected_where(dir.path(), true, false, true).is_empty());
    }

    #[test]
    fn a_command_may_write_in_git_but_not_its_hooks_settings_or_pointers() {
        let (dir, git) = repository();
        assert_eq!(
            protected_where(dir.path(), false, false, true),
            [
                git.join("config"),
                git.join("config.worktree"),
                git.join("hooks"),
                git.join("commondir"),
                git.join("modules"),
            ],
            "the rest of .git stays writable, so a command can commit"
        );
    }

    #[test]
    fn the_setting_keeps_the_whole_of_git_read_only() {
        let (dir, git) = repository();
        assert_eq!(protected_where(dir.path(), true, false, true), [git]);
    }

    #[test]
    fn where_the_booth_cannot_keep_a_path_nothing_is_asked_of_it() {
        let (dir, _git) = repository();
        assert!(protected_where(dir.path(), false, false, false).is_empty());
    }

    #[test]
    fn lifting_the_gates_guard_on_git_files_lifts_the_booths() {
        let (dir, _git) = repository();
        assert!(protected_where(dir.path(), false, true, true).is_empty());
        let mut lifted = Settings::default();
        lifted.gate.unguarded_files = vec![GATE_CATEGORY.to_string()];
        if can_keep_git_read_only() {
            assert!(protected_paths(dir.path(), &lifted).is_empty());
            assert!(!protected_paths(dir.path(), &Settings::default()).is_empty());
        }
    }

    #[test]
    fn a_pointer_file_stays_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let pointer = dir.path().join(".git");
        fs::write(&pointer, "gitdir: /elsewhere/.git/worktrees/w\n").unwrap();
        assert_eq!(
            protected_where(dir.path(), false, false, true),
            [pointer.clone()]
        );
        assert_eq!(
            protected_where(dir.path(), false, true, true),
            [pointer],
            "lifting the guard on hooks does not let a command point git elsewhere"
        );
    }

    #[test]
    fn each_submodule_keeps_its_own_hooks_and_settings() {
        let (dir, git) = repository();
        let lib = git.join("modules/vendor/lib");
        module(&lib);
        let inner = lib.join("modules/inner");
        module(&inner);
        let paths = protected_where(dir.path(), false, false, true);
        for module in [&lib, &inner] {
            for name in CODE_PATHS {
                assert!(paths.contains(&module.join(name)), "{module:?} {name}");
            }
        }
        assert!(
            paths.contains(&inner.join("modules")),
            "a submodule with none of its own cannot be given one"
        );
        assert!(
            !paths.contains(&git.join("modules")),
            "the folder itself stays writable, so a command can commit in a submodule"
        );
    }

    #[test]
    fn each_linked_worktree_keeps_its_pointer_and_settings() {
        let (dir, git) = repository();
        let entry = git.join("worktrees/feature");
        std::fs::create_dir_all(&entry).unwrap();

        let paths = protected_where(dir.path(), false, false, true);

        for name in WORKTREE_PATHS {
            assert!(paths.contains(&entry.join(name)), "{name}");
        }
        assert!(
            !paths.contains(&git.join("worktrees")),
            "the folder itself stays writable, so a command can add a worktree"
        );
    }

    #[test]
    fn too_many_worktrees_keep_the_whole_folder_read_only() {
        let (dir, git) = repository();
        for index in 0..=MAX_WORKTREES {
            std::fs::create_dir_all(git.join(format!("worktrees/w{index}"))).unwrap();
        }

        let paths = protected_where(dir.path(), false, false, true);

        assert!(paths.contains(&git.join("worktrees")));
        assert_eq!(paths.len(), CODE_PATHS.len() + 2, "{paths:?}");
    }

    #[test]
    fn too_many_submodules_keep_the_whole_folder_read_only() {
        let (dir, git) = repository();
        for index in 0..=MAX_MODULES {
            module(&git.join(format!("modules/m{index}")));
        }
        let paths = protected_where(dir.path(), false, false, true);
        assert!(paths.contains(&git.join("modules")));
        assert_eq!(paths.len(), CODE_PATHS.len() + 1);
    }
}
