//! `--worktree-task`: independent tasks side by side, each with an agent of its own in a git worktree.

use crate::agent_models::{self, SideModel};
use crate::args::Args;
use crate::bench_cli::resolve_output_options;
use crate::flags::ProviderArg;
use crate::interrupts::install_interrupts;
use crate::permissions::Allowed;
use crate::providers::{Connection, make_provider_with_settings};
use crate::run_settings::Folders;
use crate::spending;
use crate::terminal::terminal_safe;
use crate::{booth_git, needle, unused_models};
use anyhow::{Result, bail};
use recode_agent::Agent;
use recode_agent::budget::RunBudget;
use recode_agent::worktree::WorktreeResult;
use recode_core::config::{BoothNetwork, GateSettings, Settings};
use recode_core::{Answer, CancellationToken, Coded, Effort, Provider};
use recode_tools::{Booth, ExecutionOptions, folder_copies};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) async fn run(
    args: &Args,
    settings: &Settings,
    allowed: &Allowed,
    connection: &Connection,
    folders: &Folders,
) -> Result<()> {
    let perms = &allowed.modes;
    perms.require_choice_for("Worktree tasks")?;
    let tasks: Vec<recode_agent::worktree::WorktreeTask> = (1usize..)
        .zip(args.worktree_task.iter())
        .map(|(idx, prompt)| recode_agent::worktree::WorktreeTask {
            id: format!("task-{idx}"),
            prompt: prompt.clone(),
        })
        .collect();
    unused_models::tell(
        args,
        connection.pair.as_ref(),
        unused_models::Run::Worktrees,
    );
    let data = recode_core::paths::Dirs::from_env()?.data;
    let start = folder_copies::ready(&folders.cwd, Some(&data), Some(&folders.home));
    let start = start.map_err(|why| {
        let said = format!("nothing was started: {why}. Without `--worktree-task`, one agent works in the folder itself");
        anyhow::Error::new(why).context(said)
    })?;
    if let Some(note) = start.note {
        eprintln!("recode: {note}");
    }
    // Before there is a worktree: a model that cannot be used stops the run.
    let helper = agent_models::helper_model(args, settings, connection, &mut Vec::new())?;
    let interrupts = install_interrupts()?;
    let cancel = CancellationToken::new();
    interrupts.working(Some(cancel.clone()))?;
    let worker = Arc::new(Worker {
        helper,
        cancel: cancel.clone(),
        ..Worker::new(args, settings, allowed, connection, &folders.home)?
    });
    let budget = worker.budget.clone();

    let results = recode_agent::worktree::run_parallel_worktrees(
        &folders.cwd,
        tasks,
        recode_agent::worktree::WorktreeConfig {
            auto_merge: args.worktree_merge,
            cancel,
            folders: Some(recode_agent::worktree::Folders {
                data,
                home: Some(folders.home.clone()),
            }),
            ..recode_agent::worktree::WorktreeConfig::default()
        },
        move |path, task| {
            let worker = Arc::clone(&worker);
            async move { worker.run(&path, &task.prompt).await }
        },
    )
    .await;
    interrupts.working(None)?;
    if let Some(budget) = budget.filter(|_| spending::is_limited(args)) {
        spending::print_usage(&budget.usage()?);
    }
    let done = results
        .map_err(anyhow::Error::from)
        .and_then(|results| report(&results, args.worktree_merge));
    interrupts.outcome(done)
}

/// What the agent of every task is made from.
struct Worker {
    provider: ProviderArg,
    mock: Option<PathBuf>,
    model: String,
    home: PathBuf,
    settings: Settings,
    gate: GateSettings,
    booth: Booth,
    booth_hint: Option<String>,
    booth_writable: Vec<PathBuf>,
    network: BoothNetwork,
    launcher: Option<PathBuf>,
    /// Bytes kept from the start and the end of a command's output, and where the whole of it goes.
    output: (Option<usize>, Option<usize>, Option<PathBuf>),
    ultraspeed: bool,
    full_auto: bool,
    effort: Option<Effort>,
    compact_at: Option<u8>,
    fast_model: Option<String>,
    fast_provider: Option<ProviderArg>,
    /// The model for helpers, unless `fast_model` names it.
    helper: Option<SideModel>,
    needle: bool,
    max_requests: Option<u32>,
    budget: Option<Arc<RunBudget>>,
    /// Stops every task.
    cancel: CancellationToken,
}

impl Worker {
    fn new(
        args: &Args,
        settings: &Settings,
        allowed: &Allowed,
        connection: &Connection,
        home: &Path,
    ) -> Result<Self> {
        let perms = &allowed.modes;
        // One for all the tasks together, so no limit multiplies by their number.
        let budget = spending::budget(args, settings, false)?;
        Ok(Self {
            provider: connection.arg,
            mock: args.mock.clone(),
            model: connection.model.clone(),
            home: home.to_owned(),
            settings: settings.clone(),
            gate: args.blocks().add_to(&settings.gate, perms.gate),
            booth: perms.booth.into(),
            booth_hint: perms.booth_unavailable_hint(),
            booth_writable: allowed.booth_writable.clone(),
            network: perms.run_network,
            launcher: std::env::current_exe().ok(),
            output: resolve_output_options(&settings.tools, args.max_output_bytes),
            ultraspeed: args.ultraspeed,
            full_auto: args.full_auto,
            effort: args.effort,
            compact_at: args.compact_at,
            fast_model: args.fast_model.clone(),
            fast_provider: args.fast_provider,
            helper: None,
            needle: args.needle,
            max_requests: args.max_requests,
            budget,
            cancel: CancellationToken::new(),
        })
    }

