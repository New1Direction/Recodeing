//! Deterministic trace-calibrated error-recovery benchmark (zero paid model calls).
//!
//! Replays real failure patterns mined from the training ZIP through Recodeing's actual `Agent`,
//! `LoopBreaker`, `ReadSliceCache`, `patch`, and `execute_command` pipeline using deterministic
//! reactive policies. Runs BOTH a baseline-behavior control and the improved recovery behavior
//! for every scenario, measuring tool calls saved, completion rate, wall-clock latency, and
//! trace-calibrated recovery time (11.89s median inter-batch cycle from the training ZIP).

use recode_agent::Agent;
use recode_core::{
    Block, CancellationToken, Completion, EventStream, LlmError, Message, ModelCaps, ModelRequest,
    Part, Provider, StopReason, StreamEvent, Usage,
};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Median inter-batch cycle duration (LLM think + tool execution) across 9,731 inter-batch
/// transitions in `~/traces/training/tool-traces-20261231T001746Z-20270102T001746Z.zip`.
const TRACE_MEDIAN_CYCLE_SECS: f64 = 11.89;

type DecideFn = Box<dyn FnMut(usize, &str) -> Vec<Block> + Send>;

struct ReactiveProvider {
    next_id: AtomicUsize,
    decide: Mutex<DecideFn>,
}

impl ReactiveProvider {
    fn new(decide: impl FnMut(usize, &str) -> Vec<Block> + Send + 'static) -> Arc<Self> {
        Arc::new(Self {
            next_id: AtomicUsize::new(1),
            decide: Mutex::new(Box::new(decide)),
        })
    }
}

fn last_tool_result_text(messages: &[Message]) -> String {
    let Some(last) = messages.last() else {
        return String::new();
    };
    last.blocks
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

fn extract_review_id(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Review ID:") {
            let id = rest.trim();
            if id.len() == 64 {
                return Some(id.to_owned());
            }
        }
    }
    None
}

#[async_trait::async_trait]
impl Provider for ReactiveProvider {
    fn family(&self) -> &'static str {
        "reactive-bench"
    }
    fn connection(&self) -> &str {
        "reactive-bench"
    }
    fn caps(&self, _model: &str) -> ModelCaps {
        ModelCaps::default()
    }
    async fn stream(
        &self,
        request: ModelRequest,
        _cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        let step = self.next_id.fetch_add(1, Ordering::Relaxed);
        let prev = last_tool_result_text(&request.messages);
        let blocks = {
            let mut guard = self.decide.lock().unwrap();
            guard(step, &prev)
        };
        let has_tools = blocks.iter().any(|b| matches!(b, Block::ToolCall { .. }));
        let completion = Completion {
            message: Message::assistant(blocks),
            stop: if has_tools {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            },
            usage: Usage::default(),
            served_by: None,
        };
        Ok(Box::pin(futures_util::stream::iter(vec![
            Ok(StreamEvent::Start {
                model: "reactive-bench".into(),
            }),
            Ok(StreamEvent::Done {
                completion: Box::new(completion),
            }),
        ])))
    }
}

