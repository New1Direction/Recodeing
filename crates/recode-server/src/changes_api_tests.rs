use super::*;

#[test]
fn run_ids_are_digits_only_so_they_cannot_be_read_as_gh_flags() {
    assert!(is_run_id("46513398808"));
    assert!(!is_run_id(""));
    assert!(!is_run_id("--web"));
    assert!(!is_run_id("-R owner/repo"));
    assert!(!is_run_id("123 --web"));
    assert!(!is_run_id("123456789012345678901"));
}

fn run_git_sync(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn collect_changes_fast_handles_batched_modified_staged_deleted_and_untracked_files() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();

    // Non-git dir returns Ok(None) cleanly
    assert!(collect_changes_fast(repo).await.unwrap().is_none());

    run_git_sync(repo, &["init", "-b", "main"]);
    std::fs::create_dir_all(repo.join("src")).unwrap();
    for i in 1..=6 {
        std::fs::write(repo.join(format!("src/mod_{i}.py")), format!("v = {i}\n")).unwrap();
    }
    std::fs::write(repo.join("keep_deleted.txt"), "bye\n").unwrap();
    run_git_sync(repo, &["add", "."]);
    run_git_sync(repo, &["commit", "-m", "init"]);

    // 5 modified files (including staged + unstaged), 1 deleted, 1 untracked, 1 newly staged
    for i in 1..=5 {
        std::fs::write(
            repo.join(format!("src/mod_{i}.py")),
            format!("v = {i}\nnext_v = {}\n", i + 1),
        )
        .unwrap();
    }
    run_git_sync(repo, &["add", "src/mod_1.py"]);
    std::fs::remove_file(repo.join("keep_deleted.txt")).unwrap();
    std::fs::write(repo.join("untracked_note.md"), "# note\nline2\n").unwrap();
    std::fs::write(repo.join("staged_new.py"), "x = 42\n").unwrap();
    run_git_sync(repo, &["add", "staged_new.py"]);

    let (branch, files, more_omitted) = collect_changes_fast(repo).await.unwrap().unwrap();
    assert_eq!(branch, "main");
    assert!(!more_omitted);
    assert_eq!(files.len(), 8);

    let by_path: HashMap<&str, &ChangedFileView> =
        files.iter().map(|f| (f.path.as_str(), f)).collect();
    for i in 1..=5 {
        let p = format!("src/mod_{i}.py");
        let v = by_path[p.as_str()];
        assert!(!v.untracked);
        assert_eq!(v.added, 1);
        assert!(!v.hunks.is_empty());
    }
    assert_eq!(by_path["keep_deleted.txt"].removed, 1);
    assert_eq!(by_path["staged_new.py"].added, 1);
    let untracked = by_path["untracked_note.md"];
    assert!(untracked.untracked);
    assert_eq!(untracked.added, 2);
}
