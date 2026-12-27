//! End-to-End Verification Gates (Gates 2, 3, 4, 5) for Recodeing "Walk Away" Edition.
//!
//! Exercises the real `recode-kernel` spend invariants, `recode-gate`, loopback `orbd` egress
//! proxy, `recode-store` SQLite checkpointing + crash/relaunch hydration, isolated Git worktrees,
//! zero-config local provider detection, Climb Race Mode, Pressings Proof Card PNG export, and
//! 10-stream concurrent load.

use recode_core::walkaway::{OverrideScope, PolicyVerdict, RunEvent, WalkAwayRunState};
use recode_server::walkaway::{
    FinishLineRequest, FixtureConfig, LaunchWalkAwayRequest, MAX_RING_BYTES, MAX_RING_LINES,
    RaceArmSpec, WalkAwayManager, WalkAwayRunView, detect_local_providers_with,
};
use recode_store::Store;
use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn init_test_git_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.name", "Test Dev"]);
    run_git(&["config", "user.email", "dev@recodeing.test"]);
    std::fs::write(dir.path().join("README.md"), "# Recodeing Test Repo\n").expect("write readme");
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "Initial commit"]);
    // Leave an uncommitted dirty file in main checkout to prove Walk Away never touches it.
    std::fs::write(
        dir.path().join("DIRTY_MAIN.txt"),
        "do not touch my dirty work\n",
    )
    .expect("write dirty main");
    dir
}