#[cfg(unix)]
fn write_fake_bin(dir: &Path, name: &str, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("fake-bin");
    fs::create_dir_all(&bin).unwrap();
    let path = bin.join(name);
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[derive(Debug)]
struct BenchRow {
    scenario: &'static str,
    baseline_calls: usize,
    improved_calls: usize,
    baseline_completed: bool,
    improved_completed: bool,
    baseline_ms: u128,
    improved_ms: u128,
}

#[cfg(unix)]
async fn run_stale_edit_case(use_inline_snippet: bool) -> (usize, bool, u128) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("worker.rs");
    fs::write(
        &file,
        "fn handle_job(limit: u32) -> u32 {\n    limit + 1\n}\n",
    )
    .unwrap();
    let file_clone = file.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = calls.clone();
    let phase = Arc::new(AtomicUsize::new(0));
    let phase_c = phase.clone();

    let provider = ReactiveProvider::new(move |step, prev| {
        let p = phase_c.load(Ordering::Relaxed);
        if p == 0 {
            phase_c.store(1, Ordering::Relaxed);
            calls_c.fetch_add(1, Ordering::Relaxed);
            return vec![Block::ToolCall {
                id: format!("s1_{step}"),
                name: "patch".into(),
                input: json!({
                    "dry_run": true,
                    "edits": [{"path": "worker.rs", "old_text": "fn handle_job(limit: u32) -> u32 {\n    limit + 1\n}", "new_text": "fn handle_job(limit: u32) -> u32 {\n    limit + 2\n}"}]
                }),
            }];
        }
        if p == 1 {
            let rid = extract_review_id(prev).expect("review_id");
            fs::write(
                &file_clone,
                "fn handle_job(limit: u64) -> u64 {\n    limit + 10\n}\n",
            )
            .unwrap();
            phase_c.store(2, Ordering::Relaxed);
            calls_c.fetch_add(1, Ordering::Relaxed);
            return vec![Block::ToolCall {
                id: format!("s1_{step}"),
                name: "patch".into(),
                input: json!({
                    "dry_run": false,
                    "review_id": rid,
                    "edits": [{"path": "worker.rs", "old_text": "fn handle_job(limit: u32) -> u32 {\n    limit + 1\n}", "new_text": "fn handle_job(limit: u32) -> u32 {\n    limit + 2\n}"}]
                }),
            }];
        }
        if p == 2 {
            calls_c.fetch_add(1, Ordering::Relaxed);
            if use_inline_snippet {
                assert!(prev.contains("fn handle_job(limit: u64) -> u64"));
                phase_c.store(4, Ordering::Relaxed);
                return vec![Block::ToolCall {
                    id: format!("s1_{step}"),
                    name: "patch".into(),
                    input: json!({
                        "dry_run": true,
                        "edits": [{"path": "worker.rs", "old_text": "fn handle_job(limit: u64) -> u64 {\n    limit + 10\n}", "new_text": "fn handle_job(limit: u64) -> u64 {\n    limit + 20\n}"}]
                    }),
                }];
            }
            // Baseline pre-fix Err(_) discarded current text, forcing a read_file round-trip.
            phase_c.store(3, Ordering::Relaxed);
            return vec![Block::ToolCall {
                id: format!("s1_{step}"),
                name: "read_file".into(),
                input: json!({"path": "worker.rs"}),
            }];
        }
        if p == 3 {
            phase_c.store(4, Ordering::Relaxed);
            calls_c.fetch_add(1, Ordering::Relaxed);
            return vec![Block::ToolCall {
                id: format!("s1_{step}"),
                name: "patch".into(),
                input: json!({
                    "dry_run": true,
                    "edits": [{"path": "worker.rs", "old_text": "fn handle_job(limit: u64) -> u64 {\n    limit + 10\n}", "new_text": "fn handle_job(limit: u64) -> u64 {\n    limit + 20\n}"}]
                }),
            }];
        }
        if p == 4 {
            let rid = extract_review_id(prev).expect("fresh review_id");
            phase_c.store(5, Ordering::Relaxed);
            calls_c.fetch_add(1, Ordering::Relaxed);
            return vec![Block::ToolCall {
                id: format!("s1_{step}"),
                name: "patch".into(),
                input: json!({
                    "dry_run": false,
                    "review_id": rid,
                    "edits": [{"path": "worker.rs", "old_text": "fn handle_job(limit: u64) -> u64 {\n    limit + 10\n}", "new_text": "fn handle_job(limit: u64) -> u64 {\n    limit + 20\n}"}]
                }),
            }];
        }
        vec![Block::text("Recovered stale edit.")]
    });

    let t0 = Instant::now();
    let mut agent = Agent::new(provider, "mock", &root, &root).unwrap();
    agent.turn("update worker.rs", |_| {}).await.unwrap();
    let ok = fs::read_to_string(&file).unwrap().contains("limit + 20");
    (calls.load(Ordering::Relaxed), ok, t0.elapsed().as_millis())
}

