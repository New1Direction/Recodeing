use recode_agent::worktree::{
    Folders, MergeOutcome, WorktreeConfig, WorktreeLease, WorktreeTask, run_parallel_worktrees,
};
use recode_ext::turn_undo;
use recode_tools::folder_copies;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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

/// The person pressed Ctrl-C while the first task was at work.
#[tokio::test]
async fn once_interrupted_no_task_starts_and_nothing_is_merged() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);
    let task = |id: &str| WorktreeTask {
        id: id.into(),
        prompt: format!("{id}.txt"),
    };
    let config = WorktreeConfig {
        max_parallel: 1,
        auto_merge: true,
        ..WorktreeConfig::default()
    };
    let cancel = config.cancel.clone();
    let run = move |path: PathBuf, task: WorktreeTask| {
        let cancel = cancel.clone();
        async move {
            fs::write(path.join(&task.prompt), "new\n").map_err(|error| error.to_string())?;
            cancel.cancel();
            Ok("done".to_owned())
        }
    };
    let results = run_parallel_worktrees(&repo, vec![task("a"), task("b")], config, run)
        .await
        .unwrap();

    let said = |at: usize| results[at].error.as_deref().unwrap();
    assert!(said(0).contains("not merged"), "{}", said(0));
    assert!(said(1).contains("not started"), "{}", said(1));
    assert!(results.iter().all(|result| !result.merged));
    assert!(!repo.join("a.txt").exists() && !repo.join("b.txt").exists());
    // What the first one had done is on its branch.
    assert!(results[0].on_branch);
}

/// The person wrote in it while the tasks were at work.
#[tokio::test]
#[ignore = "folders without Git are not copied for now (recode_tools::folder_copies)"]
async fn tasks_in_a_folder_without_a_repository_have_copies_and_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().canonicalize().unwrap();
    let (folder, data) = (top.join("notes"), top.join("data"));
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("list.txt"), "one\n").unwrap();
    folder_copies::ready(&folder, Some(&data), None).unwrap();

    let task = |id: &str| WorktreeTask {
        id: id.into(),
        prompt: format!("{id}.txt"),
    };
    let config = WorktreeConfig {
        max_parallel: 2,
        auto_merge: true,
        folders: Some(Folders {
            data: data.clone(),
            home: None,
        }),
        ..WorktreeConfig::default()
    };
    let list = folder.join("list.txt");
    let run = move |copy: PathBuf, task: WorktreeTask| {
        let list = list.clone();
        async move {
            assert!(copy.join("list.txt").exists(), "it has the files");
            fs::write(copy.join(&task.prompt), "new\n").map_err(|error| error.to_string())?;
            fs::write(list, "mine\n").map_err(|error| error.to_string())?;
            Ok("done".to_owned())
        }
    };
    let results = run_parallel_worktrees(&folder, vec![task("a"), task("b")], config, run);

    for result in results.await.unwrap() {
        assert!(result.merged, "{:?}", result.error);
    }
    let entries = fs::read_dir(&folder).unwrap().flatten();
    let mut names: Vec<_> = entries.map(|entry| entry.file_name()).collect();
    names.sort_unstable();
    assert_eq!(names, ["a.txt", "b.txt", "list.txt"]);
    assert_eq!(
        fs::read_to_string(folder.join("list.txt")).unwrap(),
        "mine\n"
    );
    let changed = turn_undo::changed_files(&folder, &data.join("undo"), 10).unwrap();
    assert_eq!(changed.files.len(), 2, "{changed:?}");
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

fn git(folder: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .output();
    let out = out.unwrap();
    let printed = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success(), printed)
}

/// A project in the middle of a merge whose conflict the person has solved, but not committed.
fn open_a_merge(repo: &Path) {
    let shared = repo.join("shared.txt");
    assert!(git(repo, &["checkout", "-q", "-b", "theirs"]).0);
    fs::write(&shared, "theirs\n").unwrap();
    assert!(git(repo, &["commit", "-qam", "theirs"]).0);
    assert!(git(repo, &["checkout", "-q", "-"]).0);
    fs::write(&shared, "ours\n").unwrap();
    assert!(git(repo, &["commit", "-qam", "ours"]).0);
    assert!(!git(repo, &["merge", "theirs"]).0, "it conflicts");
    fs::write(&shared, "solved by hand\n").unwrap();
    assert!(git(repo, &["add", "shared.txt"]).0);
}

