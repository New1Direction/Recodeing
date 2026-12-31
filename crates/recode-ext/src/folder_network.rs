//! The folders in which the person lets commands use the network. The commands stay in the sandbox.
//!
//! ```json
//! {"version": 1, "projects": {"/Users/ada/app": "allow"}}
//! ```
//!
//! The person says so when a command asks, with `recode access network on`, or in the dashboard. What commands
//! may reach comes from the first of these that says something ([`NetworkRule::new`]): the run's
//! `--booth-network`, this file, `booth.network` in the person's settings, and `deny`. The project's own
//! settings can only make it stricter, and are not asked whether they are trusted for that.
//!
//! # Limits
//!
//! - A folder is its path. Moving or renaming it starts it without the answer, and a folder in it, or a second
//!   worktree of the same repository, has an answer of its own.
//! - It is on or off: this file does not limit commands to some addresses.
//! - A file that is damaged or of another version allows nothing and is left as it is.

use crate::settings::LoadedSettings;
use crate::state_file::{StateFile, StateFileError, Store};
use recode_core::Coded;
use recode_core::config::{BoothNetwork, Settings};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::Path;

const VERSION: u64 = 1;
const ALLOW: &str = "allow";

#[derive(Deserialize, Serialize)]
struct Saved {
    version: u64,
    projects: Map<String, Value>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            version: VERSION,
            projects: Map::new(),
        }
    }
}

impl Saved {
    fn check(&self, file: &Path) -> Result<(), FolderNetworkError> {
        if self.version == VERSION {
            return Ok(());
        }
        Err(FolderNetworkError::Version(file.display().to_string()))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FolderNetworkError {
    #[error(transparent)]
    File(#[from] StateFileError),
    #[error("`{0}` is not a version {VERSION} list. It was left as it is.")]
    Version(String),
}

impl Coded for FolderNetworkError {
    fn code(&self) -> &'static str {
        match self {
            Self::File(error) => error.code(),
            Self::Version(_) => "folder_network_version",
        }
    }
}

/// The folder as the file names it: its real path, so that a link to it is the same folder.
fn key(folder: &Path) -> String {
    let real = folder.canonicalize();
    real.as_deref().unwrap_or(folder).display().to_string()
}

/// Whether the person lets the commands of `folder` use the network. A missing file says no.
pub fn is_allowed(file: &Path, folder: &Path) -> Result<bool, FolderNetworkError> {
    let saved: Saved = StateFile::private(file).read()?;
    saved.check(file)?;
    let answer = saved.projects.get(&key(folder));
    Ok(answer.and_then(Value::as_str) == Some(ALLOW))
}

/// Keeps the person's answer for `folder`, or takes it back.
pub fn set(file: &Path, folder: &Path, allowed: bool) -> Result<(), FolderNetworkError> {
    if !allowed && !file.exists() {
        return Ok(());
    }
    StateFile::private(file).update(|saved: &mut Saved| {
        saved.check(file)?;
        let folder = key(folder);
        match allowed {
            true => saved.projects.insert(folder, ALLOW.into()),
            false => saved.projects.remove(&folder),
        };
        Ok(())
    })
}

/// What to tell the person about a file that could not be read.
pub fn unreadable(problem: &FolderNetworkError) -> String {
    format!(
        "The folders whose commands may use the network could not be read. {problem} None of them may until the file is fixed or removed. Until then a new answer counts for one command only."
    )
}

/// The file, for the list of damaged ones.
pub fn store(file: &Path) -> Store {
    let what = "the folders whose commands may use the network";
    Store::of::<Saved>(what, StateFile::private(file))
}

/// Who said what commands may reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkFrom {
    Flag,
    /// The person's answer for the folder.
    Folder,
    Settings,
    Default,
    /// The settings file in the project.
    Project,
}

/// What commands in the sandbox may reach over the network, and who said so.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NetworkRule {
    pub commands: BoothNetwork,
    pub from: NetworkFrom,
    /// Whether an answer for the folder would count: no flag and no limit of the project stands above it.
    #[serde(skip)]
    pub folder_counts: bool,
}

impl NetworkRule {
    /// The rule for a run with `flag` in a folder whose saved answer is `allowed_here`. `loaded` are its
    /// settings files and `applied` the settings it acts on.
    pub fn new(
        flag: Option<BoothNetwork>,
        allowed_here: bool,
        loaded: Option<&LoadedSettings>,
        applied: &Settings,
    ) -> Self {
        let rule = |commands, from, folder_counts| Self {
            commands,
            from,
            folder_counts,
        };
        if let Some(network) = flag {
            return rule(network, NetworkFrom::Flag, false);
        }
        let without = applied.booth.network;
        let chosen = loaded.is_some_and(|loaded| loaded.chosen_by_user(&["booth", "network"]));
        let from = match chosen {
            true => NetworkFrom::Settings,
            false if without == BoothNetwork::Deny => NetworkFrom::Default,
            // A trusted project may turn it on, too.
            false => NetworkFrom::Project,
        };
        let limit = loaded.and_then(LoadedSettings::project_network);
        match limit.filter(|limit| *limit != BoothNetwork::Allow) {
            Some(limit) if allowed_here || limit == without => {
                rule(limit, NetworkFrom::Project, false)
            }
            Some(_) => rule(without, from, false),
            None if allowed_here => rule(BoothNetwork::Allow, NetworkFrom::Folder, true),
            None => rule(without, from, true),
        }
    }