#[cfg(unix)]
async fn run_multi_hunk_case(use_aggregated_errors: bool) -> (usize, bool, u128) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("multi.rs");
    fs::write(
        &file,
        "fn a() -> i32 { 10 }\nfn b() -> i32 { 20 }\nfn c() -> i32 { 30 }\n",
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = calls.clone();
    let phase = Arc::new(AtomicUsize::new(0));
    let phase_c = phase.clone();

    let provider = ReactiveProvider::new(move |step, prev| {
        let p = phase_c.load(Ordering::Relaxed);
        if p == 0 {
            phase_c.store(1, Ordering::Relaxed);
            calls_c.fetch_add(1, Ordering::Relaxed);
            return vec![Block::ToolCall {
                id: format!("s2_{step}"),
                name: "patch".into(),
                input: json!({
                    "dry_run": true,
                    "edits": [{
                        "path": "multi.rs",
                        "replacements": [
                            {"old_text": "fn a() -> i32 { 1 }", "new_text": "fn a() -> i32 { 11 }"},
                            {"old_text": "fn b() -> i32 { 20 }", "new_text": "fn b() -> i32 { 22 }"},
                            {"old_text": "fn c() -> i32 { 3 }", "new_text": "fn c() -> i32 { 33 }"}
                        ]
                    }]
                }),
            }];
        }
        if p == 1 {
            calls_c.fetch_add(1, Ordering::Relaxed);
            if use_aggregated_errors {
                assert!(prev.contains("replacement 1 of 3") && prev.contains("replacement 3 of 3"));
                phase_c.store(3, Ordering::Relaxed);
                return vec![Block::ToolCall {
                    id: format!("s2_{step}"),
                    name: "patch".into(),
                    input: json!({
                        "dry_run": true,
                        "edits": [{
                            "path": "multi.rs",
                            "replacements": [
                                {"old_text": "fn a() -> i32 { 10 }", "new_text": "fn a() -> i32 { 11 }"},
                                {"old_text": "fn b() -> i32 { 20 }", "new_text": "fn b() -> i32 { 22 }"},
                                {"old_text": "fn c() -> i32 { 30 }", "new_text": "fn c() -> i32 { 33 }"}
                            ]
                        }]
                    }),
                }];
            }
            // Baseline fail-fast only saw replacement 1; hunk 3 fails on retry 2.
            phase_c.store(2, Ordering::Relaxed);
            return vec![Block::ToolCall {
                id: format!("s2_{step}"),
                name: "patch".into(),
                input: json!({
                    "dry_run": true,
                    "edits": [{
                        "path": "multi.rs",
                        "replacements": [
                            {"old_text": "fn a() -> i32 { 10 }", "new_text": "fn a() -> i32 { 11 }"},
                            {"old_text": "fn b() -> i32 { 20 }", "new_text": "fn b() -> i32 { 22 }"},
                            {"old_text": "fn c() -> i32 { 3 }", "new_text": "fn c() -> i32 { 33 }"}
                        ]
                    }]
                }),
            }];
        }
        if p == 2 {
            phase_c.store(3, Ordering::Relaxed);
            calls_c.fetch_add(1, Ordering::Relaxed);
            return vec![Block::ToolCall {
                id: format!("s2_{step}"),
                name: "patch".into(),
                input: json!({
                    "dry_run": true,
                    "edits": [{
                        "path": "multi.rs",
                        "replacements": [
                            {"old_text": "fn a() -> i32 { 10 }", "new_text": "fn a() -> i32 { 11 }"},
                            {"old_text": "fn b() -> i32 { 20 }", "new_text": "fn b() -> i32 { 22 }"},
                            {"old_text": "fn c() -> i32 { 30 }", "new_text": "fn c() -> i32 { 33 }"}
                        ]
                    }]
                }),
            }];
        }
        if p == 3 {
            let rid = extract_review_id(prev).expect("review_id");
            phase_c.store(4, Ordering::Relaxed);
            calls_c.fetch_add(1, Ordering::Relaxed);
            return vec![Block::ToolCall {
                id: format!("s2_{step}"),
                name: "patch".into(),
                input: json!({"dry_run": false, "review_id": rid}),
            }];
        }
        vec![Block::text("Fixed hunks.")]
    });

    let t0 = Instant::now();
    let mut agent = Agent::new(provider, "mock", &root, &root).unwrap();
    agent.turn("update multi.rs", |_| {}).await.unwrap();
    let body = fs::read_to_string(&file).unwrap();
    let ok = body.contains("11") && body.contains("22") && body.contains("33");
    (calls.load(Ordering::Relaxed), ok, t0.elapsed().as_millis())
}

#[cfg(unix)]
async fn run_cli_flag_case(react_to_hint: bool) -> (usize, bool, u128) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("note.txt"), "context\n").unwrap();
    let bin_dir = tempfile::tempdir().unwrap();
    let bin = write_fake_bin(
        bin_dir.path(),
        "gh",
        r#"#!/bin/sh
sleep 0.02
case "$*" in
  *--help*)
    echo "Available fields: databaseId, status, conclusion"
    exit 0
    ;;
  *jobs*)
    echo 'Unknown JSON field: "jobs"' >&2
    exit 1
    ;;
  *databaseId*)
    echo '[{"databaseId":123,"status":"completed"}]'
    exit 0
    ;;