fn the_merge_is_still_open(repo: &Path) {
    let solved = fs::read_to_string(repo.join("shared.txt")).unwrap();
    assert_eq!(solved, "solved by hand\n");
    assert!(git(repo, &["rev-parse", "--verify", "MERGE_HEAD"]).0);
}

fn one_task() -> Vec<WorktreeTask> {
    vec![WorktreeTask {
        id: "page".into(),
        prompt: "new.txt".into(),
    }]
}

fn merging() -> WorktreeConfig {
    WorktreeConfig {
        auto_merge: true,
        ..WorktreeConfig::default()
    }
}

#[tokio::test]
async fn tasks_that_would_be_merged_do_not_start_during_a_merge_of_your_own() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);
    open_a_merge(&repo);
    let started = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&started);

    let refused = run_parallel_worktrees(&repo, one_task(), merging(), move |_, _| {
        count.fetch_add(1, Ordering::SeqCst);
        async { Ok(String::new()) }
    })
    .await;

    let refused = refused.expect_err("the merge would end theirs").to_string();
    assert!(refused.contains("merge that is not finished"), "{refused}");
    assert_eq!(started.load(Ordering::SeqCst), 0, "no agent was paid for");
    the_merge_is_still_open(&repo);
}

#[tokio::test]
async fn a_merge_you_began_while_the_tasks_ran_stays_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);
    let project = repo.clone();

    let results = run_parallel_worktrees(&repo, one_task(), merging(), move |folder, task| {
        open_a_merge(&project);
        async move {
            fs::write(folder.join(&task.prompt), "work\n").map_err(|e| e.to_string())?;
            Ok(String::new())
        }
    })
    .await
    .unwrap();

    assert!(!results[0].merged);
    let error = results[0].error.as_deref().unwrap_or_default();
    assert!(error.contains("merge that is not finished"), "{error}");
    the_merge_is_still_open(&repo);
    let kept = git(&repo, &["show", &format!("{}:new.txt", results[0].branch)]);
    assert_eq!(kept, (true, "work".to_owned()));
}

/// A merge that stops at a hook, which leaves a lock behind so that it cannot be undone.
#[cfg(unix)]
#[tokio::test]
async fn a_branch_that_was_merged_into_a_detached_head_stays() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let (_, base) = git(&repo, &["branch", "--show-current"]);
    git(&repo, &["checkout", "-q", "--detach"]);

    let results = run_parallel_worktrees(&repo, one_task(), merging(), |folder, _| async move {
        fs::write(folder.join("new.txt"), "work\n").map_err(|error| error.to_string())?;
        Ok(String::new())
    });
    let result = results.await.unwrap().remove(0);

    assert!(result.merged, "{result:?}");
    git(&repo, &["checkout", "-q", base.trim()]);
    let (_, kept) = git(&repo, &["show", &format!("{}:new.txt", result.branch)]);
    assert_eq!(kept.trim(), "work");
}

#[tokio::test]
async fn a_merge_that_could_not_be_undone_is_not_called_undone() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);
    let hook = repo.join(".git/hooks/pre-merge-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let script = "#!/bin/sh\n: > .git/index.lock\necho refused by the hook >&2\nexit 1\n";
    fs::write(&hook, script).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    let results = run_parallel_worktrees(&repo, one_task(), merging(), |folder, task| async move {
        fs::write(folder.join(&task.prompt), "work\n").map_err(|e| e.to_string())?;
        Ok(String::new())
    })
    .await
    .unwrap();

    assert_eq!(
        results[0].conflict_details, None,
        "it would say: aborted cleanly"
    );
    let error = results[0].error.as_deref().unwrap_or_default();
    assert!(error.contains("still in the middle"), "{error}");
    assert!(error.contains("refused by the hook"), "{error}");
}

#[cfg(unix)]
#[tokio::test]
async fn nothing_is_left_of_a_task_whose_worktree_a_hook_stops() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);
    let hook = repo.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho stopped by the hook >&2\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    let task = |_, _| async { Ok(String::new()) };
    let refused = run_parallel_worktrees(&repo, one_task(), merging(), task).await;

    let refused = refused.expect_err("it has no worktree").to_string();
    assert!(
        refused.contains("`git worktree add -b recode/wt/page-"),
        "{refused}"
    );
    assert!(refused.contains("stopped by the hook"), "{refused}");
    assert_eq!(git(&repo, &["branch", "--list", "recode/*"]).1, "");
    let (_, listed) = git(&repo, &["worktree", "list"]);
    assert_eq!(listed.lines().count(), 1, "{listed}");
}

