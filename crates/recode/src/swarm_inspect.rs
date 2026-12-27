//! `--swarm-inspect`: what the journals of a swarm's workspace say, and the changes kept there.

use crate::args::Args;
use crate::terminal::{json_terminal_safe, terminal_safe, terminal_safe_field};
use anyhow::Result;
use recode_agent::swarm;
use recode_agent::swarm::handoff::ApplyStatus;
use recode_agent::swarm::progress::Summary;
use std::path::Path;

pub(crate) fn run(args: &Args, workspace: &Path) -> Result<()> {
    let summary = swarm::progress::inspect(workspace)?;
    if args.swarm_inspect_json {
        return print_json(workspace, &summary);
    }
    print_journal(workspace, &summary);
    match swarm::handoff::inspect(workspace)? {
        Some(state) => print_application(state),
        None => println!("No application attempt is recorded."),
    }
    print_kept_changes(workspace);
    Ok(())
}

fn print_json(workspace: &Path, summary: &Summary) -> Result<()> {
    let stored = if summary.complete && !summary.incomplete_tail && summary.active.is_none() {
        match swarm::progress::read_summary(workspace) {
            Ok(Some(run)) => serde_json::json!({"status":"available", "data":run}),
            Ok(None) => serde_json::json!({"status":"missing", "data":null}),
            Err(_) => serde_json::json!({"status":"invalid", "data":null}),
        }
    } else {
        serde_json::json!({"status":"withheld", "data":null})
    };
    let application = swarm::handoff::inspect(workspace)?;
    let preview = match swarm::progress::preview(workspace) {
        Ok(preview) => serde_json::json!({"status":"available", "paths":preview.paths,
            "diff":preview.diff, "truncated":preview.truncated}),
        Err(_) => serde_json::json!({"status":"unavailable", "paths":null,
            "diff":null, "truncated":null}),
    };
    let inspection = serde_json::json!({
        "format":"recode-swarm-inspection@v1",
        "journal":{"records":summary.records, "active":summary.active,
            "complete":summary.complete, "incomplete_tail":summary.incomplete_tail},
        "summary":stored, "application":application, "preview":preview,
        "authenticated":false
    });
    println!(
        "{}",
        json_terminal_safe(&serde_json::to_string_pretty(&inspection)?)
    );
    Ok(())
}

fn print_journal(workspace: &Path, summary: &Summary) {
    let journal_path = workspace.join("progress.jsonl");
    let journal_text = journal_path.to_string_lossy();
    let displayed_journal = terminal_safe_field(&journal_text);
    println!("Phase journal: {displayed_journal}");
    if displayed_journal != journal_text {
        println!("Journal path altered for safe display; use the original workspace path.");
    }
    for record in &summary.records {
        println!("{:?}: {:?}", record.phase, record.status);
    }
    if summary.complete && !summary.incomplete_tail {
        print_finished_run(workspace);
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
}

fn print_finished_run(workspace: &Path) {
    println!(
        "The coordinator finished. A completed run may still contain a failed check; inspect the full report."
    );
    match swarm::progress::read_summary(workspace) {
        Ok(Some(run)) => {
            println!(
                "Stored role counts (local metadata; one tool error can cover a worker batch):"
            );
            print_inspected_role("Investigator", &run.investigator);
            print_inspected_role("Test scout", &run.test_scout);
            print_inspected_role("Builder", &run.builder);
            if let Some(first) = &run.first_review {
                print_inspected_role("First review", first);
            }
            print_inspected_role("Reviewer", &run.reviewer);
            let status = match &run.check {
                None => "not requested",
                Some(check) if check.stale => "stale; the current proposal needs another check",
                Some(check) if !check.completed => "no definite exit was observed",
                Some(check) if check.is_error => "reported failure",
                Some(_) => "reported success",
            };
            println!("Latest check: {status}.");
        }
        Ok(None) => println!("No role-count summary is available for this workspace."),
        Err(_) => {
            println!("The role-count summary is unreadable; those counts are unknown.")
        }
    }
}

fn print_application(state: ApplyStatus) {
    let target = state.project.as_deref().unwrap_or("unknown");
    let displayed_target = terminal_safe_field(target);
    println!("Application target: {}", displayed_target);
    if displayed_target != target {
        println!(
            "Application target altered for safe display; use JSON inspection for the recorded path."
        );
    }
    println!(
        "Application plan: {}",
        state.plan_id.as_deref().unwrap_or("unknown")
    );
    let applied = state.applied.join(", ");
    let displayed_applied = terminal_safe_field(&applied);
    println!(
        "Recorded completed files: {}",
        if applied.is_empty() {
            "none"
        } else {
            &displayed_applied
        }
    );
    if displayed_applied != applied {
        println!("File paths altered for safe display; use JSON inspection for exact names.");
    }
    if let Some(path) = state.active {
        let displayed_path = terminal_safe_field(&path);
        println!(
            "The outcome for {} is unknown; inspect that file before doing anything else.",
            displayed_path
        );
        if displayed_path != path {
            println!("File path altered for safe display; use JSON inspection for the exact name.");
        }
    }
    if state.complete && !state.incomplete_tail {
        println!("The application journal records completion.");
    } else {
        println!("The application was interrupted or incomplete; no changes were replayed.");
    }
}

fn print_kept_changes(workspace: &Path) {
    match swarm::progress::preview(workspace) {
        Ok(preview) => {
            println!(
                "Current retained changes (copies may still be changing; this is not a checkpoint):"
            );
            let paths = preview.paths.join(", ");
            let displayed_paths = terminal_safe_field(&paths);
            println!(
                "Changed files: {}",
                if paths.is_empty() {
                    "none"
                } else {
                    &displayed_paths
                }
            );
            if displayed_paths != paths {
                println!(
                    "File paths altered for safe display; use JSON inspection for exact names."
                );
            }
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
}

fn print_inspected_role(name: &str, role: &swarm::progress::RoleSummary) {
    println!(
        "{name}: {} tool error(s); {} worker status(es) observed; {} omitted from the live report.",
        role.tool_errors, role.worker_statuses_observed, role.worker_statuses_omitted
    );
}
