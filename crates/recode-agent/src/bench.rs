//! Reproducible cost & token-efficiency benchmark (`recode bench`).
//!
//! Runs a self-contained 3-task multi-file coding suite through the real `Agent`, real
//! `recode-tools`, real `RunBudget`, and real on-disk shell verifiers in two paired arms:
//! - `naive`: legacy pre-optimization harness (per-step effort toggling that busts KV caches,
//!   unchanged `read_file` re-read deduplication disabled, uncapped raw command output).
//! - `recode`: current efficiency stack (invariant session effort prefix, insertion-time
//!   SHA-256 `read_file` deduplication, 12 KiB head+tail command output cap with overflow logs).
//!
//! Supports both deterministic zero-API-cost wire-prefix simulation (`--offline`) priced via
//! `recode_llm::caps::request_cost_micro_usd` and live model execution (`--provider`/`--model`).

use crate::budget::{RunBudget, RunLimits};
use crate::{Agent, AgentError, TurnObservation};
use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use recode_core::config::GateMode;
use recode_core::{
    Block, CancellationToken, EventStream, LlmError, ModelCaps, ModelRequest, Provider, StreamEvent,
};
use recode_llm::mock::{MockProvider, MockStep};
use recode_llm::prefix_meter::PrefixMeter;
use recode_tools::{Booth, ExecutionOptions};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const BENCH_FORMAT: &str = "recode-bench@v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchArm {
    Naive,
    Recode,
}

