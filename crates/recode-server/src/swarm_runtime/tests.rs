//! The board's rules, saving and loading, and a worker's branch on its way into the project.

use super::board::{avatar_seed_for, has_done_marker, parse_mentions, validate_worker_name};
use super::demo::build_demo_swarm;
use super::disk::{load_swarms_from_disk, save_swarm_to_disk};
use super::tasks_and_captures::decode_base64_standard;
use super::worktrees::{create_worker_worktree, remove_worker_worktree};
use super::{MemberState, SwarmMember, SwarmStatus, WorkspaceMode, compute_task_counts};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::Arc;

pub(super) fn sample_member(name: &str) -> SwarmMember {
    SwarmMember {
        name: name.to_string(),
        role: "Worker".to_string(),
        avatar_seed: avatar_seed_for(name),
        provider: None,
        model: "test-model".to_string(),
        workspace: WorkspaceMode::Inherit,
        worktree_path: None,
        branch: None,
        state: MemberState::Waiting,
        brief: "test".to_string(),
        current_activity: String::new(),
        live_stream: String::new(),
        last_summary: String::new(),
        access_note: None,
        post_count: 0,
        created_at_ms: 0,
        updated_at_ms: 0,
        transcript: Vec::new(),
    }
}

#[test]
fn validates_worker_names_strictly() {
    assert!(validate_worker_name("rigging").is_ok());
    assert!(validate_worker_name("qa-verifier_1").is_ok());
    assert!(validate_worker_name("all").is_err());
    assert!(validate_worker_name("coordinator").is_err());
    assert!(validate_worker_name("coordinator-2").is_err());
    assert!(validate_worker_name("-bad").is_err());
    assert!(validate_worker_name("Upper").is_err());
    assert!(validate_worker_name(&"a".repeat(25)).is_err());
}

#[test]
fn parses_mentions_with_dedup_and_emails_ignored() {
    let roster = vec![
        sample_member("coordinator"),
        sample_member("qa-verifier"),
        sample_member("vfx_combat"),
    ];
    let body = "Check with foo@qa-verifier.com, then notify @qa-verifier, @vfx_combat, @qa-verifier and @all or @unknown.";
    let parsed = parse_mentions(body, &roster);
    assert_eq!(parsed, vec!["qa-verifier", "vfx_combat", "all"]);
}

#[test]
fn detects_done_markers_cleanly() {
    assert!(has_done_marker("All checks green [done]."));
    assert!(has_done_marker("[DONE] Verified everything."));
    assert!(has_done_marker("DONE: ready for review"));
    assert!(!has_done_marker("I am not done yet, working on tests."));
}

#[test]
fn demo_swarm_populates_consistent_progress_and_posts() {
    let rec = build_demo_swarm(Path::new("/tmp/project"), None, "demo-model".to_string());
    assert!(!rec.id.is_empty());
    assert_eq!(rec.members.len(), 6);
    assert_eq!(rec.posts.len(), 10);
    let (done, total) = compute_task_counts(&rec.groups);
    assert_eq!(done, 4);
    assert_eq!(total, 6);
}

#[test]
fn base64_decoder_round_trips_and_rejects_bad_input() {
    assert_eq!(decode_base64_standard("SGVsbG8=").unwrap(), b"Hello");
    assert_eq!(decode_base64_standard("QUI=").unwrap(), b"AB");
    assert_eq!(decode_base64_standard("QUJD").unwrap(), b"ABC");
    assert!(decode_base64_standard("abc").is_err());
    assert!(decode_base64_standard("A=CD").is_err());
}

#[test]
fn persistence_round_trip_resets_stuck_working_members() {
    let tmp = tempfile::tempdir().unwrap();
    let mut rec = build_demo_swarm(tmp.path(), None, "demo-model".to_string());
    rec.status = SwarmStatus::Running;
    save_swarm_to_disk(tmp.path(), &rec);
    let loaded = load_swarms_from_disk(tmp.path());
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, rec.id);
    assert_eq!(loaded[0].status, SwarmStatus::Stopped);
    assert!(
        loaded[0]
            .members
            .iter()
            .all(|m| m.state != MemberState::Working)
    );
}

