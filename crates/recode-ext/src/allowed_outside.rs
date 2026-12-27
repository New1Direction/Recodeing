//! The file with the programs that a person always allows outside the sandbox, one list for each project:
//!
//! ```json
//! {"version": 1, "projects": {"/Users/ada/app": ["gh", "npm"]}}
//! ```
//!
//! It only keeps names. Which of them may really be allowed for good is the gate's to say, each time.
//!
//! # Limits
//!
//! - A project is its folder's path. Moving or renaming the folder starts it with an empty list.
//! - A file that is damaged or of another version is an error, and is left as it is.

use crate::state_file::{StateFile, StateFileError, Store};
use recode_core::Coded;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::Path;

const VERSION: u64 = 1;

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
    fn check(&self, file: &Path) -> Result<(), AllowedError> {
        if self.version == VERSION {
            return Ok(());
        }
        Err(AllowedError::Version(file.display().to_string()))
    }

    fn of(&self, project: &Path) -> Vec<Value> {
        let names = self.projects.get(&project.display().to_string());
        names.and_then(Value::as_array).cloned().unwrap_or_default()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AllowedError {
    #[error(transparent)]
    File(#[from] StateFileError),
    #[error("`{0}` is not a version {VERSION} list. It was left as it is.")]
    Version(String),
}

impl Coded for AllowedError {
    fn code(&self) -> &'static str {
        match self {
            Self::File(error) => error.code(),
            Self::Version(_) => "allowed_outside_version",
        }
    }
}

/// The names saved for `project`. A missing file has none.
pub fn programs(file: &Path, project: &Path) -> Result<Vec<String>, AllowedError> {
    let saved: Saved = StateFile::private(file).read()?;
    saved.check(file)?;
    let names = saved.of(project).into_iter();
    Ok(names
        .filter_map(|name| name.as_str().map(str::to_owned))
        .collect())
}

/// Adds `program` to the list of `project`.
pub fn add(file: &Path, project: &Path, program: &str) -> Result<(), AllowedError> {
    StateFile::private(file).update(|saved: &mut Saved| {
        saved.check(file)?;
        let mut names = saved.of(project);
        if !names.iter().any(|name| name == program) {
            names.push(program.into());
            names.sort_by(|one, other| one.as_str().cmp(&other.as_str()));
        }
        let project = project.display().to_string();
        saved.projects.insert(project, names.into());
        Ok(())
    })
}

/// The file, for the list of damaged ones.
pub fn store(file: &Path) -> Store {
    let what = "the programs allowed outside the sandbox";
    Store::of::<Saved>(what, StateFile::private(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_added_at_the_same_moment_are_all_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data/outside-sandbox.json");
        let app = Path::new("/w/app");
        let names: Vec<String> = (0..24).map(|number| format!("tool{number:02}")).collect();
        let start = std::sync::Barrier::new(names.len());

        std::thread::scope(|scope| {
            for name in &names {
                scope.spawn(|| {
                    start.wait();
                    add(&file, app, name).unwrap();
                });
            }
        });
        add(&file, app, "tool00").unwrap();

        assert_eq!(programs(&file, app).unwrap(), names);
        assert!(programs(&file, Path::new("/w/other")).unwrap().is_empty());
    }

    #[test]
    fn a_list_that_is_damaged_or_of_another_version_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("outside-sandbox.json");
        let app = Path::new("/w/app");
        for held in ["{\"version\": 1, ", "{\"version\": 2, \"projects\": {}}"] {
            std::fs::write(&file, held).unwrap();

            let errors = [
                programs(&file, app).unwrap_err(),
                add(&file, app, "gh").unwrap_err(),
            ];

            for error in errors {
                assert!(
                    error.to_string().contains("outside-sandbox.json"),
                    "{error}"
                );
            }
            assert_eq!(std::fs::read_to_string(&file).unwrap(), held);
        }

        std::fs::write(&file, "{\"version\": 1, ").unwrap();
        assert!(store(&file).set_aside().unwrap().is_some());
        add(&file, app, "gh").unwrap();
        assert_eq!(programs(&file, app).unwrap(), ["gh"]);
    }
}
