//! `--swarm`: a bounded local team on a copy of the project. Also `--worker-batch`, a batch of reads by
//! local snapshot workers.

use crate::args::Args;
use crate::flags::GateArg;
use crate::interrupts::install_interrupts;
use crate::optional;
use crate::permissions::{self, Permissions};
use crate::prompt_context::{PromptContext, add_context};
use crate::providers::Connection;
use crate::run_settings::Folders;
use crate::spending::{cost_reservation, print_usage};
use crate::swarm_report;
use crate::terminal::{terminal_safe, terminal_safe_field};
use crate::unused_models;
use anyhow::{Context, Result, bail};
use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::swarm::{self, SwarmCheck, SwarmOptions, SwarmProviders, SwarmUpdate};
use recode_core::CancellationToken;
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_store::Store;
use recode_tools::TestRoom;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) async fn run_worker_batch(args: &Args, path: &Path) -> Result<()> {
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
    Ok(())
}

pub(crate) async fn run(
    args: &Args,
    settings: &Settings,
    perms: &Permissions,
    connection: Connection,
    folders: Folders,
    context: Option<PromptContext>,
) -> Result<()> {
    let task = task(args, perms, context)?;
    unused_models::tell(args, connection.pair.as_ref(), unused_models::Run::Swarm);
    let needs = Needs::gather(args, settings, perms, &folders.home).await?;
    let interrupts = install_interrupts()?;
    let cancel = CancellationToken::new();
    let budget = needs.budget.clone();
    interrupts.working(Some(cancel.clone()))?;
    let options = needs.options(args, settings, perms, connection.model, folders, &cancel)?;
    let report = swarm::run(
        options,
        SwarmProviders::single(connection.provider),
        &task,
        print_update,
    )
    .await;
    interrupts.working(None)?;
    interrupts.outcome(report_on(report, &budget, &cancel))
}

fn report_on(
    report: Result<swarm::SwarmReport, swarm::SwarmError>,
    budget: &RunBudget,
    cancel: &CancellationToken,
) -> Result<()> {
    print_usage(&budget.usage()?);
    let report = report?;
    if cancel.is_cancelled() {
        eprintln!(
            "[the interrupt arrived as the swarm finished; inspect the report and workspace]"
        );
    }
    swarm_report::print(&report);
    let check_failed = report
        .check
        .as_ref()
        .is_some_and(|check| check.is_error || check.stale);
    if check_failed {
        bail!(
            "the requested check failed, could not run, or no longer covers the proposed files; see the report"
        );
    }
    Ok(())
}

/// The prompt with its context, refused when it is too long for a swarm.
fn task(args: &Args, perms: &Permissions, context: Option<PromptContext>) -> Result<String> {
    let Some(prompt) = args.prompt.as_deref() else {
        bail!("--swarm requires a one-shot prompt with -x");
    };
    perms.require_choice_for("A swarm run")?;
    let prompt = add_context(prompt, context)?;
    if (args.context_file.is_some() || args.context_take.is_some())
        && recode_tape::redact::redact_string(&prompt).0.len() > swarm::MAX_TASK_BYTES
    {
        bail!("the swarm task, including the encoded context and prompt, exceeds 16 KiB");
    }
    Ok(prompt)
}

/// What a swarm needs besides the model and the project.
struct Needs {
    store: Option<Arc<Store>>,
    dirs: Option<Dirs>,
    workspace_parent: PathBuf,
    budget: Arc<RunBudget>,
    vm: Option<Arc<dyn TestRoom>>,
}

impl Needs {
    async fn gather(
        args: &Args,
        settings: &Settings,
        perms: &Permissions,
        home: &Path,
    ) -> Result<Self> {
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
        if matches!(perms.gate, GateArg::Ask) {
            eprintln!("[one-shot ask mode cannot approve edits; builder writes will be refused]");
        }
        eprintln!(
            "[swarm uses file tools only; --booth applies to shell commands and no shell is available to these roles]"
        );
        let workspace_parent = args.swarm_dir.clone().unwrap_or_else(|| {
            if args.swarm_check.is_some() {
                home.to_owned()
            } else {
                std::env::temp_dir()
            }
        });
        let budget = Arc::new(
            RunBudget::with_cost_reservation(
                RunLimits {
                    max_requests: args.max_requests.unwrap_or(32),
                    output_per_request: args.output_per_request.unwrap_or(8192),
                    max_requested_output: args.max_requested_output,
                },
                cost_reservation(args),
            )?
            .with_spend_limit(settings.limits.max_cost_micro_usd)?,
        );
        let vm = optional::test_room(args.swarm_vm.as_deref())?;
        Ok(Self {
            store,
            dirs,
            workspace_parent,
            budget,
            vm,
        })
    }

    fn options(
        self,
        args: &Args,
        settings: &Settings,
        perms: &Permissions,
        model: String,
        folders: Folders,
        cancel: &CancellationToken,
    ) -> Result<SwarmOptions> {
        Ok(SwarmOptions {
            project: folders.cwd,
            home: folders.home,
            workspace_parent: self.workspace_parent,
            model,
            gate_mode: permissions::mode_of(perms.gate),
            tools: settings.tools.clone(),
            store: self.store,
            is_recording: settings.debugger.record,
            dirs: self.dirs,
            check: match args.swarm_check.clone() {
                Some(command) => Some(SwarmCheck {
                    command,
                    launcher: Some(std::env::current_exe()?),
                    timeout_ms: args.swarm_check_timeout_ms.unwrap_or(120_000),
                    vm: self.vm,
                }),
                None => None,
            },
            budget: Some(self.budget),
            review_repair: args.swarm_review_repair,
            local_workers: args.local_workers,
            cancel: Some(cancel.clone()),
        })
    }
}

fn print_update(event: SwarmUpdate<'_>) {
    match event {
        SwarmUpdate::Phase(text) => eprintln!("[{text}]"),
        SwarmUpdate::Workspace { path, stats } => {
            let raw = path.to_string_lossy();
            let displayed = terminal_safe_field(&raw);
            eprintln!(
                "[private workspace: {} | copied: {}, excluded entries: {}, protected or credential-like: {}, unsupported: {}, depth limited: {}]",
                displayed,
                stats.copied,
                stats.excluded_entries,
                stats.protected_or_secret,
                stats.unsupported,
                stats.depth_limited
            );
            if displayed != raw {
                eprintln!(
                    "[workspace path altered for safe display; inspect its parent for the exact name]"
                );
            }
        }
        SwarmUpdate::Take { role, id } => eprintln!("[saved {role} conversation: {id}]"),
        SwarmUpdate::Warning(text) => eprintln!("[warning: {}]", terminal_safe(text)),
    }
}