#[tokio::test]
async fn member_diff_and_merge_member_apply_worktree_commit_to_main_repo() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("repo");
    fs::create_dir_all(&project).unwrap();

    let init = std::process::Command::new("git")
        .args(["init"])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(init.status.success());
    for args in [
        ["config", "user.email", "test@recode.dev"].as_slice(),
        ["config", "user.name", "Recode Test"].as_slice(),
    ] {
        let cfg = std::process::Command::new("git")
            .args(args)
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(cfg.status.success());
    }
    fs::write(project.join("README.md"), "base\n").unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(&project)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        std::process::Command::new("git")
            .args(["commit", "-m", "initial"])
            .current_dir(&project)
            .status()
            .unwrap()
            .success()
    );

    let mut shared = Arc::try_unwrap(crate::tests::test_state("mock", None))
        .ok()
        .unwrap();
    let dirs = crate::tests::temp_dirs(&tmp.path().join("recode-home"));
    fs::create_dir_all(&dirs.data).unwrap();
    shared.dirs_override = Some(dirs.clone());
    *shared.project_dir.write().unwrap() = project.clone();
    let state = Arc::new(shared);

    let manager = state.swarm_manager.clone();
    let rec = manager
        .create_swarm(&state, None, "Worktree merge test", false, None, None)
        .unwrap();
    let (wt_path, branch) = create_worker_worktree(&project, &dirs.data, &rec.id, "builder")
        .await
        .unwrap();
    {
        let mut guard = manager.swarms.lock().unwrap();
        let rec_mut = guard.get_mut(&rec.id).unwrap();
        let mut worker = sample_member("builder");
        worker.workspace = WorkspaceMode::Share;
        worker.worktree_path = Some(wt_path.display().to_string());
        worker.branch = Some(branch.clone());
        rec_mut.members.push(worker);
    }

    fs::write(wt_path.join("feature.txt"), "shipped\n").unwrap();
    let diff = manager
        .member_diff(&state, &rec.id, "builder")
        .await
        .unwrap();
    assert_eq!(diff["isolated"], true);
    assert!(diff["stat"].as_str().unwrap().contains("feature.txt"));

    // Failing pre-merge check must refuse the merge without modifying the main repo.
    let blocked = manager
        .merge_member(&state, &rec.id, "builder", Some("false"))
        .await;
    assert!(blocked.is_err());
    assert!(!project.join("feature.txt").exists());

    // Passing pre-merge check merges cleanly.
    let merged = manager
        .merge_member(&state, &rec.id, "builder", Some("test -f feature.txt"))
        .await;
    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
        let refusal = merged.unwrap_err();
        assert!(
            refusal.error.contains("Pre-merge check failed"),
            "{refusal}"
        );
        assert!(!project.join("feature.txt").exists());
        remove_worker_worktree(&project, &wt_path).await;
        return;
    }
    let merged = merged.unwrap();
    assert_eq!(merged["ok"], true);
    assert_eq!(merged["check_passed"], true);
    assert_eq!(
        fs::read_to_string(project.join("feature.txt")).unwrap(),
        "shipped\n"
    );
    remove_worker_worktree(&project, &wt_path).await;
}

