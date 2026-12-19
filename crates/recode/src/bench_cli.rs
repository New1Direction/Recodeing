//! CLI entrypoint for `recode bench` — reproducible Cost & Token-Efficiency Benchmark.

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use recode_agent::bench::{
    BenchOptions, BenchSuite, LiveBenchTarget, format_markdown, run_benchmark_with_options,
};
use recode_agent::budget::RunUsage;
use recode_core::paths::Dirs;
use recode_ext::settings;
use recode_llm::connect::{Choice, Lookups, connect};
use std::path::PathBuf;

/// Resolve command output head/tail budget and overflow log directory. Defaults to a 12 KiB
/// inline cap (4 KiB head + 8 KiB tail) with redacted overflow logs when not explicitly overridden.
pub(crate) fn resolve_output_options(
    tools: &recode_core::config::ToolSettings,
    cli_max_output_bytes: Option<u64>,
) -> (Option<usize>, Option<usize>, Option<PathBuf>) {
    let mut effective = tools.clone();
    if let Some(cap) = cli_max_output_bytes {
        effective.max_command_output_bytes = Some(cap);
    } else if effective.max_command_output_bytes.is_none() {
        let defaults = recode_core::config::ToolSettings::default();
        if effective.output_head_bytes == defaults.output_head_bytes
            && effective.output_tail_bytes == defaults.output_tail_bytes
        {
            effective.max_command_output_bytes = Some(12 * 1024);
        }
    }
    let (head, tail) = effective.effective_command_output_budget();
    let log_dir = Dirs::from_env().ok().map(|d| d.cache.join("cmd-logs"));
    (Some(head), Some(tail), log_dir)
}

pub(crate) fn eval_cost_label(mut costs: impl Iterator<Item = Option<u64>>) -> String {
    costs
        .try_fold(0u64, |sum, c| sum.checked_add(c?))
        .map_or_else(
            || "cost unknown".into(),
            |micro| format!("cost ${:.4}", micro as f64 / 1_000_000.0),
        )
}

pub(crate) fn usage_summary_json(u: RunUsage) -> serde_json::Value {
    let total_in = u.input_tokens.unwrap_or(0)
        + u.cache_read_tokens.unwrap_or(0)
        + u.cache_write_tokens.unwrap_or(0);
    let cache_hit_pct = if total_in > 0 {
        u.cache_read_tokens
            .map(|cr| ((cr as f64 / total_in as f64) * 1000.0).round() / 10.0)
    } else {
        None
    };
    serde_json::json!({
        "requests": u.completed_requests,
        "input_tokens": u.input_tokens,
        "cache_read_tokens": u.cache_read_tokens,
        "cache_write_tokens": u.cache_write_tokens,
        "output_tokens": u.output_tokens,
        "cache_hit_pct": cache_hit_pct,
        "spent_micro_usd": u.spent_micro_usd,
    })
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub(crate) enum BenchSuiteArg {
    /// Core 3-task multi-file efficiency & log-storm suite.
    #[default]
    Core,
    /// Polyglot 3-task Python (`unittest`), TypeScript (`node`), and Rust (`rustc --test`) suite.
    Polyglot,
    /// Combined 6-task suite (`core` + `polyglot`).
    All,
}

impl From<BenchSuiteArg> for BenchSuite {
    fn from(value: BenchSuiteArg) -> Self {
        match value {
            BenchSuiteArg::Core => Self::Core,
            BenchSuiteArg::Polyglot => Self::Polyglot,
            BenchSuiteArg::All => Self::All,
        }
    }
}

#[derive(Args, Debug)]
pub(crate) struct BenchArgs {
    /// Run deterministic zero-API-cost wire-prefix simulation (default when no --provider is set).
    #[arg(long)]
    pub(crate) offline: bool,
    /// Task suite to execute (`core`, `polyglot` Python/TypeScript/Rust, or `all`).
    #[arg(long, value_enum, default_value_t = BenchSuiteArg::Core)]
    pub(crate) suite: BenchSuiteArg,
    /// Include the minimal Bitter-Lesson `--unplugged` harness (`execute_command` + meter + comp) as a third arm.
    #[arg(long)]
    pub(crate) unplugged: bool,
    /// Model rate card to price simulated tokens against in `--offline` mode
    /// (e.g. `claude-sonnet-5-5`, `claude-opus-5-5`, `deepseek-flash`, `gpt-6-sol`).
    #[arg(long, default_value = "claude-sonnet-5-5")]
    pub(crate) price_as: String,
    /// Optional live provider connection name (`anthropic`, `claude-agent`, `chatgpt`, `openai`,
    /// `deepseek`, `gemini`, `openrouter`, `local`).
    #[arg(long)]
    pub(crate) provider: Option<String>,
    /// Live model ID when `--provider` is specified.
    #[arg(long)]
    pub(crate) model: Option<String>,
    /// Hard USD spend ceiling per task attempt when running against a live provider.
    #[arg(long, default_value = "1.0")]
    pub(crate) max_usd: f64,
    /// Output copy-paste Markdown table for READMEs and PRs.
    #[arg(long)]
    pub(crate) markdown: bool,
    /// Output machine-readable JSON receipt (`recode-bench@v1`).
    #[arg(long)]
    pub(crate) json: bool,
}

fn default_model_for(choice: Choice) -> &'static str {
    match choice {
        Choice::Anthropic => "claude-sonnet-5-5",
        Choice::ClaudeAgent => "sonnet",
        Choice::Chatgpt => "gpt-6.3-astra",
        Choice::Openai => "gpt-6-sol",
        Choice::Deepseek => "deepseek-flash",
        Choice::Gemini | Choice::GeminiAgent => "gemini-4-pro",
        Choice::Openrouter => "anthropic/claude-sonnet-5-5",
        Choice::Local => "local",
    }
}

