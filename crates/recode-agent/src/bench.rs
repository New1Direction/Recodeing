//! Reproducible cost, token-efficiency & `--unplugged` polyglot benchmark (`recode bench`).
//!
//! Runs multi-file coding suites (`core`, `polyglot` Python/TypeScript/Rust, or `all`) through
//! the real `Agent`, real `recode-tools`, real `RunBudget`, and real on-disk shell/compiler
//! verifiers across up to three paired arms:
//! - `naive`: legacy pre-optimization harness (per-step effort toggling that busts KV caches,
//!   unchanged `read_file` re-read deduplication disabled, uncapped raw command output).
//! - `recode`: default efficiency stack (invariant session effort prefix, insertion-time
//!   SHA-256 `read_file` deduplication, 12 KiB head+tail command output cap with overflow logs).
//! - `unplugged`: minimal Bitter-Lesson harness (`agent.set_unplugged(true)` — short runtime
//!   description, `execute_command` as the single built-in tool, meter line + editable `comp`).

#[path = "bench_cases.rs"]
mod bench_cases;
#[path = "bench_report.rs"]
mod bench_report;

pub use bench_cases::BenchSuite;
use bench_cases::{BenchCase, cases_for_suite};
pub use bench_report::{
    BenchArmSummary, BenchDelta, BenchReport, BenchTaskMetrics, cache_hit_pct, format_markdown,
    show_cost, show_count, show_percent, total_input,
};
use bench_report::{LIVE_ACCOUNTING, delta, summarize_arm};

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
    Unplugged,
}