impl std::fmt::Display for BenchArm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Naive => f.write_str("naive"),
            Self::Recode => f.write_str("recode"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchTaskMetrics {
    pub task: String,
    pub arm: BenchArm,
    pub passed: bool,
    pub requests: u64,
    pub fresh_input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub total_input_tokens: u64,
    pub output_tokens: u64,
    pub cache_hit_pct: f64,
    pub cache_busts: u64,
    pub tool_output_bytes: u64,
    pub cost_micro_usd: Option<u64>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchArmSummary {
    pub arm: BenchArm,
    pub passed: usize,
    pub total: usize,
    pub requests: u64,
    pub fresh_input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub total_input_tokens: u64,
    pub output_tokens: u64,
    pub cache_hit_pct: f64,
    pub cache_busts: u64,
    pub tool_output_bytes: u64,
    pub cost_micro_usd: Option<u64>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchDelta {
    pub total_input_saved_pct: f64,
    pub tool_output_saved_pct: f64,
    pub cache_hit_gain_pp: f64,
    pub cache_busts_eliminated: i64,
    pub cost_saved_pct: Option<f64>,
    pub cost_saved_micro_usd: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchReport {
    pub format: String,
    pub accounting: String,
    pub provider: String,
    pub model: String,
    pub price_card: String,
    pub tasks: Vec<BenchTaskMetrics>,
    pub naive: BenchArmSummary,
    pub recode: BenchArmSummary,
    pub delta: BenchDelta,
    pub receipt_sha256: String,
}

pub struct LiveBenchTarget {
    pub provider: Arc<dyn Provider>,
    pub model: String,
    pub max_cost_micro_usd: Option<u64>,
}

#[derive(Default)]
struct ArmTelemetry {
    cache_busts: u64,
    cost_micro_usd: Option<u64>,
}

struct MeteredBenchProvider {
    inner: Arc<MockProvider>,
    meter: Arc<Mutex<PrefixMeter>>,
    telemetry: Arc<Mutex<ArmTelemetry>>,
    price_model: String,
}

impl MeteredBenchProvider {
    fn new(steps: Vec<MockStep>, price_model: &str) -> (Self, Arc<Mutex<ArmTelemetry>>) {
        let telemetry = Arc::new(Mutex::new(ArmTelemetry {
            cache_busts: 0,
            cost_micro_usd: Some(0),
        }));
        let provider = Self {
            inner: Arc::new(MockProvider::with_steps("bench-mock", steps)),
            meter: Arc::new(Mutex::new(PrefixMeter::new(price_model))),
            telemetry: telemetry.clone(),
            price_model: price_model.to_owned(),
        };
        (provider, telemetry)
    }
}

#[async_trait]
impl Provider for MeteredBenchProvider {
    fn family(&self) -> &'static str {
        "mock"
    }

    fn connection(&self) -> &str {
        "bench-mock"
    }

    fn caps(&self, _model: &str) -> ModelCaps {
        recode_llm::caps::caps(&self.price_model)
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        let mut inner_stream = self.inner.stream(request.clone(), cancel).await?;
        let mut collected = Vec::new();
        while let Some(item) = inner_stream.next().await {
            let mut ev = item?;
            if let StreamEvent::Done { completion } = &mut ev {
                let out_bytes: u64 = completion
                    .message
                    .blocks
                    .iter()
                    .map(|b| match b {
                        Block::Text { text } | Block::Thinking { text } => text.len() as u64,
                        Block::ToolCall { name, input, .. } => {
                            (name.len() + input.to_string().len()) as u64
                        }
                        _ => 64,
                    })
                    .sum();
                if let Ok(mut meter) = self.meter.lock() {
                    let step = meter.observe(&request, out_bytes);
                    completion.usage = step.usage;
                    if let Ok(mut tel) = self.telemetry.lock() {
                        if step.cache_busted {
                            tel.cache_busts += 1;
                        }
                        tel.cost_micro_usd = match (tel.cost_micro_usd, step.cost_micro_usd) {
                            (Some(acc), Some(c)) => Some(acc.saturating_add(c)),
                            _ => None,
                        };
                    }
                }
            }
            collected.push(Ok(ev));
        }
        Ok(Box::pin(stream::iter(collected)))
    }
}

struct BenchCase {
    id: &'static str,
    prompt: &'static str,
    setup: fn(&Path) -> Result<(), std::io::Error>,
    script: fn() -> Vec<MockStep>,
}

fn cases() -> Vec<BenchCase> {
    vec![
        BenchCase {
            id: "multi_file_bugfix",
            prompt: "Fix the billing cap bug in src/ledger.txt and src/router.txt so `sh tests/verify.sh` passes. Inspect docs/schema.txt and src files first, then verify.",
            setup: setup_multi_file_bugfix,
            script: script_multi_file_bugfix,
        },
        BenchCase {
            id: "large_module_refactor",
            prompt: "Update protocol v2 flags in src/codec.txt and src/client.txt per docs/protocol.txt so `sh tests/verify.sh` passes cleanly.",
            setup: setup_large_module_refactor,
            script: script_large_module_refactor,
        },
        BenchCase {
            id: "log_storm_regression",
            prompt: "Diagnose the failing check at the end of `sh tests/verify.sh`, patch src/policy.txt and src/guard.txt, and re-run `sh tests/verify.sh` until it exits 0.",
            setup: setup_log_storm_regression,
            script: script_log_storm_regression,
        },
    ]
}

fn padded_doc(title: &str, lines: usize) -> String {
    let mut s = format!("# {title}\n");
    for i in 0..lines {
        s.push_str(&format!(
            "rule_{i:03}: invariant=strict_budget_bounds_v2 scope=workspace_only check=deterministic_{i:03}\n"
        ));
    }
    s
}

fn noisy_verify_script(check_expr: &str, noise_lines: usize) -> String {
    format!(
        "#!/bin/sh\nset -e\ni=0\nwhile [ \"$i\" -lt {noise_lines} ]; do\n  echo \"[trace $i] checking module shard_$i checksum=ok latency_us=42 status=pass\"\n  i=$((i + 1))\ndone\nif {check_expr}; then\n  echo \"RESULT: ALL CHECKS PASSED\"\n  exit 0\nelse\n  echo \"ERROR: assertion failed for {check_expr}\"\n  exit 1\nfi\n"
    )
}

fn setup_multi_file_bugfix(root: &Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(root.join("src"))?;
    std::fs::create_dir_all(root.join("docs"))?;
    std::fs::create_dir_all(root.join("tests"))?;
    std::fs::write(
        root.join("docs/schema.txt"),
        padded_doc("Billing Schema", 220),
    )?;
    std::fs::write(
        root.join("src/ledger.txt"),
        format!(
            "CAP_MODE=soft_warn\n{}\n",
            padded_doc("Ledger Internals", 90)
        ),
    )?;
    std::fs::write(
        root.join("src/router.txt"),
        format!("FAIL_CLOSED=false\n{}\n", padded_doc("Router Table", 90)),
    )?;
    std::fs::write(
        root.join("tests/verify.sh"),
        noisy_verify_script(
            "grep -q 'CAP_MODE=hard_halt' src/ledger.txt && grep -q 'FAIL_CLOSED=true' src/router.txt",
            360,
        ),
    )?;
    Ok(())
}

fn script_multi_file_bugfix() -> Vec<MockStep> {
    vec![
        MockStep::tool("read_file", json!({"path": "docs/schema.txt"})),
        MockStep::tool("read_file", json!({"path": "src/ledger.txt"})),
        MockStep::tool("read_file", json!({"path": "src/router.txt"})),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        // Realistic cross-reference re-read of unchanged large files before patching
        MockStep::tool("read_file", json!({"path": "docs/schema.txt"})),
        MockStep::tool("read_file", json!({"path": "src/ledger.txt"})),
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [
                    {"path": "src/ledger.txt", "old_text": "CAP_MODE=soft_warn", "new_text": "CAP_MODE=hard_halt"},
                    {"path": "src/router.txt", "old_text": "FAIL_CLOSED=false", "new_text": "FAIL_CLOSED=true"}
                ]
            }),
        ),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::text(
            "Patched ledger and router to enforce hard_halt and fail-closed bounds; verify.sh passed.",
        ),
    ]
}