esac
exit 1
"#,
    );
    let bad_cmd = format!(
        "PATH=\"{}:$PATH\" gh run list --json databaseId,jobs",
        bin.display()
    );
    let help_cmd = format!("PATH=\"{}:$PATH\" gh run list --help", bin.display());
    let good_cmd = format!(
        "PATH=\"{}:$PATH\" gh run list --json databaseId,status",
        bin.display()
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = calls.clone();
    let state = Arc::new(AtomicUsize::new(0));
    let state_c = state.clone();
    let verified = Arc::new(AtomicUsize::new(0));
    let verified_c = verified.clone();

    let provider = ReactiveProvider::new(move |step, prev| {
        if prev.contains("\"databaseId\":123") {
            verified_c.store(1, Ordering::Relaxed);
            return vec![Block::text("Done.")];
        }
        let c = calls_c.load(Ordering::Relaxed);
        if c >= 6 {
            return vec![Block::text("Budget exhausted.")];
        }
        calls_c.fetch_add(1, Ordering::Relaxed);
        if react_to_hint && prev.contains("--help") && prev.contains("[Recodeing recovery-hint]") {
            state_c.store(10, Ordering::Relaxed);
            return vec![Block::ToolCall {
                id: format!("s3_{step}"),
                name: "execute_command".into(),
                input: json!({"command": help_cmd}),
            }];
        }
        if state_c.load(Ordering::Relaxed) == 10 {
            return vec![Block::ToolCall {
                id: format!("s3_{step}"),
                name: "execute_command".into(),
                input: json!({"command": good_cmd}),
            }];
        }
        if c.is_multiple_of(2) {
            vec![Block::ToolCall {
                id: format!("s3_{step}"),
                name: "execute_command".into(),
                input: json!({"command": bad_cmd}),
            }]
        } else {
            vec![Block::ToolCall {
                id: format!("s3_{step}"),
                name: "read_file".into(),
                input: json!({"path": "note.txt"}),
            }]
        }
    });

    let t0 = Instant::now();
    let mut agent = Agent::new(provider, "mock", &root, &root).unwrap();
    agent.turn("list gh runs", |_| {}).await.unwrap();
    (
        calls.load(Ordering::Relaxed),
        verified.load(Ordering::Relaxed) == 1,
        t0.elapsed().as_millis(),
    )
}

#[cfg(unix)]
async fn run_pending_ci_case(react_to_ci_hint: bool) -> (usize, bool, u128) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("note.txt"), "context\n").unwrap();
    let bin_dir = tempfile::tempdir().unwrap();
    let gh_runs = bin_dir.path().join("gh_runs.log");
    let bin = write_fake_bin(
        bin_dir.path(),
        "gh",
        &format!(
            "#!/bin/sh\nsleep 0.02\nprintf '1\\n' >> '{}'\ncase \"$*\" in\n  *--watch*)\n    echo 'All checks were successful'\n    exit 0\n    ;;\n  *)\n    printf '⣾\\nSome checks are still pending\\nbuild\\tpending\\t1m\\n'\n    exit 8\n    ;;\nesac\n",
            gh_runs.display()
        ),
    );
    let poll_cmd = format!(
        "PATH=\"{}:$PATH\" gh pr checks 48 -R owner/repo 2>&1 || true",
        bin.display()
    );
    let watch_cmd = format!(
        "PATH=\"{}:$PATH\" gh pr checks 48 -R owner/repo --watch --interval 60",
        bin.display()
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = calls.clone();
    let verified = Arc::new(AtomicUsize::new(0));
    let verified_c = verified.clone();

    let provider = ReactiveProvider::new(move |step, prev| {
        if prev.contains("All checks were successful") {
            verified_c.store(1, Ordering::Relaxed);
            return vec![Block::text("CI passed.")];
        }
        let c = calls_c.load(Ordering::Relaxed);
        if c >= 8 {
            return vec![Block::text("Budget exhausted.")];
        }
        calls_c.fetch_add(1, Ordering::Relaxed);
        if react_to_ci_hint && prev.contains("[Recodeing ci-watch]") && prev.contains("--watch") {
            return vec![Block::ToolCall {
                id: format!("s4_{step}"),
                name: "execute_command".into(),
                input: json!({"command": watch_cmd}),
            }];
        }
        if c.is_multiple_of(2) {
            vec![Block::ToolCall {
                id: format!("s4_{step}"),
                name: "execute_command".into(),
                input: json!({"command": poll_cmd}),
            }]
        } else {
            vec![Block::ToolCall {
                id: format!("s4_{step}"),
                name: "read_file".into(),
                input: json!({"path": "note.txt"}),
            }]
        }
    });

    let t0 = Instant::now();
    let mut agent = Agent::new(provider, "mock", &root, &root).unwrap();
    agent.turn("wait for PR 48", |_| {}).await.unwrap();
    (
        calls.load(Ordering::Relaxed),
        verified.load(Ordering::Relaxed) == 1,
        t0.elapsed().as_millis(),
    )
}

