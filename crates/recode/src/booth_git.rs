//! The booth's guard on `<project>/.git` (`booth.protect_git_dir`). Where the booth can keep
//! `.git` read-only inside the writable project (macOS), it does. Where it cannot (Linux), the
//! guard is off by default and the run says so; a settings file that turns it on there stops the
//! run before anything runs, instead of every command in the repository being refused.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use recode_core::booth_platform::can_keep_git_read_only;
use recode_core::config::BoothSettings;

/// The paths the booth keeps read-only for a run in `root`: its `.git`, when there is one and
/// `booth.protect_git_dir` is on.
pub(crate) fn protected_paths(root: &Path, protect_git_dir: bool) -> Vec<PathBuf> {
    let git_path = root.join(".git");
    if protect_git_dir && git_path.exists() {
        vec![git_path]
    } else {
        Vec::new()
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

/// At the start of a run in a git repository whose booth cannot keep `.git` read-only.
pub(crate) fn notice(booth_on: bool, booth: &BoothSettings, root: &Path) -> Option<String> {
    let has_git = root.join(".git").exists();
    unprotected(
        booth_on,
        booth.protect_git_dir,
        has_git,
        can_keep_git_read_only(),
    )
    .then(|| {
        ".git is not protected: the booth on this machine cannot keep it read-only inside the \
         project, so commands can change it"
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
            "turned off by choice"
        );
        assert!(
            !unprotected(true, true, true, false),
            "the run stops instead"
        );
        assert!(!unprotected(true, false, false, false), "no .git");
        assert!(!unprotected(false, false, true, false), "the booth is off");
    }

    #[test]
    fn protected_paths_name_git_only_when_it_exists_and_the_guard_is_on() {
        let dir = tempfile::tempdir().unwrap();
        assert!(protected_paths(dir.path(), true).is_empty());
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        assert_eq!(protected_paths(dir.path(), true), [dir.path().join(".git")]);
        assert!(protected_paths(dir.path(), false).is_empty());
    }
}