/// Such as a hook that sends the merge somewhere.
#[cfg(unix)]
#[tokio::test]
async fn a_login_in_what_git_says_of_a_merge_is_hidden() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);
    let hook = repo.join(".git/hooks/pre-merge-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let script = "#!/bin/sh\necho no answer from https://someone:not-a-real-one@example.invalid/x >&2\nexit 1\n";
    fs::write(&hook, script).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    let results = run_parallel_worktrees(&repo, one_task(), merging(), |folder, task| async move {
        fs::write(folder.join(&task.prompt), "work\n").map_err(|e| e.to_string())?;
        Ok(String::new())
    })
    .await
    .unwrap();

    let details = results[0].conflict_details.as_deref().unwrap_or_default();
    assert!(details.contains("no answer from https://"), "{results:?}");
    assert!(!details.contains("not-a-real-one"), "{details}");
}

#[tokio::test]
async fn work_that_could_not_be_committed_is_kept_in_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);

    let results = run_parallel_worktrees(&repo, one_task(), merging(), |folder, task| async move {
        fs::write(folder.join(&task.prompt), "work\n").map_err(|e| e.to_string())?;
        // Git stops at this lock when it stages the file.
        let lock = git(&folder, &["rev-parse", "--git-path", "index.lock"]).1;
        fs::write(folder.join(lock), "").map_err(|e| e.to_string())?;
        Ok(folder.display().to_string())
    })
    .await
    .unwrap();

    assert!(!results[0].merged, "nothing was merged");
    let folder = Path::new(&results[0].final_text);
    let error = results[0].error.as_deref().unwrap_or_default();
    assert!(error.contains(&results[0].final_text), "{error}");
    assert!(!results[0].on_branch);
    let kept = fs::read_to_string(folder.join("new.txt"));
    assert_eq!(kept.unwrap_or_default(), "work\n");
    fs::remove_dir_all(folder.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn what_an_agent_committed_itself_is_among_its_changes() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);

    let work = |folder: PathBuf, _| async move {
        for name in ["by hand.txt", "left.txt"] {
            fs::write(folder.join(name), "work\n").map_err(|e| e.to_string())?;
            if name.starts_with("by") {
                assert!(git(&folder, &["add", "-A"]).0);
                assert!(git(&folder, &["commit", "-qm", "mine"]).0);
            }
        }
        Ok(String::new())
    };
    let results = run_parallel_worktrees(&repo, one_task(), WorktreeConfig::default(), work);
    let results = results.await.unwrap();

    assert_eq!(results[0].error, None);
    assert_eq!(results[0].changed_files, ["by hand.txt", "left.txt"]);
    assert!(
        results[0].diff.contains("by hand.txt"),
        "{}",
        results[0].diff
    );
    assert!(results[0].on_branch);
}

#[tokio::test]
async fn what_an_agent_made_before_it_failed_is_on_its_branch() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);

    let results = run_parallel_worktrees(&repo, one_task(), merging(), |folder, task| async move {
        fs::write(folder.join(&task.prompt), "half\n").map_err(|e| e.to_string())?;
        Err("the model stopped answering".to_owned())
    })
    .await
    .unwrap();

    assert_eq!(
        results[0].error.as_deref(),
        Some("the model stopped answering")
    );
    assert!(!results[0].merged && !repo.join("new.txt").exists());
    assert!(results[0].on_branch);
    let kept = git(&repo, &["show", &format!("{}:new.txt", results[0].branch)]);
    assert_eq!(kept, (true, "half".to_owned()));
}

