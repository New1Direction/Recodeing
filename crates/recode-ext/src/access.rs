//! How much the agent may do without asking, as one choice that the terminal and the dashboard
//! share. It is kept as `gate.mode` and `booth.mode` in the person's own settings file.
//!
//! Limits: a project's file cannot make this choice. A spending limit holds at every level.

use crate::settings::{self, SettingsError, change_settings};
use recode_core::config::{BoothMode, GateMode};
use recode_core::paths::Dirs;
use serde_json::json;

/// The levels, from the most careful to the freest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Asks before each tool that changes something.
    Ask,
    /// Works freely in the project; commands run in the sandbox. What someone gets who chose nothing.
    Project,
    /// No questions and no sandbox.
    Full,
}

impl Access {
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Self::Ask),
            "project" | "workspace" | "default" => Some(Self::Project),
            "full" | "free" => Some(Self::Full),
            _ => None,
        }
    }

    pub fn gate(self) -> GateMode {
        match self {
            Self::Ask => GateMode::Ask,
            Self::Project => GateMode::Workspace,
            Self::Full => GateMode::Free,
        }
    }

    /// What it means, for the person.
    pub fn meaning(self) -> &'static str {
        match self {
            Self::Ask => "asks before every change and command",
            Self::Project => {
                "works freely in the project; commands run in the sandbox, without the network"
            }
            Self::Full => {
                "no questions and no sandbox: commands can change anything you can, and reach the network"
            }
        }
    }
}

/// The level that the person's own settings name. `None` when they name none, or a combination that
/// is not one of the levels.
///
/// # Errors
///
/// Also when the file is there and cannot be used: what it names is not known then.
pub fn remembered(dirs: &Dirs) -> Result<Option<Access>, SettingsError> {
    let loaded = settings::load(dirs, None, None)?.whole()?;
    if !loaded.chosen_by_user(&["gate", "mode"]) {
        return Ok(None);
    }
    let settings = loaded.merged_untrusted();
    Ok(match (settings.gate.mode, settings.booth.mode) {
        (GateMode::Free, BoothMode::Off) => Some(Access::Full),
        (GateMode::Workspace, booth) if booth != BoothMode::Off => Some(Access::Project),
        (GateMode::Ask, booth) if booth != BoothMode::Off => Some(Access::Ask),
        _ => None,
    })
}

/// Keep `access` for every run from now on, in the terminal and the dashboard.
///
/// The two settings are saved in one step, so nobody finds half of a level. Of the sandbox, only `off`
/// is taken back: whoever set `auto` keeps it.
pub fn remember(dirs: &Dirs, access: Access) -> Result<(), SettingsError> {
    let off = json!(BoothMode::Off);
    change_settings(&dirs.settings_file(), |held| {
        let gate = (vec!["gate", "mode"], Some(json!(access.gate())));
        let booth = match access {
            Access::Full => Some(off.clone()),
            _ if held["booth"]["mode"] == off => None,
            _ => return vec![gate],
        };
        vec![gate, (vec!["booth", "mode"], booth)]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(top: &std::path::Path) -> Dirs {
        let root = top.display().to_string();
        Dirs::resolve(|name| (name == "RECODE_HOME").then(|| root.clone())).unwrap()
    }

    #[test]
    fn a_level_is_kept_and_the_rest_of_the_file_stays() {
        let top = tempfile::tempdir().unwrap();
        let dirs = dirs(top.path());
        assert_eq!(remembered(&dirs).unwrap(), None);
        let file = dirs.settings_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            r#"{"limits": {"max_cost_micro_usd": 5}, "booth": {"network": "loopback"}}"#,
        )
        .unwrap();
        for access in [Access::Full, Access::Ask, Access::Full, Access::Project] {
            remember(&dirs, access).unwrap();
            assert_eq!(remembered(&dirs).unwrap(), Some(access));
            let kept = settings::load(&dirs, None, None).unwrap();
            assert_eq!(kept.merged_untrusted().limits.max_cost_micro_usd, Some(5));
        }
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            !text.contains("\"off\"") && text.contains("loopback"),
            "{text}"
        );
    }

    #[test]
    fn a_settings_file_that_cannot_be_used_is_not_no_choice() {
        let top = tempfile::tempdir().unwrap();
        let dirs = dirs(top.path());
        let file = dirs.settings_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, r#"{"gate": {"mode": "free"}"#).unwrap();
        let answer = remembered(&dirs);
        assert!(
            matches!(answer, Err(SettingsError::LeftOut(_))),
            "{answer:?}"
        );
    }

    #[test]
    fn a_sandbox_that_was_set_to_auto_is_not_made_required() {
        let top = tempfile::tempdir().unwrap();
        let dirs = dirs(top.path());
        let file = dirs.settings_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, r#"{"booth": {"mode": "auto"}}"#).unwrap();
        remember(&dirs, Access::Ask).unwrap();
        assert!(std::fs::read_to_string(&file).unwrap().contains("\"auto\""));
        // One without the sandbox is not a level.
        std::fs::write(
            &file,
            r#"{"gate": {"mode": "workspace"}, "booth": {"mode": "off"}}"#,
        )
        .unwrap();
        assert_eq!(remembered(&dirs).unwrap(), None);
    }
}