async fn wait_for_run_state(
    mgr: &WalkAwayManager,
    run_id: &str,
    expected: &[WalkAwayRunState],
    timeout_secs: u64,
) -> WalkAwayRunView {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if let Some(detail) = mgr.get_run(run_id)
            && expected.contains(&detail.run.state)
        {
            return detail.run;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for run `{run_id}` to reach {:?}; current={:?}",
            expected,
            mgr.get_run(run_id).map(|d| d.run.state)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Gate 2 — Runaway Loop Fuse Test (End-to-End + Crash/Relaunch Checkpoint Hydration).
#[tokio::test]
async fn gate2_runaway_loop_trips_fuse_persists_checkpoint_and_resumes_to_completed() {
    let repo = init_test_git_repo();
    let data = tempfile::tempdir().expect("data dir");

    let run_id: String;
    let worktree_path: String;
    let branch: String;

    // Phase A: Launch runaway fixture past a $0.10 hard cap (5 steps @ $0.03 each = $0.15 needed).
    {
        let mgr = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));
        let launched = mgr
            .launch(
                repo.path(),
                LaunchWalkAwayRequest {
                    prompt: "Refactor retry loop until clean".to_string(),
                    spend_cap_micro_usd: Some(100_000), // $0.10 HARD CAP
                    egress_profile: Some("offline".to_string()),
                    provider: Some("fixture".to_string()),
                    model: Some("fixture-loop".to_string()),
                    fixture: Some(FixtureConfig {
                        scenario: "runaway_loop".to_string(),
                        total_steps: 5,
                        step_cost_micro_usd: 30_000, // $0.03 per step -> halts after step 3 ($0.09)
                        step_delay_ms: 5,
                        ..FixtureConfig::default()
                    }),
                    ..LaunchWalkAwayRequest::default()
                },
            )
            .await
            .expect("launch runaway fixture");
        assert_eq!(launched.len(), 1);
        run_id = launched[0].id.clone();
        worktree_path = launched[0].worktree_path.clone();
        branch = launched[0].branch.clone();

        let blown = wait_for_run_state(&mgr, &run_id, &[WalkAwayRunState::FuseBlown], 10).await;
        assert_eq!(blown.state, WalkAwayRunState::FuseBlown);
        assert!(blown.fuse.tripped, "fuse must report tripped");
        assert_eq!(
            blown.fuse.spent_micro_usd,
            Some(90_000),
            "must halt cleanly at $0.09 before 4th step would hit $0.12 > $0.10"
        );
        assert_eq!(blown.fuse.cap_micro_usd, 100_000);
        assert!(
            blown
                .last_tool_call
                .as_deref()
                .unwrap_or("")
                .contains("step_3"),
            "last completed tool call should be step 3, got {:?}",
            blown.last_tool_call
        );
        let cp = blown.checkpoint.as_ref().expect("checkpoint persisted");
        assert_eq!(cp.completed_requests, 3);
        assert_eq!(cp.spent_micro_usd, Some(90_000));
        assert_eq!(cp.worktree_path, worktree_path);
        mgr.shutdown_all();
    }

    // Verify `recode-store` directly persisted the `FUSE_BLOWN` checkpoint and append-only events.
    {
        let store = Store::open(data.path().join("walkaway.db")).expect("open store");
        let stored = store
            .get_walkaway_run(&run_id)
            .expect("query")
            .expect("stored run");
        assert_eq!(stored.state, WalkAwayRunState::FuseBlown);
        assert_eq!(stored.spent_micro_usd, Some(90_000));
        assert!(stored.checkpoint.is_some());
        let events = store.list_walkaway_events(&run_id, 0, 200).expect("events");
        assert!(
            events
                .iter()
                .any(|e| matches!(e.event, RunEvent::FuseTripped { .. })),
            "store must contain FuseTripped event"
        );
    }

    // Phase B: Simulate quitting & reopening Field (brand-new WalkAwayManager hydrated from SQLite).
    let reopened = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));
    let hydrated = reopened
        .get_run(&run_id)
        .expect("hydrated run must survive restart")
        .run;
    assert_eq!(hydrated.state, WalkAwayRunState::FuseBlown);
    assert_eq!(hydrated.fuse.spent_micro_usd, Some(90_000));
    assert_eq!(hydrated.fuse.cap_micro_usd, 100_000);

    // Monotonic kernel invariant: non-higher cap bump ($0.10) must be refused by recode-kernel.
    assert!(
        reopened
            .bump_cap_and_resume(&run_id, 100_000, None)
            .await
            .is_err(),
        "recode-kernel must refuse non-higher cap bump"
    );

    // Bump cap to $0.25 (250_000 micro-USD) and resume exact worktree/session to COMPLETED.
    let resumed = reopened
        .bump_cap_and_resume(
            &run_id,
            250_000,
            Some(FixtureConfig {
                scenario: "runaway_loop".to_string(),
                total_steps: 5,
                step_cost_micro_usd: 30_000,
                step_delay_ms: 5,
                ..FixtureConfig::default()
            }),
        )
        .await
        .expect("bump cap to $0.25 and resume");
    assert_eq!(resumed.state, WalkAwayRunState::Resumed);
    assert_eq!(resumed.fuse.cap_micro_usd, 250_000);

    let done = wait_for_run_state(&reopened, &run_id, &[WalkAwayRunState::Completed], 10).await;
    assert_eq!(done.state, WalkAwayRunState::Completed);
    assert_eq!(done.branch, branch);
    assert_eq!(done.worktree_path, worktree_path);
    assert_eq!(
        done.fuse.spent_micro_usd,
        Some(150_000),
        "exact cumulative spend across halt + resume must equal 5 * $0.03 = $0.15"
    );
    assert_eq!(done.fuse.cap_micro_usd, 250_000);

    // Verify all 5 steps were written in the exact same isolated worktree.
    let artifact = std::fs::read_to_string(Path::new(&worktree_path).join("walkaway_artifact.txt"))
        .expect("worktree artifact");
    assert_eq!(artifact.lines().count(), 5);
    // Main checkout's dirty file must be 100% untouched.
    assert_eq!(
        std::fs::read_to_string(repo.path().join("DIRTY_MAIN.txt")).expect("dirty main"),
        "do not touch my dirty work\n"
    );
    reopened.shutdown_all();
}