#[cfg(unix)]
async fn run_micro_slice_case(react_to_read_hint: bool) -> (usize, bool, u128) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let big: String = (1..=400)
        .map(|i| format!("pub fn item_{i:03}() -> usize {{ {i} }}\n"))
        .collect();
    fs::write(root.join("big.rs"), &big).unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = calls.clone();
    let offset = Arc::new(AtomicUsize::new(1));
    let offset_c = offset.clone();

    let provider = ReactiveProvider::new(move |step, prev| {
        let off = offset_c.load(Ordering::Relaxed);
        if off > 400 {
            return vec![Block::text("Read complete.")];
        }
        calls_c.fetch_add(1, Ordering::Relaxed);
        let limit = if react_to_read_hint && prev.contains("[Recodeing read-hint]") {
            offset_c.store(401, Ordering::Relaxed);
            2000
        } else {
            offset_c.store(off + 50, Ordering::Relaxed);
            50
        };
        vec![Block::ToolCall {
            id: format!("s5_{step}"),
            name: "read_file".into(),
            input: json!({"path": "big.rs", "offset": off, "limit": limit}),
        }]
    });

    let t0 = Instant::now();
    let mut agent = Agent::new(provider, "mock", &root, &root).unwrap();
    agent.turn("read all of big.rs", |_| {}).await.unwrap();
    (
        calls.load(Ordering::Relaxed),
        offset.load(Ordering::Relaxed) > 400,
        t0.elapsed().as_millis(),
    )
}

#[cfg(unix)]
async fn run_same_batch_dup_case(same_batch: bool) -> (usize, bool, u128) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let log_dir = tempfile::tempdir().unwrap();
    let counter = log_dir.path().join("slow_runs.log");
    let slow_cmd = format!(
        "sleep 0.06; printf '1\\n' >> '{}'; echo done",
        counter.display()
    );
    let turns = Arc::new(AtomicUsize::new(0));
    let turns_c = turns.clone();

    let provider = ReactiveProvider::new(move |step, _prev| {
        let t = turns_c.fetch_add(1, Ordering::Relaxed);
        if same_batch {
            if t == 0 {
                return vec![
                    Block::ToolCall {
                        id: format!("s6a_{step}"),
                        name: "execute_command".into(),
                        input: json!({"command": slow_cmd}),
                    },
                    Block::ToolCall {
                        id: format!("s6b_{step}"),
                        name: "execute_command".into(),
                        input: json!({"command": slow_cmd}),
                    },
                ];
            }
            return vec![Block::text("Batch done.")];
        }
        // Baseline control: both duplicate commands actually execute.
        if t < 2 {
            vec![Block::ToolCall {
                id: format!("s6_{step}"),
                name: "execute_command".into(),
                input: json!({"command": slow_cmd}),
            }]
        } else {
            vec![Block::text("Baseline done.")]
        }
    });

    let t0 = Instant::now();
    let mut agent = Agent::new(provider, "mock", &root, &root).unwrap();
    agent.turn("poll once", |_| {}).await.unwrap();
    let executed = fs::read_to_string(&counter).unwrap().lines().count();
    (executed, executed >= 1, t0.elapsed().as_millis())
}

