//! The threads' requests on real Git projects: check, merge, reject and batches.

use super::thread_permission_args;
use crate::tests::{spawn_test_server, temp_dirs, test_state};
use recode_tape::preference::read_preference_pairs;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command as StdCommand;
use std::sync::Arc;
use std::time::Duration;

pub(super) fn init_git_repo(root: &Path) {
    fs::write(root.join("calc.py"), "def add(a, b):\n    return a + b\n").unwrap();
    let git = |args: &[&str]| {
        let out = StdCommand::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@local"]);
    git(&["config", "user.name", "Tester"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "initial"]);
}

#[test]
fn background_threads_never_inherit_the_cli_free_default() {
    for (gate, booth) in [
        ("ask", "required"),
        ("workspace", "auto"),
        ("free", "off"),
        ("", "nonsense"),
    ] {
        assert_eq!(
            thread_permission_args(gate, booth),
            [
                "--gate",
                "workspace",
                "--booth",
                "required",
                "--booth-network",
                "deny",
                "--no-push"
            ]
        );
    }
}

#[tokio::test]
async fn verify_and_merge_thread_works_on_real_temp_git_repo_and_records_verdict() {
    let temp = tempfile::tempdir().unwrap();
    let dirs = temp_dirs(temp.path());
    fs::create_dir_all(&dirs.data).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);

    let mut shared = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    shared.dirs_override = Some(dirs.clone());
    shared.config.project = repo.clone();
    *shared.project_dir.write().unwrap() = repo.clone();
    let (base, token, server) = spawn_test_server(shared).await;
    let client = reqwest::Client::new();

    let create_res: Value = client
        .post(format!("{base}/api/threads"))
        .bearer_auth(&token)
        .header("origin", &base)
        .json(&json!({
            "prompt": "Update calc.py",
            "isolated_worktree": true,
            "strategy": "cascade",
            "verify_command": "python3 -B -c \"import calc; assert calc.add(2, 3) == 5\""
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let thr = &create_res["thread"];
    let id = thr["id"].as_str().unwrap().to_string();
    let wt_path = Path::new(thr["worktree_path"].as_str().unwrap()).to_path_buf();
    assert_eq!(thr["isolated_worktree"], true);

    tokio::time::sleep(Duration::from_millis(400)).await;
    fs::write(
        wt_path.join("calc.py"),
        "def add(a, b):\n    return a + b\n\ndef mul(a, b):\n    return a * b\n",
    )
    .unwrap();

    let ver_res: Value = client
        .post(format!("{base}/api/threads/{id}/verify"))
        .bearer_auth(&token)
        .header("origin", &base)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
        assert_eq!(ver_res["thread"]["verify_status"], "failed");
        assert_eq!(ver_res["thread"]["status"], "needs_review");
        assert!(
            !fs::read_to_string(repo.join("calc.py"))
                .unwrap()
                .contains("def mul")
        );
        server.abort();
        return;
    }
    assert_eq!(ver_res["thread"]["verify_status"], "passed");
    assert_eq!(ver_res["thread"]["status"], "verified_ready");

    let merge_res: Value = client
        .post(format!("{base}/api/threads/{id}/merge"))
        .bearer_auth(&token)
        .header("origin", &base)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(merge_res["merged"], true);
    assert_eq!(merge_res["thread"]["status"], "merged");
    assert_eq!(merge_res["thread"]["human_verdict"], "merged");
    assert!(
        fs::read_to_string(repo.join("calc.py"))
            .unwrap()
            .contains("def mul")
    );

    let pairs = read_preference_pairs(&dirs.data.join("preferences"), 10).unwrap();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].human_verdict.as_deref(), Some("merged"));

    server.abort();
}

#[tokio::test]
async fn reject_thread_marks_rejected_and_records_preference_signal() {
    let temp = tempfile::tempdir().unwrap();
    let dirs = temp_dirs(temp.path());
    fs::create_dir_all(&dirs.data).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);

    let mut shared = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    shared.dirs_override = Some(dirs.clone());
    shared.config.project = repo.clone();
    *shared.project_dir.write().unwrap() = repo.clone();
    let (base, token, server) = spawn_test_server(shared).await;
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/threads"))
        .bearer_auth(&token)
        .header("origin", &base)
        .json(&json!({
            "prompt": "Risky refactor",
            "isolated_worktree": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = created["thread"]["id"].as_str().unwrap().to_string();
    tokio::time::sleep(Duration::from_millis(350)).await;

    let rej: Value = client
        .post(format!("{base}/api/threads/{id}/reject"))
        .bearer_auth(&token)
        .header("origin", &base)
        .json(&json!({ "reason": "Scope too broad", "cleanup": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rej["rejected"], true);
    assert_eq!(rej["thread"]["status"], "rejected");
    assert_eq!(rej["thread"]["human_verdict"], "rejected");

    let pairs = read_preference_pairs(&dirs.data.join("preferences"), 10).unwrap();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].source, "human_review");
    assert_eq!(pairs[0].human_verdict.as_deref(), Some("rejected"));

    server.abort();
}

#[tokio::test]
async fn batch_threads_enqueues_multiple_isolated_tasks_and_enforces_limit() {
    let temp = tempfile::tempdir().unwrap();
    let dirs = temp_dirs(temp.path());
    fs::create_dir_all(&dirs.data).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);

    let mut shared = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    shared.dirs_override = Some(dirs);
    shared.config.project = repo.clone();
    *shared.project_dir.write().unwrap() = repo.clone();
    let (base, token, server) = spawn_test_server(shared).await;
    let client = reqwest::Client::new();

    let tasks: Vec<String> = (1..=10).map(|i| format!("Task {i}")).collect();
    let res: Value = client
        .post(format!("{base}/api/threads/batch"))
        .bearer_auth(&token)
        .header("origin", &base)
        .json(&json!({
            "tasks": tasks,
            "strategy": "best_of_n",
            "isolated_worktree": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(res["count"], 8);
    assert_eq!(res["threads"].as_array().unwrap().len(), 8);
    assert_eq!(res["threads"][0]["strategy"], "best_of_n");

    server.abort();
}