/// Gate 3 — Egress Containment Test (End-to-End `orbd` Live Allow/Block + Non-Fatal Denial +
/// `AllowOnce` Override Persisted in `recode-store` + `recode-gate` Clipping).
#[tokio::test]
async fn gate3_egress_containment_blocks_non_fatally_updates_pill_and_persists_allow_once() {
    let repo = init_test_git_repo();
    let data = tempfile::tempdir().expect("data dir");
    let mgr = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));

    // Spawn a local loopback echo server so Gate 3 tests real HTTP proxy containment offline.
    let upstream = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind upstream");
    let upstream_addr = upstream.local_addr().expect("addr");
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = upstream.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nallowed",
                    )
                    .await;
            });
        }
    });

    let mut upstreams = HashMap::new();
    upstreams.insert("allowed.gate3.test".to_string(), upstream_addr.to_string());
    upstreams.insert("blocked.gate3.test".to_string(), upstream_addr.to_string());

    let launched = mgr
        .launch(
            repo.path(),
            LaunchWalkAwayRequest {
                prompt: "Fetch docs and adapt offline when blocked".to_string(),
                spend_cap_micro_usd: Some(1_000_000), // $1.00
                egress_profile: Some("custom".to_string()),
                custom_allowlist: vec!["allowed.gate3.test".to_string()],
                provider: Some("fixture".to_string()),
                model: Some("fixture-egress".to_string()),
                test_upstreams: upstreams,
                fixture: Some(FixtureConfig {
                    scenario: "egress_probe".to_string(),
                    total_steps: 2,
                    step_cost_micro_usd: 10_000,
                    step_delay_ms: 5,
                    probe_urls: vec![
                        "http://allowed.gate3.test/docs".to_string(),
                        "http://blocked.gate3.test/exfil".to_string(),
                    ],
                    gated_command: Some("rm -rf /tmp/recode-gate-test".to_string()),
                    ..FixtureConfig::default()
                }),
                ..LaunchWalkAwayRequest::default()
            },
        )
        .await
        .expect("launch egress probe");

    let run_id = launched[0].id.clone();
    let done = wait_for_run_state(&mgr, &run_id, &[WalkAwayRunState::Completed], 10).await;

    // Runner completed cleanly (non-fatal containment!) with exact pill counts: 1 allowed · 1 blocked.
    assert_eq!(done.state, WalkAwayRunState::Completed);
    assert_eq!(done.egress_allowed, 1);
    assert_eq!(done.egress_blocked, 1);
    assert!(
        done.gate_blocked >= 1,
        "recode-gate should record at least 1 gated shell interception"
    );

    // Inspectable Audit Drawer displays exact blocked host.
    let blocked_entries = mgr
        .get_audit(&run_id, Some("BLOCKED"))
        .expect("audit entries");
    assert_eq!(blocked_entries.len(), 1);
    assert_eq!(blocked_entries[0].target, "blocked.gate3.test");
    assert_eq!(blocked_entries[0].verdict, PolicyVerdict::Blocked);

    // Apply `Allow once` override -> allows next call once, then re-locks automatically!
    mgr.apply_override(
        &run_id,
        "orbd",
        "blocked.gate3.test",
        OverrideScope::AllowOnce,
    )
    .expect("apply allow_once");

    let (status_once, body_once) = mgr
        .probe_through_run_proxy(&run_id, "http://blocked.gate3.test/once")
        .await
        .expect("probe after allow_once");
    assert_eq!(status_once, 200);
    assert_eq!(body_once, "allowed");

    let (status_relocked, body_relocked) = mgr
        .probe_through_run_proxy(&run_id, "http://blocked.gate3.test/relocked")
        .await
        .expect("probe after ticket spent");
    assert_eq!(status_relocked, 403);
    assert!(body_relocked.contains("egress_blocked"));

    // Verify `AllowOnce` override persisted append-only into `recode-store`.
    let store = Store::open(data.path().join("walkaway.db")).expect("open store");
    let events = store.list_walkaway_events(&run_id, 0, 200).expect("events");
    assert!(
        events.iter().any(|e| matches!(
            &e.event,
            RunEvent::PolicyOverride {
                source,
                target,
                scope: OverrideScope::AllowOnce,
                ..
            } if source == "orbd" && target == "blocked.gate3.test"
        )),
        "AllowOnce override must be persisted in recode-store"
    );
    mgr.shutdown_all();
}