    /// The rule for a run in `folder`, with the person's answer read from `file`; without one there is none. The
    /// text says that the file could not be read, and then it allows nothing.
    pub fn in_folder(
        (file, folder): (Option<&Path>, &Path),
        flag: Option<BoothNetwork>,
        loaded: Option<&LoadedSettings>,
        applied: &Settings,
    ) -> (Self, Option<String>) {
        let answer = file.map_or(Ok(false), |file| is_allowed(file, folder));
        let (allowed_here, problem) = match answer {
            Ok(allowed) => (allowed, None),
            Err(error) => (false, Some(unreadable(&error))),
        };
        (Self::new(flag, allowed_here, loaded, applied), problem)
    }

    /// The rule where the sandbox may not be able to limit commands to this machine. A project that asks for that
    /// limit gets the stricter one there; what the person chose themselves is refused at the start of a run.
    pub fn where_loopback(self, can_be_limited: bool) -> Self {
        let limited_by_project = self.from == NetworkFrom::Project && !self.folder_counts;
        match self.commands == BoothNetwork::Loopback && limited_by_project && !can_be_limited {
            true => Self {
                commands: BoothNetwork::Deny,
                ..self
            },
            false => self,
        }
    }

    /// Whether to offer the answer: it counts, and the network is not on already.
    pub fn can_be_allowed(&self) -> bool {
        self.folder_counts && self.commands != BoothNetwork::Allow
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{self, ProjectSettingsTrust};
    use BoothNetwork::{Allow, Deny, Loopback};
    use NetworkFrom::{Default as Nobody, Flag, Folder, Project, Settings as Mine};

    #[test]
    fn an_answer_is_kept_for_its_folder_and_can_be_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data/sandbox-network.json");
        let (app, other) = (Path::new("/w/app"), Path::new("/w/other"));
        assert!(!is_allowed(&file, app).unwrap());
        set(&file, app, false).unwrap();
        assert!(!file.exists(), "there was nothing to take back");

        set(&file, app, true).unwrap();
        assert!(is_allowed(&file, app).unwrap());
        assert!(!is_allowed(&file, other).unwrap());
        assert!(!is_allowed(&file, Path::new("/w/app/web")).unwrap());
        set(&file, other, true).unwrap();
        set(&file, app, false).unwrap();
        assert!(!is_allowed(&file, app).unwrap() && is_allowed(&file, other).unwrap());

        let text = std::fs::read_to_string(&file).unwrap();
        let saved: Value = serde_json::from_str(&text).unwrap();
        let expected = serde_json::json!({"version": 1, "projects": {"/w/other": "allow"}});
        assert_eq!(saved, expected);
    }