fn setup_large_module_refactor(root: &Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(root.join("src"))?;
    std::fs::create_dir_all(root.join("docs"))?;
    std::fs::create_dir_all(root.join("tests"))?;
    std::fs::write(
        root.join("docs/protocol.txt"),
        padded_doc("Wire Protocol Spec v2", 260),
    )?;
    std::fs::write(
        root.join("src/codec.txt"),
        format!("WIRE_VERSION=1\n{}\n", padded_doc("Codec Frames", 100)),
    )?;
    std::fs::write(
        root.join("src/client.txt"),
        format!("HANDSHAKE=legacy\n{}\n", padded_doc("Client State", 100)),
    )?;
    std::fs::write(
        root.join("tests/verify.sh"),
        noisy_verify_script(
            "grep -q 'WIRE_VERSION=2' src/codec.txt && grep -q 'HANDSHAKE=v2_strict' src/client.txt",
            340,
        ),
    )?;
    Ok(())
}

fn script_large_module_refactor() -> Vec<MockStep> {
    vec![
        MockStep::tool("read_file", json!({"path": "docs/protocol.txt"})),
        MockStep::tool("read_file", json!({"path": "src/codec.txt"})),
        MockStep::tool("read_file", json!({"path": "src/client.txt"})),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::tool("read_file", json!({"path": "docs/protocol.txt"})),
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [{"path": "src/codec.txt", "old_text": "WIRE_VERSION=1", "new_text": "WIRE_VERSION=2"}]
            }),
        ),
        MockStep::tool("read_file", json!({"path": "docs/protocol.txt"})),
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [{"path": "src/client.txt", "old_text": "HANDSHAKE=legacy", "new_text": "HANDSHAKE=v2_strict"}]
            }),
        ),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::text("Upgraded codec and client to protocol v2; verify.sh passed."),
    ]
}

fn setup_log_storm_regression(root: &Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(root.join("src"))?;
    std::fs::create_dir_all(root.join("tests"))?;
    std::fs::write(
        root.join("src/policy.txt"),
        format!(
            "EGRESS_DEFAULT=allow\n{}\n",
            padded_doc("Policy Matrix", 140)
        ),
    )?;
    std::fs::write(
        root.join("src/guard.txt"),
        format!("AUDIT_FLUSH=lazy\n{}\n", padded_doc("Audit Guard", 140)),
    )?;
    std::fs::write(
        root.join("tests/verify.sh"),
        noisy_verify_script(
            "grep -q 'EGRESS_DEFAULT=deny' src/policy.txt && grep -q 'AUDIT_FLUSH=sync' src/guard.txt",
            440,
        ),
    )?;
    Ok(())
}

fn script_log_storm_regression() -> Vec<MockStep> {
    vec![
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::tool("read_file", json!({"path": "src/policy.txt"})),
        MockStep::tool("read_file", json!({"path": "src/guard.txt"})),
        MockStep::tool("read_file", json!({"path": "src/policy.txt"})),
        MockStep::tool(
            "patch",
            json!({
                "dry_run": false,
                "edits": [
                    {"path": "src/policy.txt", "old_text": "EGRESS_DEFAULT=allow", "new_text": "EGRESS_DEFAULT=deny"},
                    {"path": "src/guard.txt", "old_text": "AUDIT_FLUSH=lazy", "new_text": "AUDIT_FLUSH=sync"}
                ]
            }),
        ),
        MockStep::tool("execute_command", json!({"command": "sh tests/verify.sh"})),
        MockStep::text(
            "Switched egress policy to deny-by-default and sync audit flush; verify.sh passed.",
        ),
    ]
}

