//! The first, deliberately small `recode` command.

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use recode_agent::budget::{CostReservation, RunBudget, RunLimits, RunUsage};
use recode_agent::eval::{self, EvalOptions, EvalOutcome};
use recode_agent::swarm::{self, SwarmCheck, SwarmOptions, SwarmProviders, SwarmUpdate};
use recode_agent::{Agent, Update};
use recode_core::config::{ConnectionKind, GateMode};
use recode_core::paths::Dirs;
use recode_core::{Answer, Provider};
use recode_llm::{
    AnthropicProvider, ConnectionSpec, HttpOptions, MockProvider, OpenAiResponsesProvider,
};
use recode_store::{ReelPage, ReelQuery, Store};
use recode_tools::{Booth, ExecutionOptions};
use std::ffi::OsStr;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(version, about = "A small terminal coding assistant")]
struct Args {
    /// Run one prompt and exit. Without this, read prompts from stdin.
    #[arg(short = 'x', long)]
    prompt: Option<String>,
    /// Model ID. Can also be set with RECODE_MODEL.
    #[arg(long, env = "RECODE_MODEL")]
    model: Option<String>,
    /// AI provider, selected explicitly.
    #[arg(long, value_enum, default_value = "anthropic")]
    provider: ProviderArg,
    /// Use a local recode-mock@v1 script instead of an AI provider.
    #[arg(long, value_name = "FILE")]
    mock: Option<PathBuf>,
    /// Command sandbox: off, auto (report fallback), or required (fail closed).
    #[arg(long, value_enum, default_value = "off")]
    booth: BoothArg,
    /// Permissions: free, workspace, or ask before every change.
    #[arg(long, value_enum, default_value = "free")]
    gate: GateArg,
    /// Resume a completed saved conversation by its take ID or unique prefix.
    #[arg(long, value_name = "TAKE_ID", conflicts_with = "no_save")]
    resume: Option<String>,
    /// Keep this conversation in memory only.
    #[arg(long)]
    no_save: bool,
    /// List up to 50 saved conversations, without contacting a model.
    #[arg(long, conflicts_with_all = ["prompt", "resume", "no_save"])]
    list_takes: bool,
    /// Run a bounded local team on a separate project copy. Requires -x.
    #[arg(long, requires = "prompt", conflicts_with = "resume")]
    swarm: bool,
    /// Existing parent for the private workspace (default: temp; home when running a check).
    #[arg(long, value_name = "DIR", requires = "swarm")]
    swarm_dir: Option<PathBuf>,
    /// Run one user-supplied check in a separate copy; OS sandbox is required.
    #[arg(long, value_name = "COMMAND", requires = "swarm")]
    swarm_check: Option<String>,
    /// Wall-clock timeout for each requested check, including VM startup (default: 120000 ms).
    #[arg(long, value_name = "MILLISECONDS", requires = "swarm_check", value_parser = clap::value_parser!(u64).range(1..=1_800_000))]
    swarm_check_timeout_ms: Option<u64>,
    /// Run the requested check in a pinned, disposable VM described by this configuration.
    #[arg(long, value_name = "CONFIG", requires = "swarm_check")]
    swarm_vm: Option<PathBuf>,
    /// Let the builder consider one reviewer report, then review the changes again.
    #[arg(long, requires = "swarm")]
    swarm_review_repair: bool,
    /// Maximum model calls shared across a swarm or across this conversation.
    #[arg(long, value_name = "COUNT", value_parser = clap::value_parser!(u32).range(1..))]
    max_requests: Option<u32>,
    /// Largest output token cap sent with any one model request (default: 8192).
    #[arg(long, value_name = "TOKENS", value_parser = clap::value_parser!(u32).range(1..))]
    output_per_request: Option<u32>,
    /// Limit the sum of output token caps requested across a run, without refunds.
    #[arg(long, value_name = "TOKENS", value_parser = clap::value_parser!(u64).range(1..))]
    max_requested_output: Option<u64>,
    /// Stop when user-declared per-request cost reservations exceed this amount (not a billing cap).
    #[arg(long, requires = "reserve_micro_usd_per_request", conflicts_with = "eval", value_parser = clap::value_parser!(u64).range(1..))]
    max_reserved_micro_usd: Option<u64>,
    /// Estimated micro-USD to reserve before every model request, without refunds.
    #[arg(long, requires = "max_reserved_micro_usd", conflicts_with = "eval", value_parser = clap::value_parser!(u64).range(1..))]
    reserve_micro_usd_per_request: Option<u64>,
    /// Compare a single builder and the swarm on three local file-editing fixtures.
    #[arg(long, conflicts_with_all = ["prompt", "resume", "list_takes", "swarm"])]
    eval: bool,
    /// Attempts per fixture and arm (1 to 5; default: 1).
    #[arg(long, requires = "eval", value_parser = clap::value_parser!(u32).range(1..=5))]
    eval_attempts: Option<u32>,
    /// Evaluate three compiled C exercises in a configured disposable VM with tcc.
    #[arg(long, requires = "eval", value_name = "CONFIG")]
    eval_vm: Option<PathBuf>,
    /// Print the evaluation report as JSON instead of a table.
    #[arg(long, requires = "eval")]
    eval_json: bool,
    /// Inspect a swarm workspace's phase journal without contacting a model.
    #[arg(long, value_name = "DIR", conflicts_with_all = ["prompt", "resume", "list_takes", "swarm", "eval"])]
    swarm_inspect: Option<PathBuf>,
    /// Review and verify a finished swarm proposal against the current project without writing it.
    #[arg(long, value_name = "DIR", conflicts_with_all = ["prompt", "resume", "list_takes", "swarm", "eval", "swarm_inspect", "swarm_apply", "doctor"])]
    swarm_plan: Option<PathBuf>,
    /// Apply a previously reviewed plan to the current project; requires its exact plan ID.
    #[arg(long, value_name = "DIR", requires = "swarm_plan_id", conflicts_with_all = ["prompt", "resume", "list_takes", "swarm", "eval", "swarm_inspect", "swarm_plan", "doctor"])]
    swarm_apply: Option<PathBuf>,
    /// Plan ID printed by --swarm-plan.
    #[arg(long, value_name = "ID", requires = "swarm_apply")]
    swarm_plan_id: Option<String>,
    /// Run a bounded read-only JSON batch against two local snapshot workers, without a model.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["prompt", "resume", "list_takes", "swarm", "eval", "swarm_inspect", "swarm_plan", "swarm_apply", "doctor"])]
    worker_batch: Option<PathBuf>,
    /// Maximum concurrent worker calls (1 to 4; default: 2).
    #[arg(long, requires = "worker_batch", value_parser = clap::value_parser!(u32).range(1..=4))]
    worker_parallelism: Option<u32>,
    /// Report native command-sandbox capabilities without contacting a model.
    #[arg(long, conflicts_with_all = ["prompt", "resume", "list_takes", "swarm", "eval", "swarm_inspect"])]
    doctor: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum BoothArg {
    Off,
    Auto,
    Required,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum GateArg {
    Free,
    Workspace,
    Ask,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ProviderArg {
    Anthropic,
    Openai,
}

fn main() -> Result<()> {
    let argv: Vec<_> = std::env::args_os().collect();
    if argv.get(1).is_some_and(|arg| arg == OsStr::new("__jail")) {
        let code = recode_ffi::jail_main(&argv).unwrap_or(126);
        std::process::exit(code);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run_cli())
}

async fn run_cli() -> Result<()> {
    let args = Args::parse();
    let reservation = cost_reservation(&args);
    if let Some(path) = &args.worker_batch {
        let batch = swarm::workers::BatchFile::from_file(path)?;
        let project = std::env::current_dir().context("cannot find the current directory")?;
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| project.clone());
        let dirs = Dirs::from_env().ok();
        let report = swarm::workers::run_local(
            &project,
            &home,
            dirs.as_ref(),
            batch,
            args.worker_parallelism.unwrap_or(2) as usize,
        )
        .await?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        if report
            .results
            .iter()
            .any(|result| !result.outcome.is_success())
        {
            bail!(
                "one or more worker calls did not complete successfully; inspect each result; no call was retried"
            );
        }
        return Ok(());
    }
    if args.list_takes {
        let path = Dirs::from_env()?.db_file();
        let entries = tokio::task::spawn_blocking(move || -> Result<_> {
            let store = Store::open(path)?;
            store.recover()?;
            Ok(store.reel(&ReelQuery::default(), &ReelPage::first(50))?)
        })
        .await??;
        for entry in entries {
            println!(
                "{}  {}  {}  {:?}",
                entry.take.id, entry.take.state, entry.take.model, entry.take.project_root
            );
        }
        return Ok(());
    }
    if args.doctor {
        let caps = recode_ffi::probe_jail()?;
        println!("Command sandbox: {}", terminal_safe(&caps.mechanism));
        println!("{}", terminal_safe(&caps.detail));
        println!(
            "Write confinement: {}; network denial: {}; loopback-only networking: {}",
            caps.fs_confine, caps.net_deny, caps.net_loopback
        );
        println!(
            "This probes only the native jail. VM checks require an explicit --swarm-vm configuration."
        );
        return Ok(());
    }
    if let Some(workspace) = &args.swarm_inspect {
        let summary = swarm::progress::inspect(workspace)?;
        println!(
            "Phase journal: {}",
            terminal_safe(&workspace.join("progress.jsonl").to_string_lossy())
        );
        for record in &summary.records {
            println!("{:?}: {:?}", record.phase, record.status);
        }
        if summary.complete && !summary.incomplete_tail {
            println!(
                "The coordinator finished. A completed run may still contain a failed check; inspect the full report."
            );
        } else {
            println!(
                "The run was not recorded as complete. Inspect the workspace and saved conversations before doing more work; no action was replayed."
            );
        }
        if let Some(phase) = summary.active {
            println!("The outcome of the active {phase:?} phase is unknown.");
        }
        if summary.incomplete_tail {
            println!("The journal has an incomplete final record; its outcome is unknown.");
        }
        match swarm::handoff::inspect(workspace)? {
            Some(state) => {
                println!(
                    "Application target: {}",
                    state
                        .project
                        .as_deref()
                        .map(terminal_safe)
                        .unwrap_or_else(|| "unknown".into())
                );
                println!(
                    "Application plan: {}",
                    state.plan_id.as_deref().unwrap_or("unknown")
                );
                println!(
                    "Recorded completed files: {}",
                    if state.applied.is_empty() {
                        "none".into()
                    } else {
                        state.applied.join(", ")
                    }
                );
                if let Some(path) = state.active {
                    println!(
                        "The outcome for {} is unknown; inspect that file before doing anything else.",
                        terminal_safe(&path)
                    );
                }
                if state.complete && !state.incomplete_tail {
                    println!("The application journal records completion.");
                } else {
                    println!(
                        "The application was interrupted or incomplete; no changes were replayed."
                    );
                }
            }
            None => println!("No application attempt is recorded."),
        }
        match swarm::progress::preview(workspace) {
            Ok(preview) => {
                println!(
                    "Current retained changes (copies may still be changing; this is not a checkpoint):"
                );
                println!(
                    "Changed files: {}",
                    if preview.paths.is_empty() {
                        "none".into()
                    } else {
                        preview.paths.join(", ")
                    }
                );
                if !preview.diff.is_empty() {
                    println!("{}", terminal_safe(&preview.diff));
                }
                if preview.truncated {
                    println!("[diff truncated; inspect retained files]");
                }
            }
            Err(_) => {
                println!("Retained copies could not be previewed; inspect the workspace directly.")
            }
        }
        return Ok(());
    }
    if let Some(workspace) = args.swarm_plan.as_ref().or(args.swarm_apply.as_ref()) {
        if swarm::handoff::inspect(workspace)?.is_some() {
            bail!(
                "an application attempt is already recorded; use --swarm-inspect and reconcile it before continuing"
            );
        }
        let project = std::env::current_dir().context("cannot find the current directory")?;
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| project.clone());
        let dirs = Dirs::from_env().ok();
        let plan = swarm::handoff::plan(workspace, &project, &home, dirs.as_ref())?;
        if let Some(id) = &args.swarm_plan_id {
            let count = swarm::handoff::apply(plan, id)?;
            println!(
                "Applied {count} file(s). Application journal: {}",
                terminal_safe(&workspace.join("apply.jsonl").to_string_lossy())
            );
            println!("Review and test the resulting project.");
        } else {
            println!(
                "Project: {}",
                terminal_safe(&plan.project().to_string_lossy())
            );
            println!(
                "Workspace: {}",
                terminal_safe(&plan.workspace().to_string_lossy())
            );
            match plan.check() {
                swarm::handoff::CheckState::Passed => {
                    println!(
                        "The last requested check passed earlier in a separate copy; this plan does not prove it covered these exact files."
                    )
                }
                swarm::handoff::CheckState::NotRequested => println!(
                    "No check was requested; the proposal has not been tested by the swarm."
                ),
            }
            println!("Changes: {}", plan.changes().len());
            for change in plan.changes() {
                println!(
                    "  {} {}",
                    match change.kind {
                        swarm::handoff::ChangeKind::Create => "create",
                        swarm::handoff::ChangeKind::Update => "update",
                    },
                    terminal_safe(&change.path)
                );
            }
            if !plan.diff().is_empty() {
                let safe_diff = terminal_safe(plan.diff());
                println!("\n{safe_diff}");
                if safe_diff != plan.diff() {
                    println!(
                        "[control characters replaced; inspect the retained files before applying]"
                    );
                }
            }
            if plan.diff_truncated() {
                println!("[diff truncated; inspect the retained files before applying]");
            }
            println!("Plan ID: {}", plan.id());
            if !plan.changes().is_empty() {
                let executable = std::env::current_exe()
                    .ok()
                    .and_then(|path| path.to_str().map(str::to_owned))
                    .filter(|text| !text.chars().any(char::is_control))
                    .unwrap_or_else(|| "recode".into());
                println!(
                    "After reviewing, from this project run: {} --swarm-apply {} --swarm-plan-id {}",
                    shell_quote(&executable),
                    shell_quote(&plan.workspace().to_string_lossy()),
                    plan.id()
                );
                println!(
                    "Stop concurrent project writers first. Multi-file application is not atomic."
                );
            }
        }
        return Ok(());
    }
    let provider: Arc<dyn Provider> = if let Some(path) = args.mock.as_ref() {
        Arc::new(MockProvider::from_file("mock", path).context("cannot load mock script")?)
    } else if matches!(args.provider, ProviderArg::Anthropic) {
        let key = std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .filter(|key| !key.trim().is_empty())
            .or_else(|| {
                std::env::var("ANTHROPIC_AUTH_TOKEN")
                    .ok()
                    .filter(|key| !key.trim().is_empty())
            });
        if key.is_none() {
            bail!(
                "set ANTHROPIC_API_KEY or ANTHROPIC_AUTH_TOKEN, or use --mock with a local script"
            );
        }
        let spec = ConnectionSpec::new(
            "anthropic",
            ConnectionKind::Anthropic,
            "https://api.anthropic.com",
        )
        .with_key("ANTHROPIC_API_KEY or ANTHROPIC_AUTH_TOKEN", key.as_deref());
        Arc::new(AnthropicProvider::new(spec, &HttpOptions::default())?)
    } else {
        let key = std::env::var("OPENAI_API_KEY")
            .ok()
            .filter(|key| !key.trim().is_empty());
        if key.is_none() {
            bail!("set OPENAI_API_KEY to use the OpenAI provider");
        }
        let spec = ConnectionSpec::new(
            "openai",
            ConnectionKind::OpenaiResponses,
            "https://api.openai.com",
        )
        .with_key("OPENAI_API_KEY", key.as_deref());
        Arc::new(OpenAiResponsesProvider::new(spec, &HttpOptions::default())?)
    };
    let cwd = std::env::current_dir().context("cannot find the current directory")?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| cwd.clone());
    let model = args.model.unwrap_or_else(|| match args.provider {
        ProviderArg::Anthropic => "claude-sonnet-5-5".into(),
        ProviderArg::Openai => "gpt-6-sol".into(),
    });
    let gate_mode = match args.gate {
        GateArg::Free => GateMode::Free,
        GateArg::Workspace => GateMode::Workspace,
        GateArg::Ask => GateMode::Ask,
    };
    if args.eval {
        let attempts = args.eval_attempts.unwrap_or(1);
        let max_requests = args.max_requests.unwrap_or(3 * 2 * attempts * 12);
        let code_vm = args
            .eval_vm
            .as_deref()
            .map(recode_tools::VmConfig::from_file)
            .transpose()?
            .map(Arc::new);
        eprintln!(
            "[evaluation: 3 fixtures, 2 arms, {attempts} attempt(s) each; at most {max_requests} model requests; cost is not capped]"
        );
        let report = eval::run(
            provider,
            EvalOptions {
                model,
                attempts,
                max_requests,
                output_per_request: args.output_per_request.unwrap_or(8192),
                max_requested_output: args.max_requested_output,
                code_vm: code_vm.clone(),
            },
            |case, arm, attempt| {
                eprintln!("[evaluation: {case}, {arm}, attempt {attempt}]");
            },
        )
        .await?;
        if args.eval_json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!(
                "Evaluation {} ({} / {})",
                report.format,
                report.provider,
                terminal_safe(&report.model)
            );
            println!(
                "Per attempt: at most {} requests; output per request {}; requested output cap {}",
                report.limits_per_attempt.max_requests,
                report.limits_per_attempt.output_per_request,
                report
                    .limits_per_attempt
                    .max_requested_output
                    .map_or_else(|| "not set".into(), |n| n.to_string())
            );
            println!("Case                  Arm      Attempt  Outcome  Requests  Time (ms)");
            for result in &report.attempts {
                println!(
                    "{:<21} {:<8} {:<8} {:<8} {:<9} {}{}",
                    result.case,
                    result.arm,
                    result.attempt,
                    format!("{:?}", result.outcome).to_lowercase(),
                    result.usage.admitted_requests,
                    result.elapsed_ms,
                    result
                        .detail
                        .as_ref()
                        .map_or_else(String::new, |detail| format!(" ({detail})"))
                );
            }
            for arm in ["single", "swarm"] {
                let passed = report
                    .attempts
                    .iter()
                    .filter(|a| a.arm == arm && a.outcome == EvalOutcome::Passed)
                    .count();
                let failed = report
                    .attempts
                    .iter()
                    .filter(|a| a.arm == arm && a.outcome == EvalOutcome::Failed)
                    .count();
                let errored = report
                    .attempts
                    .iter()
                    .filter(|a| a.arm == arm && a.outcome == EvalOutcome::Errored)
                    .count();
                let arm_results: Vec<_> = report.attempts.iter().filter(|a| a.arm == arm).collect();
                let total = |get: fn(&RunUsage) -> Option<u64>| {
                    arm_results
                        .iter()
                        .try_fold(0u64, |sum, result| sum.checked_add(get(&result.usage)?))
                        .map_or_else(|| "unknown".into(), |n| n.to_string())
                };
                println!(
                    "{arm}: {passed} passed, {failed} failed, {errored} errored; reported fresh input {}, cache read {}, cache write {}, output {}; cost unknown",
                    total(|u| u.input_tokens),
                    total(|u| u.cache_read_tokens),
                    total(|u| u.cache_write_tokens),
                    total(|u| u.output_tokens)
                );
            }
            if code_vm.is_some() {
                println!(
                    "These are three small C exercises compiled and tested in a disposable VM; this is not a general coding benchmark. Cost: unknown."
                );
            } else {
                println!(
                    "These are small file-editing fixtures; the C file is checked as text, not compiled. Cost: unknown."
                );
            }
        }
        if report
            .attempts
            .iter()
            .any(|attempt| attempt.outcome == EvalOutcome::Errored)
        {
            bail!("one or more evaluation attempts could not be scored; see the report");
        }
        return Ok(());
    }
    if args.swarm {
        let Some(prompt) = args.prompt.as_deref() else {
            bail!("--swarm requires a one-shot prompt with -x");
        };
        let store = if args.no_save {
            None
        } else {
            let path = Dirs::from_env()?.db_file();
            Some(Arc::new(
                tokio::task::spawn_blocking(move || Store::open(path)).await??,
            ))
        };
        let dirs = match Dirs::from_env() {
            Ok(dirs) => Some(dirs),
            Err(_) => {
                eprintln!("[guidance unavailable: no home directory is configured]");
                None
            }
        };
        if matches!(args.gate, GateArg::Ask) {
            eprintln!("[one-shot ask mode cannot approve edits; builder writes will be refused]");
        }
        eprintln!(
            "[swarm uses file tools only; --booth applies to shell commands and no shell is available to these roles]"
        );
        let workspace_parent = args.swarm_dir.unwrap_or_else(|| {
            if args.swarm_check.is_some() {
                home.clone()
            } else {
                std::env::temp_dir()
            }
        });
        let budget = Arc::new(RunBudget::with_cost_reservation(
            RunLimits {
                max_requests: args.max_requests.unwrap_or(32),
                output_per_request: args.output_per_request.unwrap_or(8192),
                max_requested_output: args.max_requested_output,
            },
            reservation,
        )?);
        let vm = args
            .swarm_vm
            .as_deref()
            .map(recode_tools::VmConfig::from_file)
            .transpose()?
            .map(Arc::new);
        let options = SwarmOptions {
            project: cwd,
            home,
            workspace_parent,
            model,
            gate_mode,
            store,
            dirs,
            check: match args.swarm_check {
                Some(command) => Some(SwarmCheck {
                    command,
                    launcher: Some(std::env::current_exe()?),
                    timeout_ms: args.swarm_check_timeout_ms.unwrap_or(120_000),
                    vm,
                }),
                None => None,
            },
            budget: Some(budget.clone()),
            review_repair: args.swarm_review_repair,
        };
        let report = swarm::run(options, SwarmProviders::single(provider), prompt, |event| match event {
            SwarmUpdate::Phase(text) => eprintln!("[{text}]") ,
            SwarmUpdate::Workspace { path, stats } => eprintln!("[private workspace: {} | copied: {}, excluded entries: {}, protected or credential-like: {}, unsupported: {}, depth limited: {}]", path.display(), stats.copied, stats.excluded_entries, stats.protected_or_secret, stats.unsupported, stats.depth_limited),
            SwarmUpdate::Take { role, id } => eprintln!("[saved {role} conversation: {id}]") ,
            SwarmUpdate::Warning(text) => eprintln!("[warning: {}]", terminal_safe(text)) ,
        }).await;
        print_usage(&budget.usage()?);
        let report = report?;
        println!("Workspace: {}", report.workspace.display());
        println!("Phase journal: {}", report.progress_file.display());
        println!(
            "Proposed project: {}",
            report.workspace.join("work").display()
        );
        if let Some(path) = &report.diff_file {
            println!("Diff report: {}", path.display());
        }
        println!(
            "Changed files: {}",
            if report.changed_paths.is_empty() {
                "none".into()
            } else {
                report.changed_paths.join(", ")
            }
        );
        println!(
            "\nInvestigator ({} tool errors):\n{}",
            report.investigator.tool_errors,
            terminal_safe(&report.investigator.text)
        );
        println!(
            "\nTest scout ({} tool errors):\n{}",
            report.test_scout.tool_errors,
            terminal_safe(&report.test_scout.text)
        );
        println!(
            "\nBuilder ({} tool errors):\n{}",
            report.builder.tool_errors,
            terminal_safe(&report.builder.text)
        );
        if let Some(repair) = &report.repair {
            if let Some(first_check) = &repair.first_check {
                println!(
                    "\nInitial check before repair (error: {}):\n{}",
                    first_check.is_error,
                    terminal_safe(&first_check.text)
                );
            }
            println!(
                "\nFirst review ({} tool errors):\n{}",
                repair.first_review.tool_errors,
                terminal_safe(&repair.first_review.text)
            );
            println!(
                "\nChanges after that review: {}",
                if repair.changed_paths.is_empty() {
                    "none".into()
                } else {
                    repair.changed_paths.join(", ")
                }
            );
            if let Some(path) = &repair.incremental_diff_file {
                println!("Diff since first review: {}", path.display());
            }
            if !repair.incremental_diff.is_empty() {
                println!(
                    "\nDiff since first review:\n{}",
                    terminal_safe(&repair.incremental_diff)
                );
            }
            if repair.diff_truncated {
                println!("[incremental diff truncated; inspect the workspace]");
            }
        }
        println!(
            "\nReviewer ({} tool errors):\n{}",
            report.reviewer.tool_errors,
            terminal_safe(&report.reviewer.text)
        );
        let check_failed = report
            .check
            .as_ref()
            .is_some_and(|check| check.is_error || check.stale);
        match &report.check {
            None => println!("\nChecks: not run."),
            Some(check) if check.is_error => {
                println!(
                    "\nCheck failed or could not run:\n{}",
                    terminal_safe(&check.text)
                );
                if check.stale {
                    println!("The repair also attempted edits or files changed after this check.");
                }
            }
            Some(check) if check.stale => println!(
                "\nThe earlier check succeeded, but a repair attempted edits or files changed afterward. The current proposal needs another check:\n{}",
                terminal_safe(&check.text)
            ),
            Some(check) => println!(
                "\nCheck command exited successfully:\n{}",
                terminal_safe(&check.text)
            ),
        }
        println!("Proposed changes remain in the separate copy.");
        if !report.diff.is_empty() {
            println!("\nProposed diff:\n{}", terminal_safe(&report.diff));
        }
        if report.diff_truncated {
            println!("[diff truncated; inspect the workspace for all changes]");
        }
        if check_failed {
            bail!(
                "the requested check failed, could not run, or no longer covers the proposed files; see the report"
            );
        }
        return Ok(());
    }
    let mut agent = Agent::new(provider, model, &cwd, &home)?;
    let budget = if args.max_requests.is_some()
        || args.output_per_request.is_some()
        || args.max_requested_output.is_some()
        || args.max_reserved_micro_usd.is_some()
    {
        let budget = Arc::new(RunBudget::with_cost_reservation(
            RunLimits {
                max_requests: args.max_requests.unwrap_or(u32::MAX),
                output_per_request: args.output_per_request.unwrap_or(8192),
                max_requested_output: args.max_requested_output,
            },
            reservation,
        )?);
        agent.set_budget(budget.clone());
        Some(budget)
    } else {
        None
    };
    agent.set_gate_mode(gate_mode)?;
    let booth = match args.booth {
        BoothArg::Off => Booth::Off,
        BoothArg::Auto => Booth::Auto,
        BoothArg::Required => Booth::Required,
    };
    agent.set_execution_options(ExecutionOptions {
        booth,
        launcher: Some(std::env::current_exe()?),
        protected_paths: Vec::new(),
        read_allowed: None,
        vm: None,
    });
    if !args.no_save {
        let path = Dirs::from_env()?.db_file();
        let store = tokio::task::spawn_blocking(move || Store::open(path)).await??;
        let take = agent.attach_store(Arc::new(store), args.resume).await?;
        eprintln!("[saved conversation: {take}]");
    }
    match Dirs::from_env() {
        Ok(dirs) => {
            for warning in agent.load_initial_guidance(dirs).await? {
                eprintln!("[guidance: {}]", terminal_safe(&warning));
            }
        }
        Err(_) => eprintln!("[guidance unavailable: no home directory is configured]"),
    }
    eprintln!(
        "Recodeing: permission mode: {:?}; command booth: {:?}.",
        args.gate, args.booth
    );
    let can_ask = args.prompt.is_none() && io::stdin().is_terminal();
    if let Some(prompt) = args.prompt {
        let result = run(&mut agent, &prompt, can_ask).await;
        if let Some(budget) = &budget {
            print_usage(&budget.usage()?);
        }
        result?;
    } else {
        eprintln!("Enter a prompt, or /quit to exit.");
        loop {
            eprint!("recode> ");
            io::stderr().flush()?;
            let mut prompt = String::new();
            if io::stdin().read_line(&mut prompt)? == 0 {
                break;
            }
            let prompt = prompt.trim();
            if prompt == "/quit" {
                break;
            }
            if !prompt.is_empty() {
                let result = run(&mut agent, prompt, can_ask).await;
                if let Some(budget) = &budget {
                    print_usage(&budget.usage()?);
                }
                result?;
            }
        }
    }
    Ok(())
}

