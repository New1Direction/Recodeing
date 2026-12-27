//! `--swarm-plan` and `--swarm-apply`: the plan that brings a finished swarm's work to the project,
//! shown for review, and applied when its ID is given back.

use crate::args::Args;
use crate::terminal::{
    json_terminal_safe, shell_command_path_is_displayable, shell_quote, terminal_safe,
};
use anyhow::{Context, Result, bail};
use recode_agent::swarm;
use recode_agent::swarm::handoff::{ContextReport, Plan};
use recode_core::paths::Dirs;
use std::path::{Path, PathBuf};

pub(crate) fn run(args: &Args, workspace: &Path) -> Result<()> {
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
    match &args.swarm_plan_id {
        Some(id) => apply(args, plan, id, workspace, &home, dirs.as_ref()),
        None => show(args, &plan, &home, dirs.as_ref()),
    }
}

fn apply(
    args: &Args,
    plan: Plan,
    id: &str,
    workspace: &Path,
    home: &Path,
    dirs: Option<&Dirs>,
) -> Result<()> {
    let count = swarm::handoff::apply_with_requirements(
        plan,
        id,
        home,
        dirs,
        swarm::handoff::ApplyRequirements {
            check_match: args.swarm_require_check_match,
            context_match: args.swarm_require_context_match,
        },
    )?;
    println!(
        "Applied {count} file(s). Application journal: {}",
        terminal_safe(&workspace.join("apply.jsonl").to_string_lossy())
    );
    println!("Review and test the resulting project.");
    Ok(())
}

fn show(args: &Args, plan: &Plan, home: &Path, dirs: Option<&Dirs>) -> Result<()> {
    let context = if args.swarm_compare_context {
        Some(swarm::handoff::compare_copied_context(plan, home, dirs)?)
    } else {
        None
    };
    if args.swarm_context_json {
        let report = context
            .as_ref()
            .context("context comparison is unavailable")?;
        let json = serde_json::to_string_pretty(report)?;
        println!("{}", json_terminal_safe(&json));
        return Ok(());
    }
    if args.swarm_plan_json {
        let json = serde_json::to_string_pretty(&plan.handoff())?;
        println!("{}", json_terminal_safe(&json));
        return Ok(());
    }
    println!(
        "Project: {}",
        terminal_safe(&plan.project().to_string_lossy())
    );
    println!(
        "Workspace: {}",
        terminal_safe(&plan.workspace().to_string_lossy())
    );
    print_check(plan);
    if let Some(context) = &context {
        print_context(context);
    }
    print_changes(plan);
    println!("Plan ID: {}", plan.id());
    if !plan.changes().is_empty() {
        print_how_to_apply(plan, context.is_some());
        println!("Stop concurrent project writers first. Multi-file application is not atomic.");
    }
    Ok(())
}

fn print_check(plan: &Plan) {
    match plan.check() {
        swarm::handoff::CheckState::Passed => match plan.check_matches_current_proposal() {
            Some(true) => println!(
                "The retained work and this plan's changed-file contents and modes match the host-check input. This does not prove test coverage or authenticate the record."
            ),
            Some(false) => println!(
                "The retained work or this plan's changed-file contents or modes differ from the host-check input. The earlier check does not establish results for this plan."
            ),
            None => println!(
                "The last requested check passed earlier in a separate copy; whether its input matches the work and this plan is unknown."
            ),
        },
        swarm::handoff::CheckState::NotRequested => {
            println!("No check was requested; the proposal has not been tested by the swarm.")
        }
    }
}

fn print_context(context: &ContextReport<'_>) {
    let status = match context.status {
        swarm::handoff::ContextStatus::Identical => "identical",
        swarm::handoff::ContextStatus::Different => "different",
        swarm::handoff::ContextStatus::Unknown => "unknown",
        swarm::handoff::ContextStatus::NoFiles => "no copied unchanged files",
    };
    println!(
        "Copied unchanged context: {status} ({} identical, {} different, {} unknown, {} unexamined).",
        context.identical, context.different, context.unknown, context.unexamined
    );
    if context.unbound_files > 0 {
        println!(
            "{} copied files have no verified baseline fingerprint.",
            context.unbound_files
        );
    }
    if let Some(reason) = &context.stopped_at {
        let reason = match reason {
            swarm::handoff::ContextStop::FileLimit => "file limit",
            swarm::handoff::ContextStop::ByteLimit => "byte limit",
            swarm::handoff::ContextStop::TimeLimit => "time limit",
        };
        println!("Context comparison stopped at the {reason}.");
    }
    println!(
        "This compares copied unchanged files only; omitted files and the test environment are not covered. The report is unauthenticated."
    );
}

fn print_changes(plan: &Plan) {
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
            println!("[control characters replaced; inspect the retained files before applying]");
        }
    }
    if plan.diff_truncated() {
        println!("[diff truncated; inspect the retained files before applying]");
    }
}

fn print_how_to_apply(plan: &Plan, require_context: bool) {
    let executable = std::env::current_exe()
        .ok()
        .and_then(|path| path.to_str().map(str::to_owned));
    let workspace = plan.workspace().to_str();
    let require_check = plan.check() == swarm::handoff::CheckState::Passed;
    if let (Some(executable), Some(workspace)) = (executable, workspace)
        && shell_command_path_is_displayable(&executable)
        && shell_command_path_is_displayable(workspace)
    {
        println!(
            "After reviewing, from this project run: {} --swarm-apply {} --swarm-plan-id {}{}{}",
            shell_quote(&executable),
            shell_quote(workspace),
            plan.id(),
            if require_check {
                " --swarm-require-check-match"
            } else {
                ""
            },
            if require_context {
                " --swarm-require-context-match"
            } else {
                ""
            }
        );
        match (require_check, require_context) {
            (true, true) => println!(
                "This command requires matching check evidence and copied context; both are rechecked before writing."
            ),
            (true, false) => println!(
                "This command requires matching check evidence, rechecked before writing. Use --swarm-compare-context when planning to review copied context."
            ),
            (false, true) => println!(
                "This command requires matching copied context, rechecked before writing. No check was requested."
            ),
            (false, false) => println!(
                "This command does not require matching check or copied context. Review the limits before applying."
            ),
        }
    } else {
        println!(
            "Cannot safely display an apply command because a path is unavailable or contains display-control characters. Use the exact executable and workspace paths with --swarm-apply; the workspace path is available in --swarm-plan-json."
        );
    }
}
