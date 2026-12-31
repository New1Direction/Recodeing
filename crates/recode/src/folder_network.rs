//! The network of this folder's commands: the rule a run starts with, and the switch for the person's answer in
//! `recode access network on|off` and `/access network on|off`.
//!
//! `recode_ext::folder_network` keeps the answer and says who decides.

use crate::permissions::{BoothProbe, Permissions};
use anyhow::Result;
use recode_agent::Agent;
use recode_core::config::{BoothNetwork, Settings};
use recode_core::paths::Dirs;
use recode_ext::folder_network::{self, NetworkFrom, NetworkRule};
use recode_ext::settings::{self, LoadedSettings};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Switch {
    On,
    Off,
}

impl Switch {
    pub(crate) fn parse(word: &str) -> Option<Self> {
        match word {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// Who decides about the network of a run's commands, and where the person's answer is kept.
#[derive(Clone)]
pub(crate) struct FolderNetwork {
    pub(crate) rule: NetworkRule,
    file: Option<PathBuf>,
    problem: Option<String>,
}

impl FolderNetwork {
    /// For a run in `folder` with the modes `perms` it would have without an answer. A run that saves nothing
    /// (`saved` is false) neither reads an answer nor keeps one.
    pub(crate) fn of_run(
        perms: &Permissions,
        saved: bool,
        (loaded, applied): (Option<&LoadedSettings>, &Settings),
        folder: &Path,
    ) -> Self {
        let dirs = saved.then(|| Dirs::from_env().ok()).flatten();
        let file = dirs.map(|dirs| dirs.sandbox_network_file());
        let place = (file.as_deref(), folder);
        let flag = perms.network_flag();
        let (rule, problem) = NetworkRule::in_folder(place, flag, loaded, applied);
        // The machine is asked only where the answer matters.
        let rule = match rule.commands {
            BoothNetwork::Loopback => rule.where_loopback(BoothProbe::host().can_loopback),
            _ => rule,
        };
        Self {
            rule,
            file,
            problem,
        }
    }

    pub(crate) fn give_to(&self, agent: &mut Agent) {
        agent.set_folder_network(self.rule, self.file.clone(), self.problem.clone());
    }
}

/// The rule in `folder` for a run without flags, and what is wrong with the file of answers.
fn rule_in(dirs: &Dirs, folder: &Path) -> Result<(NetworkRule, Option<String>)> {
    let loaded = settings::load(dirs, Some(folder), None)?.whole()?;
    let applied = recode_mcp::trust::applied_settings(dirs, folder, &loaded)?.settings;
    let file = dirs.sandbox_network_file();
    let place = (Some(file.as_path()), folder);
    Ok(NetworkRule::in_folder(place, None, Some(&loaded), &applied))
}

fn state(rule: &NetworkRule) -> String {
    let network = match rule.commands {
        BoothNetwork::Deny => "off",
        BoothNetwork::Loopback => "this machine only",
        BoothNetwork::Allow => "on",
    };
    let why = match rule.from {
        NetworkFrom::Flag => "a flag says so".to_string(),
        NetworkFrom::Folder => "you allowed it here".to_string(),
        NetworkFrom::Settings => "`booth.network` in your settings".to_string(),
        NetworkFrom::Default => "nobody turned it on".to_string(),
        NetworkFrom::Project => {
            format!(
                "this project's settings file says `{}`",
                word(rule.commands)
            )
        }
    };
    format!("{network} ({why})")
}

fn word(network: BoothNetwork) -> &'static str {
    match network {
        BoothNetwork::Deny => "deny",
        BoothNetwork::Loopback => "loopback",
        BoothNetwork::Allow => "allow",
    }
}

/// What is in force in `folder`, for `recode access`.
pub(crate) fn shown(dirs: &Dirs, folder: &Path) -> Result<String> {
    let (rule, problem) = rule_in(dirs, folder)?;
    let problem = problem.map(|problem| format!("\n{problem}"));
    let state = state(&rule);
    Ok(format!(
        "Network for commands in this folder: {state}.{}",
        problem.unwrap_or_default()
    ))
}

/// Keeps the person's answer for `folder`. Says what holds now, which may be something stricter. An error means that it was
/// not kept.
pub(crate) fn switch(dirs: &Dirs, folder: &Path, to: Switch) -> Result<String> {
    folder_network::set(&dirs.sandbox_network_file(), folder, to == Switch::On)?;
    let (rule, _) = match rule_in(dirs, folder) {
        Ok(rule) => rule,
        Err(error) => {
            let kept = match to {
                Switch::On => "kept",
                Switch::Off => "taken back",
            };
            return Ok(format!(
                "Your answer for this folder is {kept}. What else holds here is not known: {error:#}"
            ));
        }
    };
    Ok(match (to, rule.from, rule.commands) {
        (Switch::On, NetworkFrom::Folder, _) => {
            "Commands in this folder may use the network now. They stay in the sandbox.".into()
        }
        (Switch::Off, _, BoothNetwork::Deny) => {
            "Commands in this folder have no network now.".into()
        }
        (Switch::On, ..) => format!(
            "Your answer for this folder is kept, and something stricter holds: {}.",
            state(&rule)
        ),
        (Switch::Off, ..) => format!(
            "Your answer for this folder is taken back. The network is still {}.",
            state(&rule)
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_that_is_kept_is_not_called_lost_when_the_settings_cannot_be_read() {
        let top = tempfile::tempdir().unwrap();
        let top = top.path().canonicalize().unwrap();
        let dirs = Dirs {
            home: top.clone(),
            config: top.join("config"),
            data: top.join("data"),
            cache: top.join("cache"),
        };
        let folder = top.join("project");
        let settings = folder.join(".recode/settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        for (to, kept) in [(Switch::On, "is kept"), (Switch::Off, "is taken back")] {
            std::fs::write(&settings, "{").unwrap();
            let said = switch(&dirs, &folder, to).unwrap();
            assert!(said.contains(kept), "{said}");
            assert!(said.contains(settings.to_str().unwrap()), "{said}");
            let is_on = folder_network::is_allowed(&dirs.sandbox_network_file(), &folder);
            assert_eq!(is_on.unwrap(), to == Switch::On);
        }
    }
}