fn print_usage(usage: &RunUsage) {
    let count = |value: Option<u64>| value.map_or_else(|| "unknown".into(), |v| v.to_string());
    eprintln!(
        "[model requests admitted: {}; completed: {}; failed: {}; in flight: {}; requested output caps: {}; fresh input: {}; cache read: {}; cache write: {}; output: {}; reasoning: {}; cost: unknown]",
        usage.admitted_requests,
        usage.completed_requests,
        usage.failed_requests,
        usage.in_flight_requests,
        usage.requested_output_tokens,
        count(usage.input_tokens),
        count(usage.cache_read_tokens),
        count(usage.cache_write_tokens),
        count(usage.output_tokens),
        count(usage.reasoning_tokens),
    );
    if let (Some(reserved), Some(limit)) =
        (usage.reserved_micro_usd, usage.reservation_limit_micro_usd)
    {
        eprintln!(
            "[user-declared cost reservations: {reserved}/{limit} micro-USD; actual charges unknown, not a billing cap]"
        );
    }
}

fn cost_reservation(args: &Args) -> Option<CostReservation> {
    Some(CostReservation {
        max_micro_usd: args.max_reserved_micro_usd?,
        per_request_micro_usd: args.reserve_micro_usd_per_request?,
    })
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

async fn run(agent: &mut Agent, prompt: &str, can_ask: bool) -> Result<()> {
    agent
        .turn_asking(
            prompt,
            |update| match update {
                Update::Text(text) => {
                    print!("{}", terminal_safe(text));
                    let _ = io::stdout().flush();
                }
                Update::ToolCall(call) => {
                    if let Some(path) = call.input.get("path").and_then(|value| value.as_str()) {
                        eprintln!("\n[{:?} {:?}]", call.name, path);
                    } else {
                        eprintln!("\n[{:?}]", call.name);
                    }
                }
                Update::ToolResult(output) => {
                    if output.data.get("booth").and_then(|value| value.as_str())
                        == Some("unavailable")
                    {
                        eprintln!("[booth unavailable; command ran unconfined in auto mode]");
                    }
                    if output.is_error {
                        eprintln!("[tool failed]");
                    }
                }
                Update::Notice(text) => eprintln!("[{}]", terminal_safe(text)),
            },
            can_ask,
            |question| {
                eprintln!("\n{}", terminal_safe(&question.title));
                if let Some(detail) = &question.detail {
                    eprintln!("{}", terminal_safe(detail));
                }
                eprint!("Allow? [y/N] ");
                if io::stderr().flush().is_err() {
                    return Answer::Unavailable;
                }
                let mut answer = String::new();
                match io::stdin().read_line(&mut answer) {
                    Ok(0) | Err(_) => Answer::Unavailable,
                    Ok(_) => Answer::Chose {
                        value: answer.trim().to_string(),
                    },
                }
            },
        )
        .await?;
    println!();
    Ok(())
}

/// Prevent model and tool text from controlling the terminal.
fn terminal_safe(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_control() && ch != '\n' && ch != '\t' {
                '\u{fffd}'
            } else {
                ch
            }
        })
        .collect()
}