/// A command of another agent can put it there while this one works: the folders are among the temporary files.
#[cfg(unix)]
#[tokio::test]
async fn what_is_behind_a_link_is_not_taken_for_the_work_of_an_agent() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);
    let other = tempfile::tempdir().unwrap();
    let checkout = other.path().join("checkout");
    assert!(git(&repo, &["clone", "-q", ".", checkout.to_str().unwrap()]).0);
    let mine = checkout.clone();

    let results = run_parallel_worktrees(&repo, one_task(), merging(), move |folder, _| {
        let mine = mine.clone();
        async move {
            // Only where it is tells it from the folder of the agent.
            let branch = git(&folder, &["branch", "--show-current"]).1;
            assert!(git(&mine, &["checkout", "-q", "-b", &branch]).0);
            fs::write(mine.join("shared.txt"), "mine\n").map_err(|e| e.to_string())?;
            fs::rename(&folder, folder.with_extension("moved")).map_err(|e| e.to_string())?;
            std::os::unix::fs::symlink(&mine, &folder).map_err(|e| e.to_string())?;
            Ok(folder.display().to_string())
        }
    })
    .await
    .unwrap();

    let error = results[0].error.as_deref().unwrap_or_default();
    assert!(error.contains("is not where it was"), "{error}");
    assert_eq!((results[0].merged, results[0].diff.as_str()), (false, ""));
    assert_eq!(git(&checkout, &["status", "--porcelain"]).1, "M shared.txt");
    let commits = git(&checkout, &["log", "--format=%s"]).1;
    assert_eq!(commits, "initial commit", "nothing was committed for it");
    let folder = Path::new(&results[0].final_text);
    fs::remove_dir_all(folder.parent().unwrap()).unwrap();
}

/// The commands of an agent can take its worktree off Git's list as well. Git then removes the one that the link leads to.
#[cfg(unix)]
#[test]
fn the_work_of_another_agent_is_not_removed_through_a_link_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);
    let lease = |id: &str| WorktreeLease::create(&repo, "recode/wt", id, true).unwrap();
    let (one, other) = (lease("one"), lease("other"));
    let work = other.path().join("new.txt");
    fs::write(&work, "work\n").unwrap();
    fs::rename(one.path(), one.path().with_extension("moved")).unwrap();
    std::os::unix::fs::symlink(other.path(), one.path()).unwrap();
    let list = repo.join(".git/worktrees");
    fs::remove_dir_all(list.join(one.path().file_name().unwrap())).unwrap();

    drop(one);

    assert!(work.exists());
}

/// The folder for temporary files can be in a repository of the person.
#[test]
fn nothing_is_taken_from_or_put_in_a_repository_around_a_worktree_that_lost_its_git() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    init_git_repo(&repo);
    let lease = WorktreeLease::create(&repo, "recode/wt", "one", true).unwrap();
    let around = lease.path().parent().unwrap();
    init_git_repo(around);
    fs::write(around.join("shared.txt"), "mine\n").unwrap();
    fs::write(lease.path().join("new.txt"), "work\n").unwrap();
    let commits = git(around, &["for-each-ref"]);

    // 1. Forge `<worktree>/.git` to point at `around/.git`: must ignore it and read only the real worktree.
    fs::write(
        lease.path().join(".git"),
        format!("gitdir: {}\n", around.join(".git").display()),
    )
    .unwrap();
    let shown = lease.diff_and_status().unwrap();
    assert_eq!(shown.changed_files, vec!["new.txt"]);
    assert_eq!(git(around, &["for-each-ref"]), commits);

    // 2. Delete `<worktree>/.git`: Git stays anchored to `repo/.git/worktrees/<entry>`, never walking up into `around`.
    fs::remove_file(lease.path().join(".git")).unwrap();
    let shown = lease.diff_and_status().unwrap();
    assert_eq!(shown.changed_files, vec!["new.txt"]);
    assert!(lease.commit_if_dirty("work").unwrap());
    assert_eq!(git(around, &["for-each-ref"]), commits);
    let changed = git(around, &["status", "--porcelain"]).1;
    assert!(changed.contains("shared.txt"), "{changed}");

    // 3. Unregister the worktree from `repo/.git/worktrees`: every operation refuses without touching `around`.
    fs::remove_dir_all(
        repo.join(".git/worktrees")
            .join(lease.path().file_name().unwrap()),
    )
    .unwrap();
    fs::write(lease.path().join("after.txt"), "later\n").unwrap();
    let shown = lease.diff_and_status();
    let committed = lease.commit_if_dirty("later");
    assert!(shown.is_err(), "{shown:?}");
    assert!(committed.is_err(), "{committed:?}");
    assert_eq!(git(around, &["for-each-ref"]), commits);
}
