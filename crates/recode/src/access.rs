//! How much the agent may do without asking: `recode access`, `--full-access` for one run, and
//! `/access` in the terminal.

use crate::folder_network::{self, FolderNetwork, Switch};
use crate::{BoothArg, GateArg, permissions};
use anyhow::{Context, Result, bail};
use recode_agent::Agent;
use recode_core::config::{BoothNetwork, GateSettings};
use recode_core::paths::Dirs;
use recode_ext::access::{Access, remember, remembered};
use recode_ext::folder_network::NetworkFrom;
use recode_tools::{Booth, ExecutionOptions};
use recode_tui::{AccessHook, AccessNow};

/// What `recode access` is about.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub(crate) enum What {
    /// Ask before every change and command.
    Ask,
    /// Work freely in the project, with commands in the sandbox. The default.
    Project,
    /// No questions and no sandbox.
    Full,
    /// Whether commands in this folder may use the network, inside the sandbox: `network on`, `network off`.
    Network,
}

impl What {
    fn level(self) -> Option<Access> {
        match self {
            What::Ask => Some(Access::Ask),
            What::Project => Some(Access::Project),
            What::Full => Some(Access::Full),
            What::Network => None,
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

/// `recode access`: say what is in force, or keep another level or the network of this folder's commands.
pub(crate) fn command(what: Option<What>, switch: Option<Switch>) -> Result<()> {
    let dirs = Dirs::from_env()?;
    let here = std::env::current_dir().context("cannot find the current directory")?;
    let name = |access: Access| format!("{access:?}").to_lowercase();
    let level = what.and_then(What::level);
    if let Some(to) = switch {
        if level.is_some() {
            bail!("`on` and `off` go with `recode access network`. Nothing was changed.");
        }
        println!("{}", folder_network::switch(&dirs, &here, to)?);
        println!("It is kept for the terminal, the dashboard, single runs and editors.");
        return say_without_sandbox(&dirs);
    }
    if let Some(What::Network) = what {
        println!("{}", folder_network::shown(&dirs, &here)?);
        return say_without_sandbox(&dirs);
    }
    if let Some(access) = level {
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
    println!("{}", folder_network::shown(&dirs, &here)?);
    println!("  recode access network on|off   for this folder; commands stay in the sandbox");
    say_without_sandbox(&dirs)
}

/// `/access network on|off`: for the running agent, and kept for the folder unless the run saves nothing.
fn network(agent: &mut Agent, word: &str, folder: &FolderNetwork, saved: bool) -> AccessResult {
    let to = Switch::parse(word.trim()).ok_or("Use /access network on or /access network off.")?;
    let said = match saved {
        true => Dirs::from_env()
            .map_err(anyhow::Error::from)
            .and_then(|dirs| {
                let here = std::env::current_dir()?;
                folder_network::switch(&dirs, &here, to)
            }),
        false => Ok(format!(
            "The network is {} for this session only.",
            word.trim()
        )),
    };
    let said = said.unwrap_or_else(|error| match to {
        Switch::On => format!("The network was not turned on. {error}"),
        Switch::Off => format!("For this session only: {error}"),
    });
    // After it was kept: the agent looks whether it was.
    agent.allow_network_in_folder(to == Switch::On);
    let held = match folder.rule.from {
        NetworkFrom::Flag => " This session keeps the network of its --booth-network.",
        _ => "",
    };
    Ok(AccessNow {
        gate: None,
        booth: None,
        network: shown_network(agent),
        notice: format!("{said}{held}"),
    })
}

type AccessResult = std::result::Result<AccessNow, String>;

/// The network of the sandbox as the screen names it: only one that is open.
fn shown_network(agent: &Agent) -> Option<String> {
    match agent.command_network() {
        BoothNetwork::Deny => None,
        BoothNetwork::Loopback => Some("loopback".to_string()),
        BoothNetwork::Allow => Some("allow".to_string()),
    }
}

/// Full access has no sandbox, so what is said about the network counts at the other levels.
fn say_without_sandbox(dirs: &Dirs) -> Result<()> {
    if remembered(dirs)? == Some(Access::Full) {
        println!(
            "There is no sandbox at full access, which holds now: commands have your whole network."
        );
    }
    Ok(())
}

/// What `/access` does to the running agent. `gate` and `options` are those it started with, so that
/// what else they hold stays. `saved` is as for [`permissions::apply_gate`].
pub(crate) fn hook(
    gate: GateSettings,
    options: ExecutionOptions,
    folder: FolderNetwork,
    saved: bool,
) -> AccessHook {
    AccessHook::new(move |agent, word| {
        if let Some(word) = word.strip_prefix("network") {
            return network(agent, word, &folder, saved);
        }
        let access = Access::parse(word)
            .ok_or("Use /access ask, project or full, or /access network on or off.")?;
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
            gate: Some(
                match access {
                    Access::Ask => "ask",
                    Access::Project => "workspace",
                    Access::Full => "free",
                }
                .to_string(),
            ),
            booth: Some(booth.to_string()),
            network: shown_network(agent),
            notice: format!("Access: {}. {kept}", access.meaning()),
        })
    })
}
