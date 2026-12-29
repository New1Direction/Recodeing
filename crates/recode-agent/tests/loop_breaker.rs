//! Deterministic per-turn error-loop circuit breaker integration tests.

use recode_agent::{Agent, AgentError};
use recode_core::config::Limits;
use recode_core::{Block, CancellationToken, Message, Part};
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::sync::Arc;

struct Place {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
}

fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("a.txt"), "hello world\n").unwrap();
    Place { _dir: dir, root }
}

fn all_result_text(msg: &Message) -> String {
    msg.blocks
        .iter()
        .filter_map(|b| match b {
            Block::ToolResult { parts, .. } => Some(
                parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text { text } => Some(text.as_str()),
                        Part::Image { .. } => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn three_identical_patch_failures_inject_cache_safe_hint_without_mutating_prior_messages() {
    let place = place();
    let patch_step = |old: &str, new: &str| {
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [{"path": "a.txt", "old_text": old, "new_text": new}]
            }),
        )
    };
    let steps = vec![
        MockStep::tool("read_file", json!({"path": "a.txt"})),
        patch_step("missing-1", "x"),
        patch_step("missing-2", "x"),
        patch_step("missing-3", "x"),
        MockStep::tool("read_file", json!({"path": "a.txt"})),
        patch_step("hello world", "fixed"),
        MockStep::text("Done."),
    ];
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "model", &place.root, &place.root).unwrap();
    agent.turn("fix a.txt", |_| {}).await.unwrap();

    let reqs = provider.requests();
    // Request 3 sees failure #2 (no hint yet); request 4 sees failure #3 (hint appended).
    let res_fail_2 = all_result_text(reqs[3].messages.last().unwrap());
    let res_fail_3 = all_result_text(reqs[4].messages.last().unwrap());
    assert!(
        !res_fail_2.contains("[Recodeing loop-breaker]"),
        "{res_fail_2}"
    );
    assert!(
        res_fail_3.contains("[Recodeing loop-breaker]"),
        "{res_fail_3}"
    );

    // Cache-safe prefix invariant: earlier messages in req[4] equal req[3] byte-for-byte.
    assert_eq!(
        reqs[4].messages[..reqs[3].messages.len()],
        reqs[3].messages[..]
    );
    assert_eq!(
        std::fs::read_to_string(place.root.join("a.txt")).unwrap(),
        "fixed\n"
    );
}

#[tokio::test]
async fn five_identical_failures_trip_circuit_breaker_and_block_sixth_until_pivot() {
    let place = place();
    let fail_cmd = "printf x >> ran.log; echo 'error: boom' >&2; exit 1";
    let steps = vec![
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        MockStep::tool("list_files", json!({"path": "."})),
        MockStep::text("Pivoted."),
    ];
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "model", &place.root, &place.root).unwrap();
    agent.turn("run command", |_| {}).await.unwrap();

    let reqs = provider.requests();
    let res_3 = all_result_text(reqs[3].messages.last().unwrap());
    let res_5 = all_result_text(reqs[5].messages.last().unwrap());
    let res_6 = all_result_text(reqs[6].messages.last().unwrap());
    assert!(res_3.contains("[Recodeing loop-breaker]"), "{res_3}");
    assert!(res_5.contains("[Recodeing circuit-breaker]"), "{res_5}");
    assert!(res_6.contains("Blocked"), "{res_6}");

    // The 6th call was short-circuited before shell execution, so ran.log has exactly 5 x's!
    let ran = std::fs::read_to_string(place.root.join("ran.log")).unwrap();
    assert_eq!(ran, "xxxxx");
}

#[tokio::test]
async fn success_resets_streak_and_opt_in_max_identical_failures_still_stops_turn() {
    let place = place();
    let steps = vec![
        MockStep::tool("read_file", json!({"path": "missing.txt"})),
        MockStep::tool("read_file", json!({"path": "missing.txt"})),
        MockStep::tool("read_file", json!({"path": "a.txt"})),
        MockStep::tool("read_file", json!({"path": "missing.txt"})),
        MockStep::tool("read_file", json!({"path": "missing.txt"})),
        MockStep::text("OK"),
    ];
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "model", &place.root, &place.root).unwrap();
    agent.turn("check", |_| {}).await.unwrap();
    for req in provider.requests() {
        for msg in &req.messages {
            let txt = all_result_text(msg);
            assert!(!txt.contains("[Recodeing loop-breaker]"), "{txt}");
        }
    }

    // Opt-in limits.max_identical_failures still triggers fatal AgentError::Stuck at 6.
    let mut six: Vec<MockStep> = (0..6)
        .map(|_| MockStep::tool("read_file", json!({"path": "missing.txt"})))
        .collect();
    six.push(MockStep::text("Unreachable"));
    let p2 = Arc::new(MockProvider::with_steps("mock", six));
    let mut a2 = Agent::new(p2, "model", &place.root, &place.root).unwrap();
    a2.set_limits(&Limits {
        max_identical_failures: Some(6),
        ..Limits::default()
    });
    let err = a2.turn("go", |_| {}).await.unwrap_err();
    assert!(
        matches!(err, AgentError::Stuck { times: 6, .. }),
        "expected Stuck(6), got {err}"
    );
}

#[tokio::test]
async fn mid_turn_steering_clears_tripped_circuit_breaker() {
    let place = place();
    let fail_cmd = "printf x >> steer.log; echo 'error: still failing' >&2; exit 1";
    let steps = vec![
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        // After step 5 trips, steering arrives right before step 6 so step 6 runs!
        MockStep::tool("execute_command", json!({"command": fail_cmd})),
        MockStep::text("Done."),
    ];
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider, "model", &place.root, &place.root).unwrap();
    let mut polls = 0usize;
    let (choices, _receiver) = tokio::sync::mpsc::channel(1);
    agent
        .turn_observed_with_steering(
            "go",
            (|_| {}, |_| {}, |_| {}),
            (choices, None),
            || {
                polls += 1;
                if polls == 5 {
                    Some("I fixed the external dep, try again.".to_owned())
                } else {
                    None
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let ran = std::fs::read_to_string(place.root.join("steer.log")).unwrap();
    assert_eq!(ran, "xxxxxx");
}
