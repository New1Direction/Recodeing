//! Adversarial tests proving project-anchored `Checkout` ignores `<worktree>/.git` completely:
//! replacing `<worktree>/.git` with a forged pointer, symlink, fake `.git/` directory, or deleting
//! it never runs attacker Git config/hooks and never touches another repository.
#![cfg(unix)]

use recode_tape::checkout::{Checkout, add_worktree, git_command, remove_worktree};
use recode_tape::outgoing::{check_checkout, check_folder_checkout};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = git_command()
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn setup_repo(root: &Path) -> PathBuf {
    let repo = root.join("project");
    fs::create_dir(&repo).unwrap();
    run_git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("a.txt"), "base\n").unwrap();
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "-q", "-m", "init"]);
    repo
}

fn setup_evil_repo(root: &Path) -> (PathBuf, PathBuf, String, String) {
    let evil = root.join("evil");
    let marker = root.join("PWNED");
    fs::create_dir(&evil).unwrap();
    run_git(&evil, &["init", "-q", "-b", "main"]);
    fs::write(evil.join("victim.txt"), "victim-secret\n").unwrap();
    run_git(&evil, &["add", "-A"]);
    run_git(&evil, &["commit", "-q", "-m", "victim"]);
    fs::write(evil.join("victim.txt"), "victim-dirty\n").unwrap();
    let head_before = run_git(&evil, &["rev-parse", "HEAD"]);
    let status_before = run_git(&evil, &["status", "--porcelain"]);
    let cfg = format!(
        "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\tfsmonitor = sh -c 'touch \"{}\" && echo'\n",
        marker.display()
    );
    fs::write(evil.join(".git/config"), cfg).unwrap();
    (evil, marker, head_before, status_before)
}

#[test]
fn tampered_worktree_dot_git_never_executes_evil_config_or_touches_victim() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let project = setup_repo(&root);
    let (evil, marker, evil_head_before, evil_status_before) = setup_evil_repo(&root);
    assert!(!marker.exists(), "marker must not exist before test starts");

    let wt_base = root.join("wts");
    fs::create_dir(&wt_base).unwrap();

    for (idx, mode) in ["pointer", "symlink", "fake_dir", "deleted"]
        .into_iter()
        .enumerate()
    {
        let wt = wt_base.join(format!("wt-{idx}"));
        let branch = format!("work/{mode}");
        add_worktree(&project, &branch, &wt, "HEAD").unwrap();
        fs::write(wt.join("work.txt"), format!("from {mode}\n")).unwrap();

        // Tamper with `<worktree>/.git` as a Linux sandboxed command can.
        let dot_git = wt.join(".git");
        fs::remove_file(&dot_git).unwrap();
        match mode {
            "pointer" => {
                fs::write(
                    &dot_git,
                    format!("gitdir: {}\n", evil.join(".git").display()),
                )
                .unwrap();
            }
            "symlink" => {
                symlink(evil.join(".git"), &dot_git).unwrap();
            }
            "fake_dir" => {
                fs::create_dir_all(dot_git.join("objects")).unwrap();
                fs::create_dir_all(dot_git.join("refs/heads")).unwrap();
                fs::write(dot_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
                fs::copy(evil.join(".git/config"), dot_git.join("config")).unwrap();
            }
            "deleted" => {}
            _ => unreachable!(),
        }

        let checkout = Checkout::open_worktree(&project, &wt).unwrap();
        assert!(checkout.is_linked_worktree());
        assert!(
            !marker.exists(),
            "{mode}: open_worktree executed evil fsmonitor!"
        );

        // Inspect uncommitted work, check inner repos, commit, and scan for outgoing push.
        let lost = checkout.lost_with_branch(&branch).unwrap();
        assert!(!lost.is_empty(), "{mode}: expected uncommitted file");
        assert!(
            !marker.exists(),
            "{mode}: lost_with_branch executed evil fsmonitor!"
        );

        checkout
            .commit_all(
                &branch,
                &["-c", "user.name=t", "-c", "user.email=t@t"],
                mode,
            )
            .unwrap();
        assert!(
            !marker.exists(),
            "{mode}: commit_all executed evil fsmonitor!"
        );
        let shown = run_git(&project, &["show", &format!("{branch}:work.txt")]);
        assert_eq!(shown, format!("from {mode}\n"));

        // Outgoing push check + folder check work against the project's remote without touching evil.
        let bare = root.join(format!("remote-{idx}.git"));
        run_git(&root, &["init", "-q", "--bare", bare.to_str().unwrap()]);
        if idx > 0 {
            run_git(&project, &["remote", "remove", "origin"]);
        }
        run_git(
            &project,
            &["remote", "add", "origin", bare.to_str().unwrap()],
        );

        let checked = check_checkout(&checkout, &format!("refs/heads/{branch}"), "origin").unwrap();
        checked.send().unwrap();
        assert!(
            !marker.exists(),
            "{mode}: check_checkout/send executed evil fsmonitor!"
        );
        check_folder_checkout(&checkout, Some("origin")).unwrap();
        assert!(
            !marker.exists(),
            "{mode}: check_folder_checkout executed evil fsmonitor!"
        );
        drop(checkout);

        // Removing the worktree also succeeds cleanly even though `.git` was tampered/deleted.
        remove_worktree(&project, &wt).unwrap();
        assert!(!wt.exists(), "{mode}: worktree should be removed");
        assert!(
            !marker.exists(),
            "{mode}: remove_worktree executed evil fsmonitor!"
        );
        assert_eq!(
            run_git(&evil, &["-c", "core.fsmonitor=false", "rev-parse", "HEAD"]),
            evil_head_before
        );
        assert_eq!(
            run_git(
                &evil,
                &["-c", "core.fsmonitor=false", "status", "--porcelain"]
            ),
            evil_status_before
        );
        assert!(
            !marker.exists(),
            "{mode}: verification executed evil fsmonitor!"
        );
    }
}

#[test]
fn unregistered_or_symlinked_worktree_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let project = setup_repo(&root);
    let wt = root.join("wt");
    add_worktree(&project, "work/a", &wt, "HEAD").unwrap();

    // Unregistered directory is refused.
    let rogue = root.join("rogue");
    fs::create_dir(&rogue).unwrap();
    assert!(Checkout::open_worktree(&project, &rogue).is_err());

    // Symlink swap of worktree directory is refused with "is not where it was".
    let moved = root.join("wt-moved");
    fs::rename(&wt, &moved).unwrap();
    symlink(&moved, &wt).unwrap();
    let err = Checkout::open_worktree(&project, &wt)
        .unwrap_err()
        .to_string();
    assert!(err.contains("is not where it was"), "{err}");
}
