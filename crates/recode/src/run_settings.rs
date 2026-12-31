//! The folders a run works in and the settings it acts on.

use crate::args::Args;
use crate::providers::under_ceiling;
use crate::settings_notices;
use anyhow::{Context, Result, bail};
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_ext::settings::{self, AppliedSettings, LoadedSettings};
use std::path::{Path, PathBuf};

/// Where a run works.
pub(crate) struct Folders {
    pub(crate) cwd: PathBuf,
    /// The person's home folder, or the project's when there is none.
    pub(crate) home: PathBuf,
}

impl Folders {
    pub(crate) fn here() -> Result<Self> {
        let cwd = std::env::current_dir().context("cannot find the current directory")?;
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| cwd.clone());
        Ok(Self { cwd, home })
    }
}

/// The settings of a run, and what they were read from.
pub(crate) struct RunSettings {
    /// What the run acts on: what the person chose or trusted, under the spend ceiling and `--max-cost`, and without
    /// the tools of `--without-tools`.
    pub(crate) settings: Settings,
    pub(crate) loaded: Option<LoadedSettings>,
    pub(crate) applied: Option<AppliedSettings>,
    /// What was held back from the project's own file, in words for the person.
    pub(crate) notices: Vec<String>,
}

impl RunSettings {
    pub(crate) fn load(cwd: &Path, args: &Args) -> Result<Self> {
        let unknown = recode_agent::unknown_tools(&args.without_tools);
        if !unknown.is_empty() {
            bail!("--without-tools: {}", unknown.join("; "));
        }
        let loaded_settings: Option<LoadedSettings> = Dirs::from_env()
            .ok()
            .map(|dirs| settings::load(&dirs, Some(cwd), None)?.whole())
            .transpose()
            .context("cannot load settings")?;
        // A project's own settings file is untrusted input: it may never choose where credentials
        // are sent or name a command to run, and it may add hooks or loosen the gate only once the
        // person has trusted that exact file. What is held back is reported when the run starts instead
        // of being dropped silently.
        let applied_settings = match loaded_settings.as_ref() {
            Some(loaded) => {
                Some(apply_project_settings(loaded, cwd).context("cannot apply settings")?)
            }
            None => None,
        };
        let (trusted_settings, mut notices) = match (&applied_settings, &loaded_settings) {
            (Some(applied), Some(loaded)) => (
                applied.settings.clone(),
                settings_notices::lines(applied, loaded),
            ),
            _ => (Settings::default(), Vec::new()),
        };
        notices.extend(folder_notices(cwd));
        let mut settings = args.spend.limited(under_ceiling(trusted_settings)?);
        settings
            .tools
            .disable
            .extend_from_slice(&args.without_tools);
        Ok(Self {
            settings,
            loaded: loaded_settings,
            applied: applied_settings,
            notices,
        })
    }
}

/// What a person should know of the folder that Recodeing was started in, in words.
pub(crate) fn folder_notices(folder: &Path) -> impl Iterator<Item = String> {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let told = recode_ext::home_folder::told(folder, home.as_deref());
    told.into_iter().map(str::to_owned)
}

/// The settings a run acts on: the person's trust in the project's settings file is checked
/// against the bytes that were loaded from `project`.
pub(crate) fn apply_project_settings(
    loaded: &LoadedSettings,
    project: &Path,
) -> Result<settings::AppliedSettings> {
    let dirs = Dirs::from_env().context("cannot locate the trust file")?;
    Ok(recode_mcp::trust::applied_settings(&dirs, project, loaded)?)
}