/// Gate 4 — Cold-Start Onboarding & One-Button Finish Line (Zero Prior Config).
#[tokio::test]
async fn gate4_cold_start_detection_isolated_worktree_diff_and_local_commit_finish_line() {
    use std::os::unix::fs::PermissionsExt;

    let fake_home = tempfile::tempdir().expect("fake home");
    let bin_dir = fake_home.path().join(".local/bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    for cli in ["claude", "codex", "opencode"] {
        let p = bin_dir.join(cli);
        std::fs::write(&p, "#!/bin/sh\necho ready\n").expect("write shim");
        let mut perms = std::fs::metadata(&p).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&p, perms).expect("chmod");
    }
    std::fs::create_dir_all(fake_home.path().join(".claude")).expect("mkdir .claude");
    std::fs::write(
        fake_home.path().join(".claude/.credentials.json"),
        "{\"session\":true}",
    )
    .expect("claude auth");
    std::fs::create_dir_all(fake_home.path().join(".codex")).expect("mkdir .codex");
    std::fs::write(
        fake_home.path().join(".codex/auth.json"),
        "{\"session\":true}",
    )
    .expect("codex auth");
    std::fs::create_dir_all(fake_home.path().join(".local/share/opencode"))
        .expect("mkdir opencode");
    std::fs::write(
        fake_home.path().join(".local/share/opencode/auth.json"),
        "{\"session\":true}",
    )
    .expect("opencode auth");

    // 1. Cold-start detection with zero prior user config detects all 3 CLIs.
    let report = detect_local_providers_with(Some(fake_home.path()), Some(&[bin_dir]));
    assert!(report.zero_config_ready);
    assert!(report.git_available);
    for id in ["claude", "codex", "opencode"] {
        let p = report
            .providers
            .iter()
            .find(|x| x.id == id)
            .expect("provider");
        assert!(
            p.installed && p.auth_detected && p.ready,
            "{id} must be ready"
        );
    }

    // 2. Provision isolated Git worktree, inspect inline diff, dry-run receipt, and local commit.
    let repo = init_test_git_repo();
    let data = tempfile::tempdir().expect("data dir");
    let mgr = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));

    let launched = mgr
        .launch(
            repo.path(),
            LaunchWalkAwayRequest {
                prompt: "Add healthcheck endpoint".to_string(),
                spend_cap_micro_usd: Some(1_000_000),
                egress_profile: Some("offline".to_string()),
                provider: Some("fixture".to_string()),
                model: Some("fixture-quick".to_string()),
                fixture: Some(FixtureConfig {
                    scenario: "quick_edit".to_string(),
                    total_steps: 2,
                    step_cost_micro_usd: 15_000,
                    step_delay_ms: 5,
                    ..FixtureConfig::default()
                }),
                ..LaunchWalkAwayRequest::default()
            },
        )
        .await
        .expect("launch quick edit");
    let run_id = launched[0].id.clone();
    let done = wait_for_run_state(&mgr, &run_id, &[WalkAwayRunState::Completed], 10).await;
    assert!(
        done.branch.starts_with("recode/add-healthcheck-endpoint-"),
        "deterministic branch name without LLM call: {}",
        done.branch
    );

    let diff = mgr.get_diff(&run_id).expect("inline diff");
    assert!(
        diff.changed_files
            .contains(&"walkaway_artifact.txt".to_string())
    );
    assert!(diff.added >= 2);

    // Dry-run Finish Line previews pre-filled commit + PR receipt without mutating git.
    let dry = mgr
        .finish_run(
            &run_id,
            &FinishLineRequest {
                dry_run: true,
                ..FinishLineRequest::default()
            },
        )
        .expect("dry run");
    assert!(dry.ok && dry.dry_run);
    assert!(dry.pr_body.contains("$0.03 / $1.00"));
    assert!(dry.pr_body.contains("orbd"));

    // Local commit Finish Line commits cleanly on isolated branch.
    let committed = mgr
        .finish_run(
            &run_id,
            &FinishLineRequest {
                local_commit_only: true,
                ..FinishLineRequest::default()
            },
        )
        .expect("local commit");
    assert!(committed.ok && !committed.dry_run);
    assert!(committed.commit_sha.is_some());

    // Archive & prune deletes worktree directory cleanly without touching dirty main checkout.
    let wt_path = Path::new(&done.worktree_path).to_path_buf();
    assert!(wt_path.exists());
    assert!(mgr.archive_and_prune(&run_id).expect("archive and prune"));
    assert!(!wt_path.exists(), "pruned worktree folder must be removed");
    assert!(
        repo.path().join("DIRTY_MAIN.txt").exists(),
        "dirty main checkout must remain completely untouched"
    );
}