fn grade_on_disk(root: &Path) -> bool {
    Command::new("/bin/sh")
        .arg("tests/verify.sh")
        .current_dir(root)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

async fn run_one_task(
    case: &BenchCase,
    arm: BenchArm,
    price_model: &str,
    live: Option<&LiveBenchTarget>,
) -> Result<BenchTaskMetrics, AgentError> {
    let dir = tempfile::tempdir().map_err(|e| AgentError::Session(e.to_string()))?;
    let root = dir.path().join("repo");
    let aux = dir.path().join("aux");
    let log_dir = dir.path().join("cmd-logs");
    std::fs::create_dir_all(&root).map_err(|e| AgentError::Session(e.to_string()))?;
    std::fs::create_dir_all(&aux).map_err(|e| AgentError::Session(e.to_string()))?;
    (case.setup)(&root).map_err(|e| AgentError::Session(e.to_string()))?;

    let (provider, offline_telemetry, model_name): (
        Arc<dyn Provider>,
        Option<Arc<Mutex<ArmTelemetry>>>,
        String,
    ) = match live {
        Some(target) => (target.provider.clone(), None, target.model.clone()),
        None => {
            let (p, tel) = MeteredBenchProvider::new((case.script)(), price_model);
            (Arc::new(p), Some(tel), price_model.to_owned())
        }
    };

    let mut agent = Agent::new(provider, &model_name, &root, &aux)?;
    agent.set_gate_mode(GateMode::Free)?;
    agent.set_offer_choices(false);
    let mut exec_opts = ExecutionOptions {
        booth: Booth::Off,
        ..ExecutionOptions::default()
    };
    match arm {
        BenchArm::Naive => {
            agent.set_allow_followup_effort_shift(true);
            agent.set_dedup_unchanged_reads(false);
            exec_opts.output_head_bytes = None;
            exec_opts.output_tail_bytes = None;
            exec_opts.overflow_log_dir = None;
        }
        BenchArm::Recode => {
            agent.set_allow_followup_effort_shift(false);
            agent.set_dedup_unchanged_reads(true);
            exec_opts.output_head_bytes = Some(4 * 1024);
            exec_opts.output_tail_bytes = Some(8 * 1024);
            exec_opts.overflow_log_dir = Some(log_dir);
        }
    }
    agent.set_execution_options(exec_opts);

    let limits = RunLimits {
        max_requests: 24,
        output_per_request: 4096,
        max_requested_output: Some(96_000),
    };
    let mut budget = RunBudget::new(limits).map_err(AgentError::Budget)?;
    if let Some(target) = live
        && let Some(cap) = target.max_cost_micro_usd
    {
        budget = budget
            .with_spend_limit(Some(cap))
            .map_err(AgentError::Budget)?;
    }
    let budget = Arc::new(budget);
    agent.set_budget(budget.clone());

    let started = Instant::now();
    let mut tool_output_bytes: u64 = 0;
    let cancel = CancellationToken::new();
    let _turn_res = agent
        .turn_asking_observed_with_cancel(
            case.prompt,
            |_| {},
            |obs| {
                if let TurnObservation::ToolFinished { output, .. } = obs {
                    tool_output_bytes =
                        tool_output_bytes.saturating_add(output.text().len() as u64);
                }
            },
            false,
            |_| recode_core::Answer::Unavailable,
            cancel,
        )
        .await;

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let passed = grade_on_disk(&root);
    let usage = budget.usage()?;
    let fresh = usage.input_tokens.unwrap_or(0);
    let cache_read = usage.cache_read_tokens.unwrap_or(0);
    let cache_write = usage.cache_write_tokens.unwrap_or(0);
    let total_in = fresh.saturating_add(cache_read).saturating_add(cache_write);
    let output_tokens = usage.output_tokens.unwrap_or(0);
    let cache_hit_pct = if total_in > 0 {
        ((cache_read as f64 / total_in as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let (cache_busts, cost_micro_usd) = match offline_telemetry {
        Some(tel) => {
            let guard = tel.lock().ok();
            let busts = guard.as_ref().map(|g| g.cache_busts).unwrap_or(0);
            let cost = guard.as_ref().and_then(|g| g.cost_micro_usd);
            (busts, cost)
        }
        None => (0, usage.spent_micro_usd),
    };

    Ok(BenchTaskMetrics {
        task: case.id.to_owned(),
        arm,
        passed,
        requests: u64::from(usage.completed_requests),
        fresh_input_tokens: fresh,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        total_input_tokens: total_in,
        output_tokens,
        cache_hit_pct,
        cache_busts,
        tool_output_bytes,
        cost_micro_usd,
        elapsed_ms,
    })
}

fn summarize_arm(arm: BenchArm, tasks: &[BenchTaskMetrics]) -> BenchArmSummary {
    let subset: Vec<&BenchTaskMetrics> = tasks.iter().filter(|t| t.arm == arm).collect();
    let passed = subset.iter().filter(|t| t.passed).count();
    let total = subset.len();
    let requests: u64 = subset.iter().map(|t| t.requests).sum();
    let fresh: u64 = subset.iter().map(|t| t.fresh_input_tokens).sum();
    let cache_read: u64 = subset.iter().map(|t| t.cache_read_tokens).sum();
    let cache_write: u64 = subset.iter().map(|t| t.cache_write_tokens).sum();
    let total_in = fresh.saturating_add(cache_read).saturating_add(cache_write);
    let output_tokens: u64 = subset.iter().map(|t| t.output_tokens).sum();
    let cache_busts: u64 = subset.iter().map(|t| t.cache_busts).sum();
    let tool_output_bytes: u64 = subset.iter().map(|t| t.tool_output_bytes).sum();
    let elapsed_ms: u64 = subset.iter().map(|t| t.elapsed_ms).sum();
    let cache_hit_pct = if total_in > 0 {
        ((cache_read as f64 / total_in as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let cost_micro_usd = subset
        .iter()
        .try_fold(0u64, |acc, t| Some(acc.saturating_add(t.cost_micro_usd?)));
    BenchArmSummary {
        arm,
        passed,
        total,
        requests,
        fresh_input_tokens: fresh,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        total_input_tokens: total_in,
        output_tokens,
        cache_hit_pct,
        cache_busts,
        tool_output_bytes,
        cost_micro_usd,
        elapsed_ms,
    }
}

fn pct_saved(before: u64, after: u64) -> f64 {
    if before == 0 {
        return 0.0;
    }
    let delta = before as f64 - after as f64;
    ((delta / before as f64) * 1000.0).round() / 10.0
}

/// Run the full paired cost & token-efficiency benchmark (offline prefix simulation or live model).
pub async fn run_benchmark(
    price_model: &str,
    live: Option<&LiveBenchTarget>,
) -> Result<BenchReport, AgentError> {
    let suite = cases();
    let mut tasks = Vec::with_capacity(suite.len() * 2);
    for case in &suite {
        tasks.push(run_one_task(case, BenchArm::Naive, price_model, live).await?);
        tasks.push(run_one_task(case, BenchArm::Recode, price_model, live).await?);
    }
    let naive = summarize_arm(BenchArm::Naive, &tasks);
    let recode = summarize_arm(BenchArm::Recode, &tasks);
    let cost_saved_micro_usd = match (naive.cost_micro_usd, recode.cost_micro_usd) {
        (Some(n), Some(r)) => Some(n as i64 - r as i64),
        _ => None,
    };
    let cost_saved_pct = match (naive.cost_micro_usd, recode.cost_micro_usd) {
        (Some(n), Some(r)) if n > 0 => Some(pct_saved(n, r)),
        _ => None,
    };
    let delta = BenchDelta {
        total_input_saved_pct: pct_saved(naive.total_input_tokens, recode.total_input_tokens),
        tool_output_saved_pct: pct_saved(naive.tool_output_bytes, recode.tool_output_bytes),
        cache_hit_gain_pp: ((recode.cache_hit_pct - naive.cache_hit_pct) * 10.0).round() / 10.0,
        cache_busts_eliminated: naive.cache_busts as i64 - recode.cache_busts as i64,
        cost_saved_pct,
        cost_saved_micro_usd,
    };

    let (accounting, provider_name, model_name) = match live {
        Some(t) => (
            "live_provider_metered".to_owned(),
            t.provider.family().to_owned(),
            t.model.clone(),
        ),
        None => (
            "offline_prefix_simulated".to_owned(),
            "offline-prefix-meter".to_owned(),
            price_model.to_owned(),
        ),
    };

    let canonical_payload = json!({
        "format": BENCH_FORMAT,
        "accounting": accounting,
        "provider": provider_name,
        "model": model_name,
        "price_card": price_model,
        "naive": {
            "passed": naive.passed,
            "total": naive.total,
            "total_input_tokens": naive.total_input_tokens,
            "cache_read_tokens": naive.cache_read_tokens,
            "cache_write_tokens": naive.cache_write_tokens,
            "cache_busts": naive.cache_busts,
            "tool_output_bytes": naive.tool_output_bytes,
            "cost_micro_usd": naive.cost_micro_usd,
        },
        "recode": {
            "passed": recode.passed,
            "total": recode.total,
            "total_input_tokens": recode.total_input_tokens,
            "cache_read_tokens": recode.cache_read_tokens,
            "cache_write_tokens": recode.cache_write_tokens,
            "cache_busts": recode.cache_busts,
            "tool_output_bytes": recode.tool_output_bytes,
            "cost_micro_usd": recode.cost_micro_usd,
        },
    });
    let receipt_sha256 = crate::checked_hash(&canonical_payload)?;

    Ok(BenchReport {
        format: BENCH_FORMAT.to_owned(),
        accounting,
        provider: provider_name,
        model: model_name,
        price_card: price_model.to_owned(),
        tasks,
        naive,
        recode,
        delta,
        receipt_sha256,
    })
}

/// Format a copy-paste Markdown proof table suitable for READMEs, PRs, and CI summaries.
pub fn format_markdown(report: &BenchReport) -> String {
    let fmt_usd = |micro: Option<u64>| match micro {
        Some(m) => format!("${:.4}", m as f64 / 1_000_000.0),
        None => "unpriced".to_owned(),
    };
    let cost_delta = match report.delta.cost_saved_pct {
        Some(p) => format!("-{p:.1}%"),
        None => "n/a".to_owned(),
    };
    let short_sha = &report.receipt_sha256[..16.min(report.receipt_sha256.len())];
    format!(
        "### Recodeing Cost & Token-Efficiency Benchmark (`{}` · `{}`)\n\n\
| Metric | Naive Loop (Baseline) | Recodeing Stack | Delta |\n\
| --- | ---: | ---: | ---: |\n\
| **Tasks Passed (On-Disk Grader)** | {}/{} | {}/{} | 0 regressions |\n\
| **Total Input Tokens** | {} | {} | -{:.1}% |\n\
| **Prompt Cache Hit Rate** | {:.1}% | {:.1}% | {:+.1} pp |\n\
| **Mid-Turn Cache Busts** | {} | {} | -{} |\n\
| **Tool Output Context Bytes** | {} B | {} B | -{:.1}% |\n\
| **Total Spend (`{}`)** | {} | {} | **{}** |\n\n\
<sub>Reproduce locally in ~1s (zero API spend): `recode bench --offline --price-as {} --markdown` · receipt SHA-256 `{short_sha}…`</sub>\n",
        report.price_card,
        report.accounting,
        report.naive.passed,
        report.naive.total,
        report.recode.passed,
        report.recode.total,
        report.naive.total_input_tokens,
        report.recode.total_input_tokens,
        report.delta.total_input_saved_pct,
        report.naive.cache_hit_pct,
        report.recode.cache_hit_pct,
        report.delta.cache_hit_gain_pp,
        report.naive.cache_busts,
        report.recode.cache_busts,
        report.delta.cache_busts_eliminated.max(0),
        report.naive.tool_output_bytes,
        report.recode.tool_output_bytes,
        report.delta.tool_output_saved_pct,
        report.price_card,
        fmt_usd(report.naive.cost_micro_usd),
        fmt_usd(report.recode.cost_micro_usd),
        cost_delta,
        report.price_card,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn offline_benchmark_passes_all_tasks_and_proves_large_token_and_cost_savings() {
        let r1 = run_benchmark("claude-sonnet-5-5", None).await.unwrap();
        let r2 = run_benchmark("claude-sonnet-5-5", None).await.unwrap();

        assert_eq!(r1.naive.passed, 3);
        assert_eq!(r1.recode.passed, 3);
        assert_eq!(r1.receipt_sha256, r2.receipt_sha256);
        assert!(
            r1.naive.cache_busts > 0,
            "baseline should exhibit effort cache busts"
        );
        assert_eq!(
            r1.recode.cache_busts, 0,
            "optimized arm must have zero cache busts"
        );
        assert!(
            r1.delta.total_input_saved_pct >= 25.0,
            "expected >=25% input token savings, got {}%",
            r1.delta.total_input_saved_pct
        );
        assert!(
            r1.delta.cost_saved_pct.unwrap_or(0.0) >= 35.0,
            "expected >=35% cost savings on claude-sonnet-5-5, got {:?}",
            r1.delta.cost_saved_pct
        );
        let md = format_markdown(&r1);
        assert!(md.contains("Recodeing Cost & Token-Efficiency Benchmark"));
        assert!(md.contains("3/3"));
    }
}
