//! Making the agent of a conversation what the flags and the settings ask for: what it shows, how it
//! compacts, its skills and helpers, and what confines it.

use crate::args::Args;
use crate::bench_cli::resolve_output_options;
use crate::flags::{BoothArg, CompactModeArg};
use crate::permissions::{self, Allowed};
use crate::run_settings::RunSettings;
use crate::{booth_git, riff_cli, skill_inventory};
use anyhow::{Context, Result};
use recode_agent::Agent;
use recode_core::ServerTool;
use recode_core::config::{GateSettings, Settings, WebSearchBackend};
use recode_core::paths::Dirs;
use recode_tools::ExecutionOptions;
use std::path::Path;

/// Whether thinking is shown outside the full-screen terminal: only when a flag or a settings file says so.
pub(crate) fn shows_thinking(args: &Args, run_settings: &RunSettings) -> bool {
    args.thinking
        || run_settings.applied.as_ref().is_some_and(|applied| {
            applied.is_set(&["ui", "show_thinking"]) && applied.settings.ui.show_thinking
        })
}

pub(crate) fn set_output(agent: &mut Agent, args: &Args, run_settings: &RunSettings) {
    agent.set_show_thinking(shows_thinking(args, run_settings));
    agent.set_stream_deltas(args.partial_messages || !args.stream_json);
    agent.set_redact_prose(args.partial_messages || !args.stream_json || args.live_input);
}

/// Also gives the agent its settings, which come after the first word on compaction and before the flags.
pub(crate) fn set_compaction(agent: &mut Agent, args: &Args, run_settings: &RunSettings) {
    let settings = &run_settings.settings;
    let bounce_explicit = run_settings.loaded.as_ref().is_some_and(|loaded| {
        loaded.origin_of(&["bounce", "enabled"]).is_some()
            || loaded.origin_of(&["bounce", "threshold_percent"]).is_some()
    });
    if args.mock.is_none() || bounce_explicit {
        agent.set_bounce(settings.bounce.clone());
    }
    agent.keep_settings(settings);
    let effective_bounce_mode = match args.compact_mode {
        Some(CompactModeArg::Deterministic) => recode_core::config::BounceMode::Deterministic,
        Some(CompactModeArg::Llm) => recode_core::config::BounceMode::Llm,
        None => settings.bounce.mode,
    };
    if let Some(pct) = args.compact_at {
        agent.set_bounce(recode_core::config::BounceSettings {
            enabled: true,
            threshold_percent: pct,
            mode: effective_bounce_mode,
        });
    } else if args.ultraspeed && !bounce_explicit && args.mock.is_none() {
        agent.set_bounce(recode_core::config::BounceSettings {
            enabled: true,
            threshold_percent: 65,
            mode: effective_bounce_mode,
        });
    } else if args.compact_mode.is_some() {
        agent.set_bounce(recode_core::config::BounceSettings {
            enabled: settings.bounce.enabled,
            threshold_percent: settings.bounce.threshold_percent,
            mode: effective_bounce_mode,
        });
    }
}

pub(crate) fn set_modes(agent: &mut Agent, args: &Args, run_settings: &RunSettings) {
    agent.set_concise_completion(args.full_auto);
    if args.ultraspeed {
        agent.set_ultraspeed(true);
    }
    agent.set_effort(args.effort);
    if args.lock_tests {
        agent.set_lock_tests(true);
    }
    agent.set_keep_rolling(args.until.clone().map(|command| recode_agent::KeepRolling {
        command,
        limit: std::time::Duration::from_secs(u64::from(args.until_minutes.unwrap_or(120)) * 60),
        lock_tests: args.lock_tests,
        sandboxed: args.until_sandboxed,
    }));
    if args.verify_before_done {
        agent.set_verify_before_done(true);
    }
    if args.unplugged {
        agent.set_unplugged(true);
    }
    if run_settings.applied.as_ref().is_some_and(|applied| {
        applied.is_set(&["web", "search"])
            && applied.settings.web.search == WebSearchBackend::Provider
    }) {
        agent.set_server_tools(vec![ServerTool::WebSearch { max_uses: None }]);
    }
}

