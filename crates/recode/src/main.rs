//! The first, deliberately small `recode` command.

use anyhow::Result;
use clap::Parser;
use std::ffi::OsStr;

mod access;
mod agent_models;
mod agent_setup;
mod args;
use args::Args;
mod bench_cli;
mod booth_git;
mod ci_cli;
mod commands;
use commands::Command;
mod compact_batch;
mod compact_draft;
mod compact_page;
mod compaction;
mod config_sync;
mod context_take;
mod conversation;
mod doctor;
mod eval_cli;
mod evaluation;
mod fixtures_cli;
mod flags;
mod folder_network;
use flags::{BoothArg, BoothNetworkArg, GateArg, ProviderArg, provider_arg_name};
mod github_cli;
mod helper_print;
mod hidden_input;
mod imorb;
mod install_info;
mod interrupts;
use interrupts::InterruptState;
mod line;
mod live_input;
mod mcp;
mod mcp_serve;
mod mcp_start;
mod model_list;
mod model_switch;
mod monitor;
mod needle;
mod on_refusal;
mod one_shot;
mod optional;
use optional::{acp, cloud, dashboard, dashboard_start};
mod pair;
mod providers;
use providers::{
    ModelChoice, make_provider, make_provider_with_settings, resolve_credential, resolve_model,
};
mod patch_review;
mod permissions;
use permissions::Allowed;
mod plain_chat;
mod plugin_cli;
mod press;
mod project_files;
mod prompt_context;
mod prompt_input;
mod proof_cli;
mod questions;
mod riff_cli;
mod run_settings;
use run_settings::{Folders, RunSettings, apply_project_settings};
mod settings_notices;
mod setup_cli;
use setup_cli::run_setup;
mod setup_report;
mod sign_in;
mod skill_inventory;
mod skill_review;
mod spend;
mod spending;
mod swarm_cli;
mod swarm_inspect;
mod swarm_plan;
mod swarm_report;
mod take_list;
mod takes_cli;
use takes_cli::require_saved_database;
mod team_cli;
mod terminal;
use terminal::{
    json_terminal_safe, shell_command_path_is_displayable, shell_quote, terminal_safe,
    terminal_safe_field,
};
mod tui_start;
mod turn_print;
mod undo_cli;
mod unused_models;
mod update_check;
mod worktree_tasks;
mod worktrees;

fn main() -> Result<()> {
    let argv: Vec<_> = std::env::args_os().collect();
    if argv.get(1).is_some_and(|arg| arg == OsStr::new("__jail")) {
        let code = recode_ffi::jail_main(&argv).unwrap_or(126);
        std::process::exit(code);
    }
    // Before the worker threads start: `--version`, `--help` and a wrong flag end here.
    let args = Args::parse();
    let ran = tokio::runtime::Runtime::new()?.block_on(async {
        let ran = run_cli(args).await;
        // A hook that was cut off is asked to end, and one that does not listen would go on without `recode`.
        recode_gate::programs::stop_all().await;
        ran
    });
    ran.inspect_err(optional::exit_if_not_built)
        .inspect_err(interrupts::exit_if_ended)
        .map_err(|error| anyhow::anyhow!("{}", terminal_safe_field(&format!("{error:#}"))))
}