/// Gate 5A — 2-Model Climb Race Mode + Pressings Proof Card + Secret-Scrubbed Retina PNG Export
/// + Pick Winner & Discard Loser Worktree.
#[tokio::test]
async fn gate5a_climb_race_proof_card_png_has_zero_leaked_secrets_and_discards_loser_worktree() {
    let repo = init_test_git_repo();
    let data = tempfile::tempdir().expect("data dir");
    let mgr = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));

    let canary = "sk-ant-api03-NEVERLEAKSECRET9876543210 /Users/secretdev/private-repo";
    let launched = mgr
        .launch(
            repo.path(),
            LaunchWalkAwayRequest {
                prompt: "Implement fast rate limiter".to_string(),
                spend_cap_micro_usd: Some(2_000_000),
                egress_profile: Some("offline".to_string()),
                race_mode: true,
                race_arms: vec![
                    RaceArmSpec {
                        provider: "claude".to_string(),
                        model: "claude-sonnet-4-5".to_string(),
                        fixture: Some(FixtureConfig {
                            scenario: "race_arm".to_string(),
                            total_steps: 2,
                            step_cost_micro_usd: 25_000,
                            step_delay_ms: 5,
                            climb_score_hint: Some(95.5),
                            secret_canary: Some(canary.to_string()),
                            ..FixtureConfig::default()
                        }),
                    },
                    RaceArmSpec {
                        provider: "codex".to_string(),
                        model: "gpt-5.2-codex".to_string(),
                        fixture: Some(FixtureConfig {
                            scenario: "race_arm".to_string(),
                            total_steps: 2,
                            step_cost_micro_usd: 40_000,
                            step_delay_ms: 15,
                            climb_score_hint: Some(82.0),
                            secret_canary: Some(canary.to_string()),
                            ..FixtureConfig::default()
                        }),
                    },
                ],
                ..LaunchWalkAwayRequest::default()
            },
        )
        .await
        .expect("launch race");
    assert_eq!(launched.len(), 2);
    assert_eq!(launched[0].race_id, launched[1].race_id);
    assert_ne!(launched[0].worktree_path, launched[1].worktree_path);

    let arm_a = wait_for_run_state(&mgr, &launched[0].id, &[WalkAwayRunState::Completed], 10).await;
    let arm_b = wait_for_run_state(&mgr, &launched[1].id, &[WalkAwayRunState::Completed], 10).await;

    // Wait briefly so race scoring publishes onto both Proof Cards.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let card = mgr.get_proof_card(&arm_a.id).expect("proof card ready");
    assert!(
        card.pressing_id.is_some(),
        "Proof Card must auto-publish in Pressings"
    );
    let race = card.race.as_ref().expect("Climb race payload attached");
    assert_eq!(race.arms.len(), 2);
    assert_eq!(race.winner_run_id.as_deref(), Some(arm_a.id.as_str()));
    assert!(race.cost_delta_micro_usd.is_some());

    // Render retina PNG and HTML, verifying valid non-empty PNG + ZERO leaked secrets or user paths.
    let png = mgr.render_proof_png(&arm_a.id).expect("render PNG");
    assert!(png.len() > 2_000);
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let html = mgr.render_proof_html(&arm_a.id).expect("render HTML");
    for secret_piece in ["sk-ant-api03-NEVERLEAK", "/Users/secretdev"] {
        assert!(!html.contains(secret_piece), "HTML leaked `{secret_piece}`");
        assert!(
            !card.diff_excerpt.contains(secret_piece),
            "Proof Card JSON leaked `{secret_piece}`"
        );
        assert!(
            !String::from_utf8_lossy(&png).contains(secret_piece),
            "PNG bytes leaked `{secret_piece}`"
        );
    }

    // Pick Winner & Discard Loser Worktree.
    let winner_wt = Path::new(&arm_a.worktree_path).to_path_buf();
    let loser_wt = Path::new(&arm_b.worktree_path).to_path_buf();
    assert!(winner_wt.exists() && loser_wt.exists());

    let picked = mgr.pick_race_winner(&arm_a.id).expect("pick winner");
    assert_eq!(
        picked
            .race
            .as_ref()
            .and_then(|r| r.winner_run_id.as_deref()),
        Some(arm_a.id.as_str())
    );
    assert!(winner_wt.exists(), "winner worktree must remain intact");
    assert!(
        !loser_wt.exists(),
        "loser worktree must be cleanly discarded & pruned"
    );
    mgr.shutdown_all();
}