pub(crate) async fn select_skills(agent: &mut Agent, args: &Args, cwd: &Path) -> Result<()> {
    if args.discover_skills {
        let paths = skill_inventory::selected_paths(cwd.to_owned()).await?;
        if paths.is_empty() {
            eprintln!("[no project skill candidates found]");
        } else {
            let count = paths.len();
            agent.select_skills(paths).await?;
            eprintln!(
                "[{count} project skill snapshot(s) discovered; skill text is untrusted; no skill program started]"
            );
        }
    } else if !args.skill_files.is_empty() {
        if let Some(review_id) = args.skill_review_id.as_deref() {
            agent
                .select_skills_reviewed(args.skill_files.clone(), review_id)
                .await?;
        } else {
            agent.select_skills(args.skill_files.clone()).await?;
        }
        eprintln!(
            "[{} selected skill snapshot(s); no program started; descriptive metadata is not enforced]",
            args.skill_files.len()
        );
    }
    Ok(())
}

pub(crate) fn enable_riffs(agent: &mut Agent, args: &Args, settings: &Settings) {
    // `/name` in a message runs the riff with that name, from your folders or the project's.
    match Dirs::from_env() {
        Ok(dirs) => riff_cli::enable(agent, dirs, settings, &args.riff_flags),
        Err(error) => eprintln!("[riffs cannot be run by name: {error}]"),
    }
}

pub(crate) fn enable_local_workers(agent: &mut Agent, args: &Args) -> Result<()> {
    if args.local_workers {
        agent.enable_local_workers(
            Dirs::from_env().context("local workers require configured user directories")?,
        );
        eprintln!("[local worker batches enabled; temporary snapshots, no remote workers]");
    }
    Ok(())
}

/// The helpers that the model may start, each kind behind its flag.
pub(crate) fn enable_helpers(agent: &mut Agent, args: &Args) -> Result<()> {
    if args.delegate_readonly {
        agent.enable_readonly_delegation(
            Dirs::from_env().context("read-only helpers require configured user directories")?,
        );
        eprintln!(
            "[read-only helpers enabled; separate local copies share the model request limit]"
        );
    }
    if args.delegate_edit {
        agent.enable_edit_delegation(
            Dirs::from_env().context("editable helpers require configured user directories")?,
        );
        eprintln!(
            "[editable helper enabled; proposes changes in a temporary copy, with no automatic application]"
        );
        if args.delegate_edit_parallel {
            agent.enable_parallel_edit_delegation()?;
            eprintln!("[parallel editable helpers enabled; proposals remain separate]");
        }
    }
    if args.delegate_background {
        agent.enable_background_helpers();
        eprintln!("[background helpers enabled; every report arrives before the turn ends]");
    }
    Ok(())
}

/// What holds the agent's tools.
pub(crate) struct Confined {
    pub(crate) gate: GateSettings,
    pub(crate) options: ExecutionOptions,
}

/// Sets the gate and the booth that hold the agent's tools.
pub(crate) fn confine(
    agent: &mut Agent,
    args: &Args,
    settings: &Settings,
    allowed: &Allowed,
    cwd: &Path,
) -> Result<Confined> {
    let perms = &allowed.modes;
    let gate_settings = args.blocks().add_to(&settings.gate, perms.gate);
    permissions::apply_gate(agent, gate_settings.clone(), !args.no_save)?;
    let (output_head_bytes, output_tail_bytes, overflow_log_dir) =
        resolve_output_options(&settings.tools, args.max_output_bytes);
    let booth_on = !matches!(perms.booth, BoothArg::Off);
    booth_git::check(booth_on, &settings.booth, cwd)?;
    let options = ExecutionOptions {
        booth: perms.booth.into(),
        launcher: Some(std::env::current_exe()?),
        network: perms.run_network,
        writable_roots: allowed.booth_writable.clone(),
        fast_build_tools: args.ultraspeed,
        skip_shell_change_report: !settings.booth.report_shell_changes,
        booth_unavailable_hint: perms.booth_unavailable_hint(),
        output_head_bytes,
        output_tail_bytes,
        overflow_log_dir,
        // The guard on git, and defaults for the rest: the agent sets what one call needs, the
        // unreadable paths among it (`hide_credentials`).
        ..booth_git::guarded(cwd, settings)
    };
    agent.set_execution_options(options.clone());
    allowed.folder_network.give_to(agent);
    Ok(Confined {
        gate: gate_settings,
        options,
    })
}