impl std::fmt::Display for BenchArm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Naive => f.write_str("naive"),
            Self::Recode => f.write_str("recode"),
            Self::Unplugged => f.write_str("unplugged"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BenchOptions {
    pub suite: BenchSuite,
    pub include_unplugged: bool,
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

    let steps_fn = if arm == BenchArm::Unplugged {
        case.unplugged_script
    } else {
        case.script
    };
    let (provider, offline_telemetry, model_name): (
        Arc<dyn Provider>,
        Option<Arc<Mutex<ArmTelemetry>>>,
        String,
    ) = match live {
        Some(target) => (target.provider.clone(), None, target.model.clone()),
        None => {
            let (p, tel) = MeteredBenchProvider::new(steps_fn(), price_model);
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
        BenchArm::Unplugged => {
            agent.set_unplugged(true);
            agent.set_allow_followup_effort_shift(false);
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
    let total_input_tokens = total_input(
        usage.input_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens,
    );
    let (cache_busts, cost_micro_usd) = match offline_telemetry {
        Some(tel) => match tel.lock() {
            Ok(tel) => (Some(tel.cache_busts), tel.cost_micro_usd),
            Err(_) => (None, None),
        },
        None => (None, usage.spent_micro_usd),
    };

    Ok(BenchTaskMetrics {
        task: case.id.to_owned(),
        language: case.language.to_owned(),
        arm,
        passed,
        requests: u64::from(usage.completed_requests),
        fresh_input_tokens: usage.input_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_write_tokens,
        total_input_tokens,
        output_tokens: usage.output_tokens,
        cache_hit_pct: cache_hit_pct(usage.cache_read_tokens, total_input_tokens),
        cache_busts,
        tool_output_bytes,
        cost_micro_usd,
        elapsed_ms,
    })
}

/// Run the default `core` paired cost & token-efficiency benchmark.
pub async fn run_benchmark(
    price_model: &str,
    live: Option<&LiveBenchTarget>,
) -> Result<BenchReport, AgentError> {
    run_benchmark_with_options(price_model, live, BenchOptions::default()).await
}

/// Run the cost & token-efficiency benchmark with explicit suite (`core`, `polyglot`, `all`)
/// and optional `--unplugged` third arm.
pub async fn run_benchmark_with_options(
    price_model: &str,
    live: Option<&LiveBenchTarget>,
    options: BenchOptions,
) -> Result<BenchReport, AgentError> {
    let suite = cases_for_suite(options.suite);
    let arms_per_case = if options.include_unplugged { 3 } else { 2 };
    let mut tasks = Vec::with_capacity(suite.len() * arms_per_case);
    for case in &suite {
        tasks.push(run_one_task(case, BenchArm::Naive, price_model, live).await?);
        tasks.push(run_one_task(case, BenchArm::Recode, price_model, live).await?);
        if options.include_unplugged {
            tasks.push(run_one_task(case, BenchArm::Unplugged, price_model, live).await?);
        }
    }
    let naive = summarize_arm(BenchArm::Naive, &tasks);
    let recode = summarize_arm(BenchArm::Recode, &tasks);
    let unplugged = options
        .include_unplugged
        .then(|| summarize_arm(BenchArm::Unplugged, &tasks));
    let delta = delta(&naive, &recode);

    let (accounting, provider_name, model_name) = match live {
        Some(t) => (
            LIVE_ACCOUNTING.to_owned(),
            t.provider.family().to_owned(),
            t.model.clone(),
        ),
        None => (
            "offline_prefix_simulated".to_owned(),
            "offline-prefix-meter".to_owned(),
            price_model.to_owned(),
        ),
    };

    let arm_json = |s: &BenchArmSummary| {
        json!({
            "passed": s.passed,
            "total": s.total,
            "total_input_tokens": s.total_input_tokens,
            "cache_read_tokens": s.cache_read_tokens,
            "cache_write_tokens": s.cache_write_tokens,
            "cache_busts": s.cache_busts,
            "tool_output_bytes": s.tool_output_bytes,
            "cost_micro_usd": s.cost_micro_usd,
        })
    };
    let canonical_payload = json!({
        "format": BENCH_FORMAT,
        "suite": options.suite,
        "accounting": accounting,
        "provider": provider_name,
        "model": model_name,
        "price_card": price_model,
        "naive": arm_json(&naive),
        "recode": arm_json(&recode),
        "unplugged": unplugged.as_ref().map(arm_json),
    });
    let receipt_sha256 = crate::checked_hash(&canonical_payload)?;

    Ok(BenchReport {
        format: BENCH_FORMAT.to_owned(),
        suite: options.suite,
        accounting,
        provider: provider_name,
        model: model_name,
        price_card: price_model.to_owned(),
        tasks,
        naive,
        recode,
        unplugged,
        delta,
        receipt_sha256,
    })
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
        assert!(r1.naive.cache_busts.unwrap() > 0);
        assert_eq!(r1.recode.cache_busts, Some(0));
        assert!(r1.delta.total_input_saved_pct.unwrap() >= 25.0);
        assert!(r1.delta.cost_saved_pct.unwrap_or(0.0) >= 35.0);
        let md = format_markdown(&r1);
        assert!(md.contains("Recodeing Cost & Token-Efficiency Benchmark"));
        assert!(md.contains("3/3"));
        assert_eq!(show_cost(None), "unpriced");
        assert_eq!(show_cost(Some(1_200)), "$0.0012");
        assert_eq!(show_cost(Some(20)), "<$0.0001", "not nothing");
    }

    #[tokio::test]
    async fn polyglot_and_unplugged_arms_pass_python_typescript_and_rust_graders() {
        let report = run_benchmark_with_options(
            "claude-sonnet-5-5",
            None,
            BenchOptions {
                suite: BenchSuite::All,
                include_unplugged: true,
            },
        )
        .await
        .unwrap();

        assert_eq!(report.naive.passed, 6);
        assert_eq!(report.recode.passed, 6);
        let unplugged = report.unplugged.as_ref().expect("unplugged summary");
        assert_eq!(unplugged.passed, 6);
        assert_eq!(unplugged.cache_busts, Some(0));
        assert!(
            unplugged.total_input_tokens.unwrap() < report.naive.total_input_tokens.unwrap(),
            "unplugged harness should use far fewer input tokens than naive loop"
        );
        let md = format_markdown(&report);
        assert!(md.contains("Recodeing `--unplugged`"));
        assert!(md.contains("6/6"));
    }

    async fn live(steps: Vec<MockStep>) -> (serde_json::Value, String) {
        let target = LiveBenchTarget {
            provider: Arc::new(MockProvider::with_steps("live", steps)),
            model: "some-model".to_owned(),
            max_cost_micro_usd: None,
        };
        let report = run_benchmark("some-model", Some(&target)).await.unwrap();
        (
            serde_json::to_value(&report).unwrap(),
            format_markdown(&report),
        )
    }

    #[tokio::test]
    async fn what_a_live_provider_does_not_report_is_unknown_and_not_zero() {
        let (report, table) = live(vec![MockStep::text("I did nothing."); 40]).await;
        for part in [&report["naive"], &report["recode"], &report["tasks"][0]] {
            for field in [
                "fresh_input_tokens",
                "cache_read_tokens",
                "total_input_tokens",
                "output_tokens",
                "cache_hit_pct",
                "cache_busts",
                "cost_micro_usd",
            ] {
                assert!(part[field].is_null(), "{field}: {part}");
            }
        }
        assert!(report["delta"]["total_input_saved_pct"].is_null());
        assert!(
            table.contains("| **Total Input Tokens** | unknown | unknown | n/a |"),
            "{table}"
        );
        assert!(
            table.contains("| **Mid-Turn Cache Busts** | unknown | unknown | n/a |"),
            "{table}"
        );
        assert!(
            !table.contains("--offline"),
            "a live run cannot be repeated offline: {table}"
        );
    }

    #[tokio::test]
    async fn a_task_that_only_the_baseline_passed_is_called_a_regression() {
        let mut steps = (cases_for_suite(BenchSuite::Core)[0].script)();
        steps.extend(vec![MockStep::text("I did nothing."); 40]);
        let (report, table) = live(steps).await;
        assert_eq!(
            (&report["naive"]["passed"], &report["recode"]["passed"]),
            (&json!(1), &json!(0))
        );
        assert!(table.contains("| 1/3 | 0/3 | 1 regression |"), "{table}");
    }
}