async fn run_command(command: Command) -> Result<()> {
    match command {
        Command::Access { what, switch } => access::command(what, switch),
        Command::Capabilities => line::print_capabilities(),
        cmd @ (Command::Dashboard { .. } | Command::Desktop { .. }) => {
            dashboard_start::run(cmd).await
        }
        Command::Compact { action } => compaction::run(action).await,
        Command::Evaluate { action } => evaluation::run(action),
        Command::Mcp { action } => mcp::run(action).await,
        Command::Patch { action } => patch_review::run(action),
        Command::Plugin { action } => plugin_cli::run(action),
        Command::Press { action } => press::run(action).await,
        Command::Skills { action } => skill_review::run(action).await,
        Command::Setup { check, auto } => run_setup(check, auto).await,
        Command::Update {
            version,
            check,
            dismiss,
        } => update_check::run_update(version, check, dismiss),
        Command::Imorb { action } => imorb::run(action),
        Command::Cloud(cloud_args) => cloud::run(cloud_args).await,
        Command::Top(a) => monitor::run_top(a.project, a.interval_ms, a.once),
        Command::Status(a) => monitor::run_status(a.project, a.bar, a.json),
        Command::Worktrees { action } => worktrees::run(action),
        Command::Config { action } => config_sync::run(action),
        Command::Team(a) => team_cli::run(a),
        Command::Github(a) => github_cli::run(a),
        Command::Ci(a) => ci_cli::run(a).await,
        Command::Proof(a) => proof_cli::run(a),
        Command::Bench(a) => bench_cli::run(a).await,
        Command::Riffs(a) => riff_cli::run(a),
        Command::Acp(acp_args) => acp::run(acp_args).await,
        Command::Undo(a) => undo_cli::undo(&a),
        Command::Redo(a) => undo_cli::redo(&a),
    }
}

/// Does what a flag asks that needs neither a model nor the settings. `None` when there is no such flag.
async fn run_offline(args: &Args) -> Option<Result<()>> {
    if args.fixture_list
        || args.fixture_dir.is_some()
        || args.fixture_create.is_some()
        || args.fixture_grade.is_some()
    {
        return Some(fixtures_cli::run(args));
    }
    if let Some(path) = &args.worker_batch {
        return Some(swarm_cli::run_worker_batch(args, path).await);
    }
    if let Some(take_id) = &args.rename_take {
        return Some(takes_cli::rename(args, take_id).await);
    }
    if let Some(query) = &args.search_takes {
        return Some(takes_cli::search(query).await);
    }
    if args.list_takes {
        return Some(takes_cli::list().await);
    }
    if let Some(take_id) = &args.export_take {
        return Some(takes_cli::export(take_id).await);
    }
    if args.doctor {
        return Some(doctor::run(args));
    }
    if let Some(workspace) = &args.swarm_inspect {
        return Some(swarm_inspect::run(args, workspace));
    }
    if let Some(workspace) = args.swarm_plan.as_ref().or(args.swarm_apply.as_ref()) {
        return Some(swarm_plan::run(args, workspace));
    }
    None
}

async fn run_cli(mut args: Args) -> Result<()> {
    args.settle()?;
    optional::check_flags(&args)?;
    let input = prompt_input::read(&mut args).await?;
    if let Some(command) = args.command.take() {
        return run_command(command).await;
    }
    if let Some(done) = run_offline(&args).await {
        return done;
    }
    let folders = Folders::here()?;
    mcp_start::check_trust(&args, &folders.cwd)?;
    let run_settings = RunSettings::load(&folders.cwd, &args.spend)?;
    let settings = &run_settings.settings;
    let (perms, mcp_notice) = permissions::for_run(&args, &run_settings)?;
    let settings_read = (run_settings.loaded.as_ref(), settings);
    let folder_network =
        folder_network::FolderNetwork::of_run(&perms, !args.no_save, settings_read, &folders.cwd);
    let choice = ModelChoice::of_run(&args, &folders.cwd).await?;
    let provider = make_provider_with_settings(choice.provider, args.mock.as_deref(), settings)?;
    let booth_writable = perms.booth_writable(&settings.booth, &folders.home)?;
    let connection = choice.connected(provider, args.mock.is_some())?;
    let allowed = Allowed {
        modes: perms.with_folder(&folder_network.rule),
        booth_writable,
        mcp_notice,
        folder_network,
    };
    if args.eval {
        return eval_cli::run(&args, settings, connection).await;
    }
    let context = prompt_context::load(&args, &folders.cwd).await?;
    if args.swarm {
        return swarm_cli::run(
            &args,
            settings,
            &allowed.modes,
            connection,
            folders,
            context,
        )
        .await;
    }
    if !args.worktree_task.is_empty() {
        return worktree_tasks::run(&args, settings, &allowed, &connection, &folders).await;
    }
    conversation::run(
        args,
        input,
        run_settings,
        allowed,
        connection,
        folders,
        context,
    )
    .await
}

#[cfg(test)]
#[path = "main_choice_tests.rs"]
mod choice_tests;
