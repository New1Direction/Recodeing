//! `--eval`: one agent against the swarm on three local fixtures.

use crate::args::Args;
use crate::optional;
use crate::providers::Connection;
use crate::spending::total_cost;
use crate::terminal::terminal_safe;
use crate::unused_models;
use anyhow::{Result, bail};
use recode_agent::budget::RunUsage;
use recode_agent::eval::{self, EvalOptions, EvalOutcome, EvalReport};
use recode_core::config::Settings;

pub(crate) async fn run(args: &Args, settings: &Settings, connection: Connection) -> Result<()> {
    unused_models::tell(
        args,
        connection.pair.as_ref(),
        unused_models::Run::Evaluation,
    );
    let attempts = args.eval_attempts.unwrap_or(1);
    let max_requests = args.max_requests.unwrap_or(3 * 2 * attempts * 12);
    let code_vm = optional::test_room(args.eval_vm.as_deref())?;
    let cost_note = match settings.limits.max_cost_micro_usd {
        Some(limit) => format!("each run stops at a spend of {limit} micro-dollars"),
        None => "cost is not capped".into(),
    };
    eprintln!(
        "[evaluation: 3 fixtures, 2 arms, {attempts} attempt(s) each; at most {max_requests} model requests; {cost_note}]"
    );
    let report = eval::run(
        connection.provider,
        EvalOptions {
            model: connection.model,
            attempts,
            max_requests,
            output_per_request: args.output_per_request.unwrap_or(8192),
            max_requested_output: args.max_requested_output,
            project_suite: args.eval_project,
            code_vm: code_vm.clone(),
            spend_limit: settings.limits.max_cost_micro_usd,
        },
        |case, arm, attempt| {
            eprintln!("[evaluation: {case}, {arm}, attempt {attempt}]");
        },
    )
    .await?;
    if args.eval_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_attempts(&report);
        for arm in ["single", "swarm"] {
            print_arm(&report, arm);
        }
        print_comparison(&report, code_vm.is_some(), args.eval_project);
    }
    if report
        .attempts
        .iter()
        .any(|attempt| attempt.outcome == EvalOutcome::Errored)
    {
        bail!("one or more evaluation attempts could not be scored; see the report");
    }
    Ok(())
}

fn print_attempts(report: &EvalReport) {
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
}

fn print_arm(report: &EvalReport, arm: &str) {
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
    let cost = total_cost(arm_results.iter().map(|r| r.cost_micro_usd));
    println!(
        "{arm}: {passed} passed, {failed} failed, {errored} errored; reported fresh input {}, cache read {}, cache write {}, output {}; cost {cost}",
        total(|u| u.input_tokens),
        total(|u| u.cache_read_tokens),
        total(|u| u.cache_write_tokens),
        total(|u| u.output_tokens)
    );
}

fn print_comparison(report: &EvalReport, compiled: bool, project_suite: bool) {
    let pairs = report.paired_summary();
    println!(
        "Paired results: {} both passed, {} single only, {} swarm only, {} neither passed, {} unscored",
        pairs.both_passed,
        pairs.single_only,
        pairs.swarm_only,
        pairs.neither_passed,
        pairs.unscored
    );
    if report.provider == "mock" {
        println!("Scripted mock responses exercise plumbing; they do not measure model quality.");
    }
    let what = if compiled {
        "These are three small C exercises compiled and tested in a disposable VM; they do not prove the absence of undefined behavior or measure general coding ability."
    } else if project_suite {
        "These are three small multi-file fixtures checked as text and JSON; they are not a general coding benchmark."
    } else {
        "These are small file-editing fixtures; the C file is checked as text, not compiled."
    };
    let cost = total_cost(report.attempts.iter().map(|a| a.cost_micro_usd));
    println!("{what} Cost: {cost}.");
}
