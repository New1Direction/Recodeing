//! The network of the current project's commands, as `/api/permissions` shows and changes it.
//!
//! `recode_ext::folder_network` keeps the person's answer and says who decides. Commands stay in the sandbox
//! either way. With Full Access there is no sandbox, and this says what would hold in one.

use crate::Shared;
use crate::project_settings::load_applied;
use recode_core::Coded;
use recode_core::config::{BoothNetwork, Settings};
use recode_ext::folder_network::{self, FolderNetworkError, NetworkRule};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub(crate) enum NetworkError {
    #[error(transparent)]
    File(#[from] FolderNetworkError),
    #[error("There is no data folder to keep the answer in.")]
    NoFolder,
    #[error("Another folder is open now, so nothing was changed.")]
    OtherFolder,
    #[error("Who decides about the network could not be read: {0}")]
    Stopped(#[from] tokio::task::JoinError),
}

impl Coded for NetworkError {
    fn code(&self) -> &'static str {
        match self {
            Self::File(error) => error.code(),
            Self::NoFolder => "folder_network_no_data_folder",
            Self::OtherFolder => "folder_network_other_folder",
            Self::Stopped(_) => "folder_network_interrupted",
        }
    }
}

/// What a running agent gets on its command line.
fn flag(args: &[OsString]) -> Option<BoothNetwork> {
    let at = args.iter().position(|arg| arg == "--booth-network")?;
    let word = args.get(at + 1)?.to_str()?;
    serde_json::from_value(word.into()).ok()
}

/// What the page is told, and the rule it comes from.
pub(crate) struct Shown {
    pub(crate) rule: NetworkRule,
    /// The folder that `rule` is about.
    folder: PathBuf,
    problem: Option<String>,
}

impl Shown {
    /// `problem` is there only when the file of answers could not be read.
    pub(crate) fn json(&self) -> Value {
        let mut shown = json!({
            "commands": self.rule.commands,
            "from": self.rule.from,
            "folder": self.folder.to_string_lossy(),
        });
        if let Some(problem) = &self.problem {
            shown["problem"] = json!(problem);
        }
        shown
    }
}

/// Blocking: reads the settings and the file of answers.
fn read(state: &Shared, project: PathBuf) -> Shown {
    let dirs = state.resolve_dirs();
    let settings = dirs.as_ref().and_then(|dirs| load_applied(dirs, &project));
    let file = dirs.map(|dirs| dirs.sandbox_network_file());
    let place = (file.as_deref(), project.as_path());
    let flag = flag(&state.config.child_args);
    let (rule, problem) = match &settings {
        Some((loaded, applied)) => {
            NetworkRule::in_folder(place, flag, Some(loaded), &applied.settings)
        }
        None => NetworkRule::in_folder(place, flag, None, &Settings::default()),
    };
    let rule = match rule.commands {
        BoothNetwork::Loopback => {
            rule.where_loopback(recode_ffi::probe_jail().is_ok_and(|caps| caps.net_loopback))
        }
        _ => rule,
    };
    Shown {
        rule,
        folder: project,
        problem,
    }
}

pub(crate) async fn shown(state: &Arc<Shared>) -> Result<Shown, NetworkError> {
    let state = state.clone();
    Ok(tokio::task::spawn_blocking(move || read(&state, state.current_project())).await?)
}

/// `folder_on` or `folder_off`.
pub(crate) fn valid_choice(raw: &str) -> Option<bool> {
    match raw {
        "folder_on" => Some(true),
        "folder_off" => Some(false),
        _ => None,
    }
}

/// Keeps the person's answer for `folder`, as [`Shown::json`] named it. Another window can have opened a different
/// project since: then nothing is kept. Says whether the agents have to start again: when that changed what commands
/// may reach, and always when it is to be off. One of them can have an answer that was for its conversation alone, and
/// a command at work ends.
pub(crate) async fn keep(
    state: &Arc<Shared>,
    folder: &str,
    allowed: bool,
) -> Result<bool, NetworkError> {
    let (state, folder) = (state.clone(), folder.to_owned());
    let kept = tokio::task::spawn_blocking(move || {
        let dirs = state.resolve_dirs().ok_or(NetworkError::NoFolder)?;
        let project = state.current_project();
        if project.to_string_lossy() != folder {
            return Err(NetworkError::OtherFolder);
        }
        let before = read(&state, project.clone()).rule;
        folder_network::set(&dirs.sandbox_network_file(), &project, allowed)?;
        Ok(!allowed || read(&state, project).rule != before)
    });
    kept.await?
}
