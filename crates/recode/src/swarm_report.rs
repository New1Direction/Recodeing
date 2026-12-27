//! What `--swarm` prints when the team is done.

use crate::terminal::{terminal_safe, terminal_safe_field};
use recode_agent::swarm::{self, RepairReport, SwarmReport};

pub(crate) fn print(report: &SwarmReport) {
    print_places(report);
    print_builders(report);
    if let Some(repair) = &report.repair {
        print_repair(repair);
    }
    println!(
        "\nReviewer ({} tool errors):\n{}",
        report.reviewer.tool_errors,
        terminal_safe(&report.reviewer.text)
    );
    print_role_worker_status("reviewer", &report.reviewer);
    print_check(report);
    println!("Proposed changes remain in the separate copy.");
    if !report.diff.is_empty() {
        println!("\nProposed diff:\n{}", terminal_safe(&report.diff));
    }
    if report.diff_truncated {
        println!("[diff truncated; inspect the workspace for all changes]");
    }
}

fn print_places(report: &SwarmReport) {
    println!(
        "Workspace: {}",
        terminal_safe_field(&report.workspace.to_string_lossy())
    );
    println!(
        "Phase journal: {}",
        terminal_safe_field(&report.progress_file.to_string_lossy())
    );
    println!(
        "Proposed project: {}",
        terminal_safe_field(&report.workspace.join("work").to_string_lossy())
    );
    if let Some(path) = &report.diff_file {
        println!(
            "Diff report: {}",
            terminal_safe_field(&path.to_string_lossy())
        );
    }
    let changed = report.changed_paths.join(", ");
    let displayed_changed = terminal_safe_field(&changed);
    println!(
        "Changed files: {}",
        if changed.is_empty() {
            "none"
        } else {
            &displayed_changed
        }
    );
    if displayed_changed != changed {
        println!("File paths altered for safe display; use JSON inspection for exact names.");
    }
}

fn print_builders(report: &SwarmReport) {
    println!(
        "\nInvestigator ({} tool errors):\n{}",
        report.investigator.tool_errors,
        terminal_safe(&report.investigator.text)
    );
    print_role_worker_status("investigator", &report.investigator);
    println!(
        "\nTest scout ({} tool errors):\n{}",
        report.test_scout.tool_errors,
        terminal_safe(&report.test_scout.text)
    );
    print_role_worker_status("test scout", &report.test_scout);
    println!(
        "\nBuilder ({} tool errors):\n{}",
        report.builder.tool_errors,
        terminal_safe(&report.builder.text)
    );
    print_role_worker_status("builder", &report.builder);
}

fn print_repair(repair: &RepairReport) {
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
    print_role_worker_status("first review", &repair.first_review);
    let repaired = repair.changed_paths.join(", ");
    let displayed_repaired = terminal_safe_field(&repaired);
    println!(
        "\nChanges after that review: {}",
        if repaired.is_empty() {
            "none"
        } else {
            &displayed_repaired
        }
    );
    if displayed_repaired != repaired {
        println!("File paths altered for safe display; use JSON inspection for exact names.");
    }
    if let Some(path) = &repair.incremental_diff_file {
        println!(
            "Diff since first review: {}",
            terminal_safe_field(&path.to_string_lossy())
        );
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

fn print_check(report: &SwarmReport) {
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
}

fn print_role_worker_status(role: &str, report: &swarm::RoleReport) {
    if report.worker_statuses.is_empty() && report.worker_statuses_omitted == 0 {
        return;
    }
    println!("\nLocal worker calls ({role}):");
    for status in &report.worker_statuses {
        println!("  {}", terminal_safe(status));
    }
    if report.worker_statuses_omitted > 0 {
        println!(
            "  [{} additional statuses omitted]",
            report.worker_statuses_omitted
        );
    }
}