    #[test]
    fn a_file_that_is_damaged_or_of_another_version_allows_nothing_and_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sandbox-network.json");
        let app = Path::new("/w/app");
        for held in [
            "{\"version\": 1, \"projects\": {\"/w/app\": \"allow\"",
            "{\"version\": 2, \"projects\": {\"/w/app\": \"allow\"}}",
        ] {
            std::fs::write(&file, held).unwrap();

            for error in [
                is_allowed(&file, app).unwrap_err(),
                set(&file, app, true).unwrap_err(),
                set(&file, app, false).unwrap_err(),
            ] {
                assert!(unreadable(&error).contains("sandbox-network.json"));
            }
            assert_eq!(std::fs::read_to_string(&file).unwrap(), held);
        }
        // A word this version does not know is not a yes.
        std::fs::write(
            &file,
            "{\"version\": 1, \"projects\": {\"/w/app\": \"some\"}}",
        )
        .unwrap();
        assert!(!is_allowed(&file, app).unwrap());
    }

    /// The rule for a person's and a project's settings files, each with one value of `booth.network` or none.
    fn rule(
        flag: Option<BoothNetwork>,
        allowed_here: bool,
        (mine, project): (Option<&str>, Option<&str>),
        trust: ProjectSettingsTrust,
    ) -> NetworkRule {
        let top = tempfile::tempdir().unwrap();
        let root = top.path().join("app");
        let write = |file: &Path, value: Option<&str>| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            if let Some(value) = value {
                let text = serde_json::json!({"booth": {"network": value}}).to_string();
                std::fs::write(file, text).unwrap();
            }
        };
        let dirs = recode_core::paths::Dirs {
            home: top.path().into(),
            config: top.path().join("config"),
            data: top.path().join("data"),
            cache: top.path().join("cache"),
        };
        write(&dirs.settings_file(), mine);
        write(&recode_core::paths::project_settings_file(&root), project);
        let loaded = settings::load(&dirs, Some(&root), None).unwrap();
        let applied = loaded.applied(trust).unwrap().settings;
        NetworkRule::new(flag, allowed_here, Some(&loaded), &applied)
    }

    #[test]
    fn a_flag_comes_first_then_the_folder_then_the_settings() {
        let none = (None, None);
        let not_trusted = || ProjectSettingsTrust::NotTrusted;
        for (flag, here, files, commands, from, offered) in [
            (None, false, none, Deny, Nobody, true),
            (None, true, none, Allow, Folder, false),
            (Some(Deny), true, none, Deny, Flag, false),
            (Some(Deny), false, none, Deny, Flag, false),
            (Some(Allow), false, none, Allow, Flag, false),
            (Some(Loopback), true, none, Loopback, Flag, false),
            (None, false, (Some("deny"), None), Deny, Mine, true),
            (None, true, (Some("deny"), None), Allow, Folder, false),
            (None, false, (Some("loopback"), None), Loopback, Mine, true),
            (None, false, (Some("allow"), None), Allow, Mine, false),
            (None, true, (Some("allow"), None), Allow, Folder, false),
        ] {
            let rule = rule(flag, here, files, not_trusted());
            let what = format!("{flag:?} {here} {files:?}");
            assert_eq!((rule.commands, rule.from), (commands, from), "{what}");
            assert_eq!(rule.can_be_allowed(), offered, "{what}");
        }
    }

    #[test]
    fn a_projects_own_file_only_makes_it_stricter() {
        let trusted = ProjectSettingsTrust::Trusted;
        let not = ProjectSettingsTrust::NotTrusted;
        for (here, files, trust, commands, from, offered) in [
            // `deny` holds, trusted or not, whatever the person chose for the folder.
            (
                true,
                (None, Some("deny")),
                not.clone(),
                Deny,
                Project,
                false,
            ),
            (
                true,
                (None, Some("deny")),
                trusted.clone(),
                Deny,
                Project,
                false,
            ),
            (
                false,
                (None, Some("deny")),
                not.clone(),
                Deny,
                Project,
                false,
            ),
            (
                true,
                (Some("allow"), Some("deny")),
                not.clone(),
                Deny,
                Project,
                false,
            ),
            (
                true,
                (None, Some("loopback")),
                not.clone(),
                Loopback,
                Project,
                false,
            ),
            (
                false,
                (None, Some("loopback")),
                not.clone(),
                Deny,
                Nobody,
                false,
            ),
            (
                false,
                (Some("allow"), Some("loopback")),
                not.clone(),
                Loopback,
                Project,
                false,
            ),
            // It cannot turn the network on by itself, and does not stand in the way either.
            (
                false,
                (None, Some("allow")),
                not.clone(),
                Deny,
                Nobody,
                true,
            ),
            (true, (None, Some("allow")), not, Allow, Folder, false),
            // As before, a trusted file may.
            (false, (None, Some("allow")), trusted, Allow, Project, false),
        ] {
            let rule = rule(None, here, files, trust.clone());
            let what = format!("{here} {files:?} {trust:?}");
            assert_eq!((rule.commands, rule.from), (commands, from), "{what}");
            assert_eq!(rule.can_be_allowed(), offered, "{what}");
        }
    }

    #[test]
    fn a_link_to_a_folder_is_the_same_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sandbox-network.json");
        let (real, link) = (dir.path().join("real"), dir.path().join("link"));
        std::fs::create_dir(&real).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        #[cfg(not(unix))]
        let link = real.join(".");
        set(&file, &link, true).unwrap();
        assert!(is_allowed(&file, &real).unwrap() && is_allowed(&file, &link).unwrap());
    }

    #[test]
    fn a_file_that_cannot_be_read_leaves_the_rule_as_without_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sandbox-network.json");
        let settings = Settings::default();
        let read = |file| NetworkRule::in_folder((file, dir.path()), None, None, &settings);
        assert_eq!(
            read(None),
            (NetworkRule::new(None, false, None, &settings), None)
        );
        set(&file, dir.path(), true).unwrap();
        assert_eq!(read(Some(&file)).0.from, Folder);
        std::fs::write(&file, "{").unwrap();
        let (rule, problem) = read(Some(&file));
        assert_eq!((rule.commands, rule.from), (Deny, Nobody));
        assert!(problem.unwrap().contains("sandbox-network.json"));
    }

    #[test]
    fn a_limit_the_sandbox_cannot_keep_becomes_the_stricter_one() {
        let not = ProjectSettingsTrust::NotTrusted;
        let project = rule(None, true, (None, Some("loopback")), not.clone());
        assert_eq!(project.where_loopback(true).commands, Loopback);
        assert_eq!(project.where_loopback(false).commands, Deny);
        let mine = rule(None, false, (Some("loopback"), None), not);
        assert_eq!(mine.where_loopback(false).commands, Loopback);
    }

    #[test]
    fn the_rule_is_written_as_the_page_reads_it() {
        let rule = NetworkRule::new(None, true, None, &Settings::default());
        let expected = serde_json::json!({"commands": "allow", "from": "folder"});
        assert_eq!(serde_json::to_value(rule).unwrap(), expected);
    }
}