pub(crate) async fn run(args: BenchArgs) -> Result<()> {
    let live_target = if let Some(provider_name) = args.provider.as_deref() {
        if args.offline {
            bail!("choose either --offline or --provider, not both");
        }
        let choice = Choice::parse(provider_name).ok_or_else(|| {
            anyhow::anyhow!(
                "unknown provider `{provider_name}`; expected one of {}",
                Choice::ALL.map(Choice::as_str).join(", ")
            )
        })?;
        let dirs = Dirs::from_env().ok();
        let cwd = std::env::current_dir().ok();
        let loaded = match (dirs.as_ref(), cwd.as_ref()) {
            (Some(d), Some(c)) => {
                settings::load(d, Some(c.as_path()), None)
                    .context("cannot load settings")?
                    .without_project_authority()
                    .context("cannot resolve trusted settings")?
                    .0
            }
            _ => Default::default(),
        };
        let credential = |name: &str| recode_ext::secrets::resolve(dirs.as_ref(), name);
        let expand_headers = |headers: &std::collections::BTreeMap<String, String>| {
            settings::expand_env_map(headers, &|name| std::env::var(name).ok())
                .map_err(|error| error.to_string())
        };
        let lookups = Lookups {
            credential: &credential,
            expand_headers: &expand_headers,
            dirs: dirs.as_ref(),
            cwd,
        };
        let provider = connect(choice, &loaded, &lookups)
            .with_context(|| format!("cannot connect provider `{provider_name}`"))?;
        let model = args
            .model
            .clone()
            .unwrap_or_else(|| default_model_for(choice).to_owned());
        let max_micro = if args.max_usd > 0.0 {
            Some((args.max_usd * 1_000_000.0).round() as u64)
        } else {
            None
        };
        Some(LiveBenchTarget {
            provider,
            model,
            max_cost_micro_usd: max_micro,
        })
    } else {
        None
    };

    let price_model = live_target
        .as_ref()
        .map(|t| t.model.as_str())
        .unwrap_or(args.price_as.as_str());
    let report = run_benchmark_with_options(
        price_model,
        live_target.as_ref(),
        BenchOptions {
            suite: args.suite.into(),
            include_unplugged: args.unplugged,
        },
    )
    .await
    .context("benchmark run failed")?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if args.markdown {
        print!("{}", format_markdown(&report));
    } else {
        print!("{}", format_markdown(&report));
        println!("\nPer-task breakdown:");
        for t in &report.tasks {
            let cost = t
                .cost_micro_usd
                .map(|m| format!("${:.4}", m as f64 / 1_000_000.0))
                .unwrap_or_else(|| "unpriced".into());
            println!(
                "  {:<24} [{:<10}] {:<9} pass={} in={} cache={:.1}% busts={} tool_out={}B cost={}",
                t.task,
                t.language,
                t.arm,
                t.passed,
                t.total_input_tokens,
                t.cache_hit_pct,
                t.cache_busts,
                t.tool_output_bytes,
                cost,
            );
        }
    }
    Ok(())
}
