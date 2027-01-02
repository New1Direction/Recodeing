//! Deterministic end-to-end regression tests for error-recovery improvements in `recode-agent`:
//! 1. Repeated failed read-only commands survive interleaved reads, emit error-class hints on #2,
//!    and block redundant retries earlier (#4) — while expected `grep` no-match exits never trip.
//! 2. Pending CI check polling (`gh pr checks` exit 8 or `|| true`) tracks per-target polls across
//!    interleaved work, hints at poll #2, blocks manual re-polls after #4, and always allows `--watch`.
//! 3. Unnecessary retries: subsumed `read_file` intervals are deduplicated, sequential micro-slices
//!    emit a paging hint, and identical duplicate calls in the same reply batch execute only once.

use recode_agent::Agent;
use recode_core::{Block, Message, Part};
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Place {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("note.txt"), "hello world\n").unwrap();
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

#[cfg(unix)]
fn write_fake_bin(root: &Path, name: &str, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("fake-bin");
    fs::create_dir_all(&bin).unwrap();
    let path = bin.join(name);
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[tokio::test]
async fn repeated_failed_readonly_commands_survive_interleaved_reads_and_ignore_grep_nomatch() {
    let place = place();
    let cmd1 = "echo \"unknown flag '--filter'\" >&2; exit 2";
    let cmd2 = "echo \"unknown flag '--filter'\" >&2; exit 2";

    // Interleave `read_file` between identical zero-mutation CLI flag failures.
    let steps = vec![
        MockStep::tool("execute_command", json!({"command": cmd1})),
        MockStep::tool("read_file", json!({"path": "note.txt"})),
        MockStep::tool("execute_command", json!({"command": cmd2})),
        MockStep::tool("read_file", json!({"path": "note.txt"})),
        MockStep::tool("execute_command", json!({"command": cmd2})),
        MockStep::tool("execute_command", json!({"command": cmd2})),
        // Expected nonzero exit (grep no-match) repeated 4 times must NOT trigger loop/circuit breaker.
        MockStep::tool(
            "execute_command",
            json!({"command": "grep -n 'absent_token_1' note.txt"}),
        ),
        MockStep::tool(
            "execute_command",
            json!({"command": "grep -n 'absent_token_1' note.txt"}),
        ),
        MockStep::tool(
            "execute_command",
            json!({"command": "grep -n 'absent_token_1' note.txt"}),
        ),
        MockStep::tool(
            "execute_command",
            json!({"command": "grep -n 'absent_token_1' note.txt"}),
        ),
        MockStep::text("Recovered."),
    ];

    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "model", &place.root, &place.root).unwrap();
    agent.turn("check flags", |_| {}).await.unwrap();

    let reqs = provider.requests();
    // After 2nd failure (step index 2 -> req[3]), expect an error-class hint naming `--help`.
    let res_fail_2 = all_result_text(reqs[3].messages.last().unwrap());
    assert!(
        res_fail_2.contains("--help") && res_fail_2.contains("[Recodeing"),
        "2nd zero-mutation CLI flag failure after interleaved read should emit actionable --help hint; got:\n{res_fail_2}"
    );
    // After 3rd failure (step index 4 -> req[5]), expect circuit-breaker trip.
    let res_fail_3 = all_result_text(reqs[5].messages.last().unwrap());
    assert!(
        res_fail_3.contains("[Recodeing circuit-breaker]"),
        "3rd zero-mutation failure should trip circuit breaker; got:\n{res_fail_3}"
    );
    // 4th attempt (step index 5 -> req[6]) must be blocked immediately.
    let res_fail_4 = all_result_text(reqs[6].messages.last().unwrap());
    assert!(
        res_fail_4.contains("Blocked"),
        "4th zero-mutation failure should be blocked; got:\n{res_fail_4}"
    );

    // Grep no-match calls (steps 6..=9 -> reqs[7..=10]) must NEVER trip loop/circuit breaker.
    for req in &reqs[7..=10] {
        let txt = all_result_text(req.messages.last().unwrap());
        assert!(
            !txt.contains("[Recodeing loop-breaker]")
                && !txt.contains("[Recodeing circuit-breaker]"),
            "expected grep no-match exit 1 must not trigger loop/circuit breaker; got:\n{txt}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn pending_ci_polling_hints_and_blocks_interleaved_polls_while_allowing_watch() {
    let place = place();
    let log_dir = tempfile::tempdir().unwrap();
    let count_file = log_dir.path().join("gh_calls.log");
    let script = format!(
        "#!/bin/sh\nprintf '1\\n' >> '{}'\ncase \"$*\" in\n  *--watch*)\n    echo 'All checks were successful'\n    exit 0\n    ;;\n  *)\n    printf '⣾\\nSome checks are still pending\\nbuild\\tpending\\t1m\\n'\n    exit 8\n    ;;\nesac\n",
        count_file.display()
    );
    let bin = write_fake_bin(log_dir.path(), "gh", &script);
    let poll_cmd = format!(
        "PATH=\"{}:$PATH\" gh pr checks 48 -R owner/repo 2>&1 || true",
        bin.display()
    );
    let watch_cmd = format!(
        "PATH=\"{}:$PATH\" gh pr checks 48 -R owner/repo --watch --interval 60",
        bin.display()
    );

    let steps = vec![
        MockStep::tool("execute_command", json!({"command": poll_cmd})),
        MockStep::tool("read_file", json!({"path": "note.txt"})),
        MockStep::tool("execute_command", json!({"command": poll_cmd})),
        MockStep::tool("read_file", json!({"path": "note.txt"})),
        MockStep::tool("execute_command", json!({"command": poll_cmd})),
        MockStep::tool("execute_command", json!({"command": poll_cmd})),
        // 5th manual poll must be blocked without spawning gh!
        MockStep::tool("execute_command", json!({"command": poll_cmd})),
        // Switching to `--watch` must be allowed and succeed!
        MockStep::tool("execute_command", json!({"command": watch_cmd})),
        MockStep::text("CI green."),
    ];

    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "model", &place.root, &place.root).unwrap();
    agent.turn("check PR 48", |_| {}).await.unwrap();

    let reqs = provider.requests();
    let res_poll_2 = all_result_text(reqs[3].messages.last().unwrap());
    assert!(
        res_poll_2.contains("[Recodeing ci-watch]") && res_poll_2.contains("--watch"),
        "2nd pending CI poll (even with `|| true` & interleaved read) must emit --watch hint; got:\n{res_poll_2}"
    );
    let res_poll_5 = all_result_text(reqs[7].messages.last().unwrap());
    assert!(
        res_poll_5.contains("Blocked") && res_poll_5.contains("--watch"),
        "5th manual pending CI poll must be blocked; got:\n{res_poll_5}"
    );
    let res_watch = all_result_text(reqs[8].messages.last().unwrap());
    assert!(
        res_watch.contains("All checks were successful"),
        "--watch must bypass the manual-poll block and succeed; got:\n{res_watch}"
    );

    // Fake `gh` ran 4 manual polls + 1 watch = 5 times (the 5th manual poll did NOT execute).
    let lines = fs::read_to_string(&count_file).unwrap().lines().count();
    assert_eq!(lines, 5, "blocked 5th manual CI poll must not spawn gh");
}

#[tokio::test]
async fn unnecessary_retries_dedup_subsumed_reads_nudge_micro_slices_and_dedup_same_batch_calls() {
    let place = place();
    // Create a 400-line file (~16 KB) so both slices exceed MIN_DEDUP_BYTES (1024).
    let big_body: String = (1..=400)
        .map(|i| format!("pub fn item_{i:03}() -> usize {{ {i} + 1000 }}\n"))
        .collect();
    fs::write(place.root.join("big.rs"), &big_body).unwrap();

    let counter = place.root.join("batch_dup.log");
    let dup_cmd = format!("printf 'x\\n' >> '{}'; echo ok", counter.display());

    let steps = vec![
        // 1. Read lines 1..=200 of big.rs
        MockStep::tool(
            "read_file",
            json!({"path": "big.rs", "offset": 1, "limit": 200}),
        ),
        // 2. Re-read strictly subsumed lines 40..=140 (same unchanged file!)
        MockStep::tool(
            "read_file",
            json!({"path": "big.rs", "offset": 40, "limit": 100}),
        ),
        // 3-5. Read 3 disjoint small slices (<=100 lines each) of a >=300-line file
        MockStep::tool(
            "read_file",
            json!({"path": "big.rs", "offset": 201, "limit": 50}),
        ),
        MockStep::tool(
            "read_file",
            json!({"path": "big.rs", "offset": 251, "limit": 50}),
        ),
        MockStep::tool(
            "read_file",
            json!({"path": "big.rs", "offset": 301, "limit": 50}),
        ),
        // 6. Emit TWO identical execute_command calls in the exact same reply batch!
        MockStep::tool("execute_command", json!({"command": dup_cmd}))
            .tool_call("execute_command", json!({"command": dup_cmd})),
        MockStep::text("Finished."),
    ];

    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "model", &place.root, &place.root).unwrap();
    agent.turn("inspect big.rs", |_| {}).await.unwrap();

    let reqs = provider.requests();
    // Subsumed slice (step 2 -> req[2]) must be compacted to an unchanged pointer.
    let res_subsumed = all_result_text(reqs[2].messages.last().unwrap());
    assert!(
        res_subsumed.contains("unchanged") && res_subsumed.len() < 400,
        "subsumed unchanged read_file slice should be deduplicated; got len={}:\n{}",
        res_subsumed.len(),
        &res_subsumed[..res_subsumed.len().min(300)]
    );

    // 3rd consecutive small slice (step 5 -> req[5]) must append a micro-slice hint.
    let res_micro = all_result_text(reqs[5].messages.last().unwrap());
    assert!(
        res_micro.contains("[Recodeing read-hint]"),
        "3rd consecutive small slice of a large file should emit a read-hint; got:\n{}",
        &res_micro[res_micro.len().saturating_sub(300)..]
    );

    // Same-batch duplicate execute_command must execute only ONCE on disk.
    let count = fs::read_to_string(&counter).unwrap().lines().count();
    assert_eq!(
        count, 1,
        "identical duplicate execute_command in the same batch must execute only once"
    );
    let res_batch = all_result_text(reqs[6].messages.last().unwrap());
    assert!(
        res_batch.contains("duplicate call"),
        "duplicate batch call should return a deduplicated pointer; got:\n{res_batch}"
    );
}