#[tokio::test]
async fn cross_provider_swarm_assigns_and_switches_opus_and_gemini_neon() {
    let tmp = tempfile::tempdir().unwrap();
    let mut shared = Arc::try_unwrap(crate::tests::test_state("mock", None))
        .ok()
        .unwrap();
    let dirs = crate::tests::temp_dirs(&tmp.path().join("recode-home"));
    fs::create_dir_all(&dirs.data).unwrap();
    shared.dirs_override = Some(dirs);
    let state = Arc::new(shared);

    let manager = state.swarm_manager.clone();
    let rec = manager
        .create_swarm(
            &state,
            Some("Frontier Dual-Model Swarm"),
            "Architect with Opus 5.5 and verify with Gemini 4 Neon",
            false,
            Some("anthropic"),
            Some("claude-opus-5-5"),
        )
        .unwrap();
    assert_eq!(rec.members[0].provider.as_deref(), Some("anthropic"));
    assert_eq!(rec.members[0].model, "claude-opus-5-5");

    // Adding a Gemini 4 Neon worker without explicit `provider` must infer `gemini`,
    // not inherit `anthropic` from the coordinator.
    let added = manager
        .handle_action(
            &state,
            &rec.id,
            &json!({
                "action": "add",
                "name": "neon-worker",
                "role": "Verifier",
                "model": "gemini-4-neon",
                "brief": "Run cross-model audit"
            }),
        )
        .await
        .unwrap();
    let worker = added["swarm"]["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "neon-worker")
        .unwrap();
    assert_eq!(worker["provider"], "gemini");
    assert_eq!(worker["model"], "gemini-4-neon");

    // Switching the coordinator or another waiting member updates both provider & model.
    let switched = manager
        .handle_action(
            &state,
            &rec.id,
            &json!({
                "action": "model",
                "name": "coordinator",
                "model": "gemini-4-neon",
                "reason": "Cross-provider handoff"
            }),
        )
        .await
        .unwrap();
    let coord = &switched["swarm"]["members"][0];
    assert_eq!(coord["provider"], "gemini");
    assert_eq!(coord["model"], "gemini-4-neon");
}

pub(super) fn init_git_repo(project: &Path) {
    fs::create_dir_all(project).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init"])
            .current_dir(project)
            .output()
            .unwrap()
            .status
            .success()
    );
    for args in [
        ["config", "user.email", "test@recode.dev"].as_slice(),
        ["config", "user.name", "Recode Test"].as_slice(),
    ] {
        assert!(
            std::process::Command::new("git")
                .args(args)
                .current_dir(project)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    fs::write(project.join("shared.txt"), "line 1\nline 2\n").unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(project)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        std::process::Command::new("git")
            .args(["commit", "-m", "initial"])
            .current_dir(project)
            .status()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn merge_member_rejects_dirty_main_workspace_without_modifying_files() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("repo");
    init_git_repo(&project);

    let mut shared = Arc::try_unwrap(crate::tests::test_state("mock", None))
        .ok()
        .unwrap();
    let dirs = crate::tests::temp_dirs(&tmp.path().join("recode-home"));
    fs::create_dir_all(&dirs.data).unwrap();
    shared.dirs_override = Some(dirs.clone());
    *shared.project_dir.write().unwrap() = project.clone();
    let state = Arc::new(shared);

    let manager = state.swarm_manager.clone();
    let rec = manager
        .create_swarm(&state, None, "Dirty guard test", false, None, None)
        .unwrap();
    let (wt_path, branch) = create_worker_worktree(&project, &dirs.data, &rec.id, "builder")
        .await
        .unwrap();
    {
        let mut guard = manager.swarms.lock().unwrap();
        let rec_mut = guard.get_mut(&rec.id).unwrap();
        let mut worker = sample_member("builder");
        worker.workspace = WorkspaceMode::Share;
        worker.worktree_path = Some(wt_path.display().to_string());
        worker.branch = Some(branch.clone());
        rec_mut.members.push(worker);
    }

    fs::write(wt_path.join("worker.txt"), "from worker\n").unwrap();
    fs::write(project.join("uncommitted.txt"), "local work\n").unwrap();

    let err = manager
        .merge_member(&state, &rec.id, "builder", None)
        .await
        .unwrap_err();
    assert!(err.error.contains("uncommitted changes"), "{err}");
    assert!(!project.join("worker.txt").exists());
    assert_eq!(
        fs::read_to_string(project.join("uncommitted.txt")).unwrap(),
        "local work\n"
    );
    remove_worker_worktree(&project, &wt_path).await;
}

#[tokio::test]
async fn merge_member_aborts_cleanly_on_conflict_and_reports_conflicting_files() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("repo");
    init_git_repo(&project);

    let mut shared = Arc::try_unwrap(crate::tests::test_state("mock", None))
        .ok()
        .unwrap();
    let dirs = crate::tests::temp_dirs(&tmp.path().join("recode-home"));
    fs::create_dir_all(&dirs.data).unwrap();
    shared.dirs_override = Some(dirs.clone());
    *shared.project_dir.write().unwrap() = project.clone();
    let state = Arc::new(shared);

    let manager = state.swarm_manager.clone();
    let rec = manager
        .create_swarm(&state, None, "Conflict abort test", false, None, None)
        .unwrap();
    let (wt_a, br_a) = create_worker_worktree(&project, &dirs.data, &rec.id, "worker-a")
        .await
        .unwrap();
    let (wt_b, br_b) = create_worker_worktree(&project, &dirs.data, &rec.id, "worker-b")
        .await
        .unwrap();
    {
        let mut guard = manager.swarms.lock().unwrap();
        let rec_mut = guard.get_mut(&rec.id).unwrap();
        for (name, wt, br) in [("worker-a", &wt_a, &br_a), ("worker-b", &wt_b, &br_b)] {
            let mut worker = sample_member(name);
            worker.workspace = WorkspaceMode::Share;
            worker.worktree_path = Some(wt.display().to_string());
            worker.branch = Some(br.clone());
            rec_mut.members.push(worker);
        }
    }

    fs::write(wt_a.join("shared.txt"), "worker-a line 1\nline 2\n").unwrap();
    fs::write(wt_b.join("shared.txt"), "worker-b line 1\nline 2\n").unwrap();

    let ok_a = manager
        .merge_member(&state, &rec.id, "worker-a", None)
        .await
        .unwrap();
    assert_eq!(ok_a["ok"], true);
    assert_eq!(
        fs::read_to_string(project.join("shared.txt")).unwrap(),
        "worker-a line 1\nline 2\n"
    );

    let err_b = manager
        .merge_member(&state, &rec.id, "worker-b", None)
        .await
        .unwrap_err();
    assert!(err_b.error.contains("aborted cleanly"), "{err_b}");
    assert!(err_b.error.contains("shared.txt"), "{err_b}");
    assert!(!project.join(".git/MERGE_HEAD").exists());
    let status_out = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&status_out.stdout)
            .trim()
            .is_empty()
    );
    assert_eq!(
        fs::read_to_string(project.join("shared.txt")).unwrap(),
        "worker-a line 1\nline 2\n"
    );

    remove_worker_worktree(&project, &wt_a).await;
    remove_worker_worktree(&project, &wt_b).await;
}