/// Gate 5B — 10-Stream Concurrent Load (Bounded Ring Buffers, Zero Dropped Final Events).
#[tokio::test]
async fn gate5b_ten_concurrent_streaming_runs_bound_memory_and_drop_zero_final_events() {
    let repo = init_test_git_repo();
    let data = tempfile::tempdir().expect("data dir");
    let mgr = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));
    let mut rx = mgr.subscribe();

    let tasks: Vec<String> = (1..=10)
        .map(|i| format!("Parallel stream load task #{i}"))
        .collect();

    let started = Instant::now();
    let launched = mgr
        .launch(
            repo.path(),
            LaunchWalkAwayRequest {
                tasks,
                spend_cap_micro_usd: Some(5_000_000),
                egress_profile: Some("offline".to_string()),
                provider: Some("fixture".to_string()),
                model: Some("fixture-load".to_string()),
                fixture: Some(FixtureConfig {
                    scenario: "stream_load".to_string(),
                    total_steps: 4,
                    step_cost_micro_usd: 5_000,
                    step_delay_ms: 5,
                    stream_chunks: 240, // 240 * 10 = 2,400 concurrent chunks
                    ..FixtureConfig::default()
                }),
                ..LaunchWalkAwayRequest::default()
            },
        )
        .await
        .expect("launch 10-stream batch");
    assert_eq!(launched.len(), 10);

    let expected_ids: HashSet<String> = launched.iter().map(|r| r.id.clone()).collect();
    let mut completed_events: HashSet<String> = HashSet::new();
    let deadline = Instant::now() + Duration::from_secs(20);

    while completed_events.len() < 10 && Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            Ok(Ok(RunEvent::StateChanged {
                run_id,
                to: WalkAwayRunState::Completed,
                ..
            })) => {
                if expected_ids.contains(&run_id) {
                    completed_events.insert(run_id);
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(_)) => {
                // Even if a slow subscriber lags on noisy output chunks, verify runs directly.
                for id in &expected_ids {
                    if let Some(d) = mgr.get_run(id)
                        && d.run.state == WalkAwayRunState::Completed
                    {
                        completed_events.insert(id.clone());
                    }
                }
            }
            Err(_) => {
                for id in &expected_ids {
                    if let Some(d) = mgr.get_run(id)
                        && d.run.state == WalkAwayRunState::Completed
                    {
                        completed_events.insert(id.clone());
                    }
                }
            }
        }
    }

    let elapsed = started.elapsed();
    assert_eq!(
        completed_events.len(),
        10,
        "all 10 concurrent runs must reach COMPLETED without dropping terminal state"
    );

    // Verify bounded ring buffer memory and unique isolated worktrees for all 10 runs.
    let mut branches = HashSet::new();
    for id in &expected_ids {
        let detail = mgr.get_run(id).expect("run detail");
        assert_eq!(detail.run.state, WalkAwayRunState::Completed);
        assert!(detail.transcript.len() <= MAX_RING_LINES);
        let total_bytes: usize = detail.transcript.iter().map(|l| l.text.len()).sum();
        assert!(total_bytes <= MAX_RING_BYTES);
        assert!(detail.run.proof_card.is_some());
        assert!(branches.insert(detail.run.branch.clone()));
    }
    eprintln!(
        "Gate 5B metric: 10 concurrent streaming worktree runs completed in {}ms (all 10 Proof Cards ready, bounded ring buffers verified)",
        elapsed.as_millis()
    );
    mgr.shutdown_all();
}
