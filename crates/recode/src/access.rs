//! How much the agent may do without asking: `recode access`, `--full-access` for one run, and
//! `/access` in the terminal.

use crate::{BoothArg, GateArg, permissions};
use anyhow::Result;
use recode_core::config::GateSettings;
use recode_core::paths::Dirs;
use recode_ext::access::{Access, remember, remembered};
use recode_tools::{Booth, ExecutionOptions};
use recode_tui::{AccessHook, AccessNow};

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub(crate) enum Level {
    /// Ask before every change and command.
    Ask,
    /// Work freely in the project, with commands in the sandbox. The default.
    Project,
    /// No questions and no sandbox.
    Full,
}

impl From<Level> for Access {
    fn from(level: Level) -> Self {
        match level {
            Level::Ask => Self::Ask,
            Level::Project => Self::Project,
            Level::Full => Self::Full,
        }
    }
}

#[derive(clap::Args, Debug, Default)]
pub(crate) struct AccessArgs {
    /// No questions and no sandbox, for this run. `recode access full` does it for good.
    #[arg(long, conflicts_with_all = ["gate", "booth", "booth_network", "full_auto"])]
    full_access: bool,
}

impl AccessArgs {
    /// Same as `--gate free --booth off`.
    pub(crate) fn apply(&self, gate: &mut Option<GateArg>, booth: &mut Option<BoothArg>) {
        if self.full_access {
            (*gate, *booth) = (Some(GateArg::Free), Some(BoothArg::Off));
        }
    }
}

/// `recode access`: say what is in force, or keep another level.
pub(crate) fn command(level: Option<Level>) -> Result<()> {
    let dirs = Dirs::from_env()?;
    let name = |access: Access| format!("{access:?}").to_lowercase();
    if let Some(level) = level {
        let access = Access::from(level);
        remember(&dirs, access)?;
        println!("Access: {} ({}).", name(access), access.meaning());
        println!("It is kept for the terminal and the dashboard. A spending limit still holds.");
        return Ok(());
    }
    match remembered(&dirs)? {
        Some(access) => println!("Access: {} ({}).", name(access), access.meaning()),
        None => println!("Access: as your settings file says, or else project."),
    }
    for access in [Access::Ask, Access::Project, Access::Full] {
        println!("  recode access {:<8} {}", name(access), access.meaning());
    }
    Ok(())
}

/// What `/access` does to the running agent. `gate` and `options` are those it started with, so that
/// what else they hold stays. `saved` is as for [`permissions::apply_gate`].
pub(crate) fn hook(gate: GateSettings, options: ExecutionOptions, saved: bool) -> AccessHook {
    AccessHook::new(move |agent, word| {
        let access =
            Access::parse(word).ok_or("Use /access ask, /access project or /access full.")?;
        let gate = GateSettings {
            mode: access.gate(),
            ..gate.clone()
        };
        let mut options = options.clone();
        options.booth = match (access, options.booth) {
            (Access::Full, _) => Booth::Off,
            (_, Booth::Off) => Booth::Required,
            (_, booth) => booth,
        };
        let booth = match options.booth {
            Booth::Off => "off",
            Booth::Auto => "auto",
            Booth::Required => "required",
            Booth::Vm => "vm",
        };
        permissions::apply_gate(agent, gate, saved).map_err(|error| error.to_string())?;
        agent.set_execution_options(options);
        let kept = Dirs::from_env()
            .map_err(|error| error.to_string())
            .and_then(|dirs| remember(&dirs, access).map_err(|error| error.to_string()));
        let kept = match kept {
            Ok(()) => "Kept for the terminal and the dashboard.".to_string(),
            Err(error) => format!("For this session only: {error}"),
        };
        Ok(AccessNow {
            gate: match access {
                Access::Ask => "ask",
                Access::Project => "workspace",
                Access::Full => "free",
            }
            .to_string(),
            booth: booth.to_string(),
            notice: format!("Access: {}. {kept}", access.meaning()),
        })
    })
}