    /// One task in its worktree at `path`. Returns the last text of its agent.
    async fn run(&self, path: &Path, prompt: &str) -> Result<String, String> {
        let wt_provider =
            make_provider_with_settings(self.provider, self.mock.as_deref(), &self.settings)
                .map_err(|e| e.to_string())?;
        let wt_main = Arc::clone(&wt_provider);
        let mut agent = Agent::new(wt_provider, self.model.clone(), path, &self.home)
            .map_err(|e| e.to_string())?;
        agent
            .set_gate_settings(self.gate.clone())
            .map_err(|e| e.to_string())?;
        agent.set_execution_options(self.execution(path));
        agent.set_concise_completion(self.full_auto);
        if self.ultraspeed {
            agent.set_ultraspeed(true);
        }
        agent.set_effort(self.effort);
        if let Some(pct) = self.compact_at {
            agent.set_bounce(recode_core::config::BounceSettings {
                enabled: true,
                threshold_percent: pct,
                mode: self.settings.bounce.mode,
            });
        }
        // Each task has a fast model of its own: a script is read by one of them.
        let fast = self.fast_model().map_err(|e| format!("{e:#}"))?;
        match fast.or_else(|| self.helper.clone()) {
            Some((provider, model)) => agent.set_delegate_backend(provider, model),
            None => self.set_needle(&mut agent, &wt_main),
        }
        agent.keep_settings(&self.settings);
        agent.raise_turn_request_limit(self.max_requests);
        if let Some(budget) = self.budget.clone() {
            agent.set_budget(budget);
        }
        let mut final_text = String::new();
        agent
            .turn_asking_with_cancel(
                prompt,
                |update| {
                    if let recode_agent::Update::Text(text) = update {
                        final_text.push_str(text);
                    }
                },
                false,
                |_| Answer::Unavailable,
                self.cancel.clone(),
            )
            .await
            .map_err(|e| format!("{e} ({})", e.code()))?;
        Ok(final_text)
    }

    fn execution(&self, path: &Path) -> ExecutionOptions {
        ExecutionOptions {
            booth: self.booth,
            launcher: self.launcher.clone(),
            network: self.network,
            writable_roots: self.booth_writable.clone(),
            fast_build_tools: self.ultraspeed,
            skip_shell_change_report: !self.settings.booth.report_shell_changes,
            booth_unavailable_hint: self.booth_hint.clone(),
            output_head_bytes: self.output.0,
            output_tail_bytes: self.output.1,
            overflow_log_dir: self.output.2.clone(),
            // The guard on git, and defaults for the rest: the agent sets what one
            // call needs, the unreadable paths among it (`hide_credentials`).
            ..booth_git::guarded(path, &self.settings)
        }
    }

    fn fast_model(&self) -> Result<Option<SideModel>> {
        agent_models::fast_model(
            self.fast_model.as_deref(),
            self.fast_provider,
            self.provider,
            self.mock.as_deref(),
            &self.settings,
        )
    }

    fn set_needle(&self, agent: &mut Agent, wt_main: &Arc<dyn Provider>) {
        let session = self.provider.choice();
        let is_mock = self.mock.is_some();
        let notice = needle::give_needle(
            agent,
            &self.settings,
            self.needle,
            session,
            wt_main,
            |choice| {
                if is_mock {
                    return Ok(Arc::clone(wt_main));
                }
                make_provider_with_settings(ProviderArg::from(choice), None, &self.settings)
            },
        );
        if let Some(notice) = notice {
            eprintln!("{notice}");
        }
    }
}

/// Said of a task that did not end well and had changed files, which are on its branch.
fn kept_on(branch: &str) -> String {
    format!(
        "What it had changed is on the branch `{branch}`. What its commands did outside the worktree stays done."
    )
}

fn report(results: &[WorktreeResult], merge: bool) -> Result<()> {
    let mut had_problem = false;
    for res in results {
        println!("=== Worktree {} ({}) ===", res.id, res.branch);
        if !res.changed_files.is_empty() {
            println!("Changed files: {}", res.changed_files.join(", "));
        }
        if merge {
            println!("Merged: {}", res.merged);
        }
        if let Some(conflict) = &res.conflict_details {
            had_problem = true;
            println!(
                "Merge conflict (aborted cleanly): {}",
                terminal_safe(conflict)
            );
        }
        if let Some(err) = &res.error {
            had_problem = true;
            println!("Error: {}", terminal_safe(err));
            if res.on_branch && !res.changed_files.is_empty() {
                println!("{}", kept_on(&res.branch));
            }
        }
        if !res.final_text.trim().is_empty() {
            println!("{}", terminal_safe(&res.final_text));
        }
    }
    if had_problem {
        bail!("one or more worktree tasks failed or conflicted on merge");
    }
    Ok(())
}