#[cfg(unix)]
#[tokio::test]
async fn measure_error_recovery_tool_calls_completion_and_latency() {
    let mut rows: Vec<BenchRow> = Vec::new();

    let (b1_c, b1_ok, b1_ms) = run_stale_edit_case(false).await;
    let (i1_c, i1_ok, i1_ms) = run_stale_edit_case(true).await;
    rows.push(BenchRow {
        scenario: "stale_external_edit",
        baseline_calls: b1_c,
        improved_calls: i1_c,
        baseline_completed: b1_ok,
        improved_completed: i1_ok,
        baseline_ms: b1_ms,
        improved_ms: i1_ms,
    });

    let (b2_c, b2_ok, b2_ms) = run_multi_hunk_case(false).await;
    let (i2_c, i2_ok, i2_ms) = run_multi_hunk_case(true).await;
    rows.push(BenchRow {
        scenario: "multi_hunk_stale_patch",
        baseline_calls: b2_c,
        improved_calls: i2_c,
        baseline_completed: b2_ok,
        improved_completed: i2_ok,
        baseline_ms: b2_ms,
        improved_ms: i2_ms,
    });

    let (b3_c, b3_ok, b3_ms) = run_cli_flag_case(false).await;
    let (i3_c, i3_ok, i3_ms) = run_cli_flag_case(true).await;
    rows.push(BenchRow {
        scenario: "interleaved_cli_flag_failure",
        baseline_calls: b3_c,
        improved_calls: i3_c,
        baseline_completed: b3_ok,
        improved_completed: i3_ok,
        baseline_ms: b3_ms,
        improved_ms: i3_ms,
    });

    let (b4_c, b4_ok, b4_ms) = run_pending_ci_case(false).await;
    let (i4_c, i4_ok, i4_ms) = run_pending_ci_case(true).await;
    rows.push(BenchRow {
        scenario: "pending_ci_polling_pivot",
        baseline_calls: b4_c,
        improved_calls: i4_c,
        baseline_completed: b4_ok,
        improved_completed: i4_ok,
        baseline_ms: b4_ms,
        improved_ms: i4_ms,
    });

    let (b5_c, b5_ok, b5_ms) = run_micro_slice_case(false).await;
    let (i5_c, i5_ok, i5_ms) = run_micro_slice_case(true).await;
    rows.push(BenchRow {
        scenario: "micro_sliced_file_reading",
        baseline_calls: b5_c,
        improved_calls: i5_c,
        baseline_completed: b5_ok,
        improved_completed: i5_ok,
        baseline_ms: b5_ms,
        improved_ms: i5_ms,
    });

    let (b6_c, b6_ok, b6_ms) = run_same_batch_dup_case(false).await;
    let (i6_c, i6_ok, i6_ms) = run_same_batch_dup_case(true).await;
    assert_eq!(
        i6_c, 1,
        "same-batch duplicate command must execute once on disk"
    );
    rows.push(BenchRow {
        scenario: "same_batch_duplicate_command",
        baseline_calls: b6_c,
        improved_calls: i6_c,
        baseline_completed: b6_ok,
        improved_completed: i6_ok,
        baseline_ms: b6_ms,
        improved_ms: i6_ms,
    });

    let base_calls: usize = rows.iter().map(|r| r.baseline_calls).sum();
    let imp_calls: usize = rows.iter().map(|r| r.improved_calls).sum();
    let base_done = rows.iter().filter(|r| r.baseline_completed).count();
    let imp_done = rows.iter().filter(|r| r.improved_completed).count();
    let base_ms: u128 = rows.iter().map(|r| r.baseline_ms).sum();
    let imp_ms: u128 = rows.iter().map(|r| r.improved_ms).sum();
    let saved_calls = base_calls.saturating_sub(imp_calls);
    let est_saved_s = saved_calls as f64 * TRACE_MEDIAN_CYCLE_SECS;

    println!("\n=== RECODEING ERROR-RECOVERY BENCHMARK SUMMARY ===");
    for r in &rows {
        let saved = r.baseline_calls.saturating_sub(r.improved_calls);
        println!(
            "  {:30} | calls: {:2} -> {:2} (saved {:2}) | done: {:5} -> {:5} | wall: {:4}ms -> {:4}ms | trace_est_saved: {:5.1}s",
            r.scenario,
            r.baseline_calls,
            r.improved_calls,
            saved,
            r.baseline_completed,
            r.improved_completed,
            r.baseline_ms,
            r.improved_ms,
            saved as f64 * TRACE_MEDIAN_CYCLE_SECS
        );
    }
    println!(
        "  TOTAL                          | calls: {:2} -> {:2} (saved {}, {:.1}%) | completion: {}/{} ({:.0}%) -> {}/{} ({:.0}%) | wall: {}ms -> {}ms | trace_est_saved: {:.1}s",
        base_calls,
        imp_calls,
        saved_calls,
        saved_calls as f64 * 100.0 / base_calls as f64,
        base_done,
        rows.len(),
        base_done as f64 * 100.0 / rows.len() as f64,
        imp_done,
        rows.len(),
        imp_done as f64 * 100.0 / rows.len() as f64,
        base_ms,
        imp_ms,
        est_saved_s
    );

    assert!(imp_calls < base_calls, "expected net tool calls saved");
    assert_eq!(imp_done, rows.len(), "expected 100% completion rate");
    assert!(
        imp_done > base_done,
        "expected higher completion rate than baseline"
    );
}
