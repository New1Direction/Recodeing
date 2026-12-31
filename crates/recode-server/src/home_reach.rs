//! What the page's own file routes open when the project is the person's home folder, or holds it. From a project below
//! it they do not get to the person's keys and settings, and opening the home folder does not change that: the files that
//! the agents' tools never open stay closed to the page too, and what programs run or read as settings can only be read.
//!
//! Limits: for the routes that list, search, read, write, move and delete files. The places are those of
//! [`recode_core::home_folder`] and of the gate's list of guarded files. In any other project nothing is refused here.

use crate::{Shared, json_response};
use axum::http::StatusCode;
use axum::response::Response;
use recode_core::home_folder::is_kept;
use recode_gate::home_folder::{closed_files, forms};
use recode_gate::{GateError, GuardedSet};
use serde_json::json;
use std::path::{Path, PathBuf};

/// What a route is about to do with a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Read,
    Change,
}

/// The rules for one home folder.
pub(crate) struct HomeReach {
    /// As it is known, and with links followed.
    homes: Vec<PathBuf>,
    project: PathBuf,
    guarded: GuardedSet,
}

impl HomeReach {
    /// `None` when the open project is a project like any other.
    pub(crate) fn of(state: &Shared) -> Result<Option<Self>, GateError> {
        let (Some(_), Some(home)) = (state.wide(), state.home_folder()) else {
            return Ok(None);
        };
        let project = state.current_project();
        let guarded = closed_files(&project, &home, state.resolve_dirs().as_ref())?;
        Ok(Some(Self {
            homes: forms(&home),
            project,
            guarded,
        }))
    }

    /// Why the file `relative` of the project is not opened, in words for the person.
    pub(crate) fn refusal(&self, relative: &Path, act: Act) -> Option<&'static str> {
        let file = self.project.join(relative);
        // Of a new file the folder is what a link can lead elsewhere.
        let real = std::fs::canonicalize(&file).or_else(|_| {
            let (folder, name) = (file.parent(), file.file_name());
            let folder = std::fs::canonicalize(folder.unwrap_or(&self.project))?;
            Ok::<_, std::io::Error>(folder.join(name.unwrap_or_default()))
        });
        let forms = [Some(file), real.ok()];
        let forms = || forms.iter().flatten();
        if forms().any(|form| self.guarded.is_guarded(form)) {
            return Some(
                "This file may hold keys or decides what runs on this computer, so Recodeing does not open it.",
            );
        }
        let is_settings = |form: &PathBuf| self.homes.iter().any(|home| is_kept(form, home, true));
        (act == Act::Change && forms().any(is_settings)).then_some(
            "Programs on this computer run this file or read it as their settings, so it is not changed from your home folder. Open the folder it is in to change it.",
        )
    }
}

/// The answer to a request that would hand something of the open folder to others, when that is the person's home folder or
/// holds it.
pub(crate) fn refuse_to_share(state: &Shared, message: &str) -> Option<Response> {
    state.wide()?;
    let answer = json!({ "error": "home_folder", "message": message });
    Some(json_response(state, StatusCode::CONFLICT, answer))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn keys_stay_closed_and_settings_can_only_be_read_from_the_home_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap().join("ada");
        for folder in [".ssh", ".config/editor", "code/app"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        let state = |project: &Path| {
            let mut state = Arc::try_unwrap(crate::tests::test_state("demo", None))
                .unwrap_or_else(|_| panic!("unique"));
            state.project_dir = std::sync::RwLock::new(project.to_owned());
            state.home_override = Some(home.clone());
            state.dirs_override = Some(crate::tests::temp_dirs(&home.join("own")));
            state
        };
        assert!(
            HomeReach::of(&state(&home.join("code/app")))
                .unwrap()
                .is_none()
        );

        for (project, before) in [(home.as_path(), ""), (home.parent().unwrap(), "ada/")] {
            let reach = HomeReach::of(&state(project)).unwrap().unwrap();
            let refused = |file: &str| {
                let file = PathBuf::from(format!("{before}{file}"));
                [Act::Read, Act::Change].map(|act| reach.refusal(&file, act).is_some())
            };
            for file in [
                ".ssh/id_ed25519",
                ".zshrc",
                ".netrc",
                "own/data/secrets.json",
                "code/app/.env",
            ] {
                assert_eq!(refused(file), [true, true], "{file}");
            }
            for file in [
                ".config/editor/init.lua",
                ".vimrc",
                "Library/Preferences/a.plist",
            ] {
                assert_eq!(refused(file), [false, true], "{file}");
            }
            for file in ["notes.txt", "code/app/main.rs", "new/folder/a.txt"] {
                assert_eq!(refused(file), [false, false], "{file}");
            }
        }
    }
}
