//! What `recode bench` measured: the figures of each task and arm, how they add up, and the table.
//!
//! A figure that nobody measured is `None` here, `null` in JSON and "unknown" in the table, never 0.
//! A sum with an unknown part is unknown, as the known part would pass for the whole.

use super::{BenchArm, BenchSuite};
use recode_core::dollars::{Digits, dollars};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchTaskMetrics {
    pub task: String,
    pub language: String,
    pub arm: BenchArm,
    pub passed: bool,
    pub requests: u64,
    pub fresh_input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub total_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_hit_pct: Option<f64>,
    /// Only the offline meter can count these.
    pub cache_busts: Option<u64>,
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
    pub fresh_input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub total_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_hit_pct: Option<f64>,
    pub cache_busts: Option<u64>,
    pub tool_output_bytes: u64,
    pub cost_micro_usd: Option<u64>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchDelta {
    pub total_input_saved_pct: Option<f64>,
    pub tool_output_saved_pct: Option<f64>,
    pub cache_hit_gain_pp: Option<f64>,
    pub cache_busts_eliminated: Option<i64>,
    pub cost_saved_pct: Option<f64>,
    pub cost_saved_micro_usd: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchReport {
    pub format: String,
    pub suite: BenchSuite,
    pub accounting: String,
    pub provider: String,
    pub model: String,
    pub price_card: String,
    pub tasks: Vec<BenchTaskMetrics>,
    pub naive: BenchArmSummary,
    pub recode: BenchArmSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unplugged: Option<BenchArmSummary>,
    pub delta: BenchDelta,
    pub receipt_sha256: String,
}

/// `accounting` of a run against a real provider.
pub(super) const LIVE_ACCOUNTING: &str = "live_provider_metered";

fn to_one_decimal(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn sum(mut counts: impl Iterator<Item = Option<u64>>) -> Option<u64> {
    counts.try_fold(0u64, |sum, count| Some(sum.saturating_add(count?)))
}

/// Everything the model read. Providers that do not report their cache count it as fresh input.
pub fn total_input(
    fresh: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
) -> Option<u64> {
    Some(
        fresh?
            .saturating_add(cache_read.unwrap_or(0))
            .saturating_add(cache_write.unwrap_or(0)),
    )
}

/// How much of what the model read came from the cache, in percent. Unknown when either is.
pub fn cache_hit_pct(cache_read: Option<u64>, total_input: Option<u64>) -> Option<f64> {
    let total = total_input.filter(|total| *total > 0)?;
    Some(to_one_decimal(cache_read? as f64 / total as f64 * 100.0))
}

/// How much less `after` is than `before`. Below 0 when it is more.
fn saved_pct(before: Option<u64>, after: Option<u64>) -> Option<f64> {
    let before = before.filter(|before| *before > 0)? as f64;
    Some(to_one_decimal((before - after? as f64) / before * 100.0))
}

fn fewer(before: Option<u64>, after: Option<u64>) -> Option<i64> {
    Some(before? as i64 - after? as i64)
}

pub(super) fn summarize_arm(arm: BenchArm, tasks: &[BenchTaskMetrics]) -> BenchArmSummary {
    let own: Vec<&BenchTaskMetrics> = tasks.iter().filter(|task| task.arm == arm).collect();
    let add = |field: fn(&BenchTaskMetrics) -> Option<u64>| sum(own.iter().map(|task| field(task)));
    let cache_read_tokens = add(|task| task.cache_read_tokens);
    let total_input_tokens = add(|task| task.total_input_tokens);
    BenchArmSummary {
        arm,
        passed: own.iter().filter(|task| task.passed).count(),
        total: own.len(),
        requests: own.iter().map(|task| task.requests).sum(),
        fresh_input_tokens: add(|task| task.fresh_input_tokens),
        cache_read_tokens,
        cache_write_tokens: add(|task| task.cache_write_tokens),
        total_input_tokens,
        output_tokens: add(|task| task.output_tokens),
        cache_hit_pct: cache_hit_pct(cache_read_tokens, total_input_tokens),
        cache_busts: add(|task| task.cache_busts),
        tool_output_bytes: own.iter().map(|task| task.tool_output_bytes).sum(),
        cost_micro_usd: add(|task| task.cost_micro_usd),
        elapsed_ms: own.iter().map(|task| task.elapsed_ms).sum(),
    }
}

pub(super) fn delta(naive: &BenchArmSummary, recode: &BenchArmSummary) -> BenchDelta {
    BenchDelta {
        total_input_saved_pct: saved_pct(naive.total_input_tokens, recode.total_input_tokens),
        tool_output_saved_pct: saved_pct(
            Some(naive.tool_output_bytes),
            Some(recode.tool_output_bytes),
        ),
        cache_hit_gain_pp: recode
            .cache_hit_pct
            .zip(naive.cache_hit_pct)
            .map(|(after, before)| to_one_decimal(after - before)),
        cache_busts_eliminated: fewer(naive.cache_busts, recode.cache_busts),
        cost_saved_pct: saved_pct(naive.cost_micro_usd, recode.cost_micro_usd),
        cost_saved_micro_usd: fewer(naive.cost_micro_usd, recode.cost_micro_usd),
    }
}

fn unknown() -> String {
    "unknown".to_owned()
}

/// A count for people, or "unknown".
pub fn show_count(count: Option<u64>) -> String {
    count.map_or_else(unknown, |count| count.to_string())
}

/// A share for people, or "unknown".
pub fn show_percent(share: Option<f64>) -> String {
    share.map_or_else(unknown, |share| format!("{share:.1}%"))
}

/// A cost for people. It is "unpriced" when a model has no price or a count is missing.
pub fn show_cost(micro_usd: Option<u64>) -> String {
    micro_usd.map_or_else(
        || "unpriced".to_owned(),
        |micro| dollars(micro, Digits::Four),
    )
}

fn show_change(saved_pct: Option<f64>) -> String {
    saved_pct.map_or_else(|| "n/a".to_owned(), |saved| format!("{:+.1}%", -saved))
}

/// The tasks that the baseline got right and Recodeing did not.
fn regressions(tasks: &[BenchTaskMetrics]) -> String {
    let passed = |arm: BenchArm, name: &str| {
        tasks
            .iter()
            .any(|task| task.arm == arm && task.task == name && task.passed)
    };
    let lost = tasks
        .iter()
        .filter(|task| task.arm == BenchArm::Recode && !task.passed)
        .filter(|task| passed(BenchArm::Naive, &task.task))
        .count();
    let word = if lost == 1 {
        "regression"
    } else {
        "regressions"
    };
    format!("{lost} {word}")
}

fn footer(report: &BenchReport) -> String {
    let receipt = &report.receipt_sha256[..16.min(report.receipt_sha256.len())];
    let (suite, prices) = (&report.suite, &report.price_card);
    let how = if report.accounting == LIVE_ACCOUNTING {
        "Measured against a live model, so another run gives other figures".to_owned()
    } else if report.unplugged.is_some() {
        format!(
            "Reproduce locally (~1.5s, zero API spend): `recode bench --offline --suite {suite} --unplugged --price-as {prices} --markdown`"
        )
    } else {
        format!(
            "Reproduce locally in ~1s (zero API spend): `recode bench --offline --suite {suite} --price-as {prices} --markdown`"
        )
    };
    format!("<sub>{how} · receipt SHA-256 `{receipt}…`</sub>\n")
}

/// Format a copy-paste Markdown proof table suitable for READMEs, PRs, and CI summaries.
pub fn format_markdown(report: &BenchReport) -> String {
    let arms: Vec<&BenchArmSummary> = [&report.naive, &report.recode]
        .into_iter()
        .chain(&report.unplugged)
        .collect();
    let row = |name: &str, cell: &dyn Fn(&BenchArmSummary) -> String, change: String| {
        let cells: Vec<String> = arms.iter().map(|arm| cell(arm)).collect();
        format!("| **{name}** | {} | {change} |\n", cells.join(" | "))
    };
    let (names, change) = if report.unplugged.is_some() {
        (
            "Recodeing Default | Recodeing `--unplugged`",
            "Delta (Default vs Naive)",
        )
    } else {
        ("Recodeing Stack", "Delta")
    };
    let delta = &report.delta;
    let gain = delta
        .cache_hit_gain_pp
        .map_or_else(|| "n/a".to_owned(), |gain| format!("{gain:+.1} pp"));
    let busts = match delta.cache_busts_eliminated {
        None => "n/a".to_owned(),
        Some(0) => "0".to_owned(),
        Some(fewer) => format!("{:+}", -fewer),
    };
    [
        format!(
            "### Recodeing Cost & Token-Efficiency Benchmark (`{}` · suite `{}` · `{}`)\n\n",
            report.price_card, report.suite, report.accounting
        ),
        format!("| Metric | Naive Loop (Baseline) | {names} | {change} |\n"),
        format!("| --- |{}\n", " ---: |".repeat(arms.len() + 1)),
        row(
            "Tasks Passed (On-Disk Grader)",
            &|arm| format!("{}/{}", arm.passed, arm.total),
            regressions(&report.tasks),
        ),
        row(
            "Total Input Tokens",
            &|arm| show_count(arm.total_input_tokens),
            show_change(delta.total_input_saved_pct),
        ),
        row(
            "Prompt Cache Hit Rate",
            &|arm| show_percent(arm.cache_hit_pct),
            gain,
        ),
        row(
            "Mid-Turn Cache Busts",
            &|arm| show_count(arm.cache_busts),
            busts,
        ),
        row(
            "Tool Output Context Bytes",
            &|arm| format!("{} B", arm.tool_output_bytes),
            show_change(delta.tool_output_saved_pct),
        ),
        row(
            &format!("Total Spend (`{}`)", report.price_card),
            &|arm| show_cost(arm.cost_micro_usd),
            format!("**{}**", show_change(delta.cost_saved_pct)),
        ),
        "\n".to_owned(),
        footer(report),
    ]
    .concat()
}
