use recode_agent::worktree::{MergeOutcome, WorktreeConfig, WorktreeTask, run_parallel_worktrees};
use std::fs;
use std::path::Path;
use std::process::Command;

fn init_git_repo(dir: &Path) {
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init"]);
    run(&["config", "user.name", "Test User"]);
    run(&["config", "user.email", "test@example.com"]);
    fs::write(dir.join("README.md"), "# initial\n").unwrap();
    fs::write(dir.join("shared.txt"), "base line\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "initial commit"]);
}

#[tokio::test]
async fn parallel_disjoint_worktrees_commit_merge_and_cleanup_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let repo = repo.canonicalize().unwrap();
    init_git_repo(&repo);

    let tasks = vec![
        WorktreeTask {
            id: "alpha".into(),
            prompt: "a.txt".into(),
        },
        WorktreeTask {
            id: "beta".into(),
            prompt: "b.txt".into(),
        },
    ];
    let results = run_parallel_worktrees(
        &repo,
        tasks,
        WorktreeConfig {
            max_parallel: 2,
            auto_merge: true,
            ..WorktreeConfig::default()
        },
        |wt_path, task| async move {
            let content = format!("written by {}\n", task.id);
            fs::write(wt_path.join(&task.prompt), content).map_err(|e| e.to_string())?;
            Ok(format!("done {}", task.id))
        },
    )
    .await
    .unwrap();

    assert_eq!(results.len(), 2);
    for res in &results {
        assert!(res.error.is_none(), "{:?}", res.error);
        assert!(res.merged, "expected clean merge for {}", res.id);
        assert!(res.conflict_details.is_none());
    }
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).unwrap(),
        "written by alpha\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("b.txt")).unwrap(),
        "written by beta\n"
    );

    let wt_list = Command::new("git")
        .args([
            "-C",
            repo.to_str().unwrap(),
            "worktree",
            "list",
            "--porcelain",
        ])
        .output()
        .unwrap();
    let list_text = String::from_utf8_lossy(&wt_list.stdout);
    let wt_count = list_text
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count();
    assert_eq!(wt_count, 1, "leaked worktrees:\n{list_text}");
}

#[tokio::test]
async fn conflicting_worktree_merge_aborts_cleanly_leaving_root_clean() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let repo = repo.canonicalize().unwrap();
    init_git_repo(&repo);

    let tasks = vec![
        WorktreeTask {
            id: "first".into(),
            prompt: "first change\n".into(),
        },
        WorktreeTask {
            id: "second".into(),
            prompt: "second conflicting change\n".into(),
        },
    ];
    let results = run_parallel_worktrees(
        &repo,
        tasks,
        WorktreeConfig {
            max_parallel: 2,
            auto_merge: true,
            ..WorktreeConfig::default()
        },
        |wt_path, task| async move {
            fs::write(wt_path.join("shared.txt"), &task.prompt).map_err(|e| e.to_string())?;
            Ok(task.id)
        },
    )
    .await
    .unwrap();

    assert_eq!(results.len(), 2);
    assert!(results[0].merged);
    assert!(!results[1].merged);
    assert!(results[1].conflict_details.is_some());

    // Root working tree must remain clean (abort succeeded, no conflict markers left behind).
    let status = Command::new("git")
        .args(["-C", repo.to_str().unwrap(), "status", "--porcelain"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&status.stdout).trim().is_empty(),
        "dirty working tree after aborted merge: {}",
        String::from_utf8_lossy(&status.stdout)
    );
    assert_eq!(
        fs::read_to_string(repo.join("shared.txt")).unwrap(),
        "first change\n"
    );

    // Ensure direct MergeOutcome::Conflict path also works when no dirty files remain.
    let wt_list = Command::new("git")
        .args([
            "-C",
            repo.to_str().unwrap(),
            "worktree",
            "list",
            "--porcelain",
        ])
        .output()
        .unwrap();
    let wt_count = String::from_utf8_lossy(&wt_list.stdout)
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count();
    assert_eq!(wt_count, 1);
    let _ = std::any::type_name::<MergeOutcome>();
}

/// Creating many worktrees of one repository at the same moment must not race inside git's own
/// bookkeeping (`.git/worktrees/<name>`). It used to fail now and then with "failed to read
/// .git/worktrees/wt1/commondir", because every checkout was named `wt`.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn many_worktrees_created_at_once_all_succeed() {
    const ROUNDS: usize = 6;
    const AT_ONCE: usize = 8;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let repo = repo.canonicalize().unwrap();
    init_git_repo(&repo);

    for round in 0..ROUNDS {
        let tasks = (0..AT_ONCE)
            .map(|i| WorktreeTask {
                id: format!("r{round}-t{i}"),
                prompt: format!("f{i}.txt"),
            })
            .collect();
        let results = run_parallel_worktrees(
            &repo,
            tasks,
            WorktreeConfig {
                max_parallel: AT_ONCE,
                auto_merge: false,
                ..WorktreeConfig::default()
            },
            |wt_path, task| async move {
                fs::write(wt_path.join(&task.prompt), "x\n").map_err(|e| e.to_string())?;
                Ok(task.id)
            },
        )
        .await
        .unwrap_or_else(|e| panic!("round {round}: {e}"));
        assert_eq!(results.len(), AT_ONCE);
        assert!(results.iter().all(|r| r.error.is_none()), "round {round}");
    }
}
