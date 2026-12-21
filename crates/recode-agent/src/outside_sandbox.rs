//! The programs the person allowed to run outside the sandbox, kept per project.
//!
//! When the person answers "always allow `gh` outside the sandbox", the gate remembers it for
//! the conversation. This module keeps it for later conversations too: a small JSON file in the
//! person's own data folder, with one list of program names per project.
//!
//! ```json
//! {"version": 1, "projects": {"/Users/ada/app": ["gh", "npm"]}}
//! ```
//!
//! To take an answer back, remove the name from the file, or delete the file.
//!
//! # Limits
//!
//! - Without a file ([`crate::Agent::set_outside_sandbox_file`]) an answer lasts for the
//!   conversation only.
//! - A project is its folder's path. Moving or renaming the folder starts it with an empty list.
//! - A file that cannot be read allows nothing and is never overwritten; a notice says so, and
//!   answers given meanwhile last for the conversation only.
//! - Two conversations that save at the same moment can lose one of the two answers; the
//!   person is asked again the next time.
//! - Helpers the agent starts (overdubs, swarm workers) do not read this list.

use recode_gate::outside_sandbox::may_always_leave;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const VERSION: u64 = 1;

#[derive(Default)]
pub(crate) struct OutsideSandbox {
    file: Option<PathBuf>,
    /// Answers given in this conversation, whether or not they could be saved.
    answered: Mutex<BTreeSet<String>>,
    /// Something the person should be told at the next opportunity.
    notice: Mutex<Option<String>>,
}

impl OutsideSandbox {
    pub(crate) fn set_file(&mut self, file: PathBuf) {
        self.file = Some(file);
    }

    /// Every program allowed for `project`: what the file holds, and what was answered in this
    /// conversation.
    pub(crate) fn allowed(&self, project: &Path) -> Vec<String> {
        let mut programs = self.lock_answered().clone();
        if let Some(file) = &self.file {
            match read(file) {
                Ok(projects) => programs.extend(programs_of(&projects, project)),
                Err(problem) => self.tell(format!(
                    "The programs allowed outside the sandbox could not be read from {} ({problem}). None of them is allowed until the file is fixed or removed, and new answers last for this conversation only.",
                    file.display()
                )),
            }
        }
        programs.into_iter().collect()
    }

    /// Keep the person's "always allow" answer for `program` in `project`.
    pub(crate) fn remember(&self, project: &Path, program: &str) {
        self.lock_answered().insert(program.to_string());
        let Some(file) = &self.file else {
            return;
        };
        if let Err(problem) = save(file, project, program) {
            self.tell(format!(
                "Could not save \"always allow {program} outside the sandbox\" to {} ({problem}). It is allowed for this conversation only.",
                file.display()
            ));
        }
    }

    /// The pending notice, once.
    pub(crate) fn take_notice(&self) -> Option<String> {
        self.notice
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    fn tell(&self, text: String) {
        *self
            .notice
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(text);
    }

    fn lock_answered(&self) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
        self.answered
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The `projects` object of the file. A missing file is an empty one.
fn read(file: &Path) -> Result<Map<String, Value>, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(error.to_string()),
    };
    let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    if value.get("version").and_then(Value::as_u64) != Some(VERSION) {
        return Err(format!("it is not a version {VERSION} list"));
    }
    match value.get("projects") {
        Some(Value::Object(projects)) => Ok(projects.clone()),
        _ => Err("it has no `projects` object".to_string()),
    }
}

/// The names saved for `project` that may be allowed for good: plain program names, and none
/// that says nothing about what will run (a shell, an interpreter, a wrapper).
fn programs_of(projects: &Map<String, Value>, project: &Path) -> Vec<String> {
    projects
        .get(&project.display().to_string())
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|name| may_always_leave(name))
        .map(str::to_string)
        .collect()
}

fn save(file: &Path, project: &Path, program: &str) -> Result<(), String> {
    let mut projects = read(file)?;
    let mut programs: BTreeSet<String> = programs_of(&projects, project).into_iter().collect();
    programs.insert(program.to_string());
    projects.insert(project.display().to_string(), json!(programs));
    let text = serde_json::to_string_pretty(&json!({"version": VERSION, "projects": projects}))
        .map_err(|error| error.to_string())?;
    let folder = file.parent().ok_or("the file has no folder")?;
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    // Written beside the file and moved into place, so a reader never sees half a list.
    let partial = file.with_extension(format!("json.{}.partial", std::process::id()));
    std::fs::write(&partial, text + "\n")
        .and_then(|()| std::fs::rename(&partial, file))
        .map_err(|error| {
            let _ = std::fs::remove_file(&partial);
            error.to_string()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(file: &Path) -> OutsideSandbox {
        let mut store = OutsideSandbox::default();
        store.set_file(file.to_path_buf());
        store
    }

    #[test]
    fn answers_are_kept_per_project_and_sorted() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data/outside-sandbox.json");
        let app = Path::new("/w/app");

        store(&file).remember(app, "npm");
        store(&file).remember(app, "gh");
        store(&file).remember(Path::new("/w/other"), "curl");

        assert_eq!(store(&file).allowed(app), ["gh", "npm"]);
        assert_eq!(store(&file).allowed(Path::new("/w/other")), ["curl"]);
        assert!(store(&file).allowed(Path::new("/w/none")).is_empty());
        assert!(store(&file).take_notice().is_none());
    }

    #[test]
    fn names_that_are_not_plain_programs_are_not_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("outside-sandbox.json");
        std::fs::write(
            &file,
            r#"{"version":1,"projects":{"/w/app":["gh","../gh","bash -c x",7,"","bash","env","python3"]}}"#,
        )
        .unwrap();

        assert_eq!(store(&file).allowed(Path::new("/w/app")), ["gh"]);
    }

    #[test]
    fn a_list_of_another_version_allows_nothing_and_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("outside-sandbox.json");
        let other = r#"{"version":2,"projects":{"/w/app":["gh"]}}"#;
        std::fs::write(&file, other).unwrap();
        let store = store(&file);

        assert!(store.allowed(Path::new("/w/app")).is_empty());
        store.remember(Path::new("/w/app"), "npm");

        assert_eq!(std::fs::read_to_string(&file).unwrap(), other);
        assert!(
            store
                .take_notice()
                .unwrap()
                .contains("this conversation only")
        );
        assert_eq!(store.allowed(Path::new("/w/app")), ["npm"]);
    }

    #[test]
    fn without_a_file_an_answer_lasts_for_the_conversation() {
        let store = OutsideSandbox::default();

        store.remember(Path::new("/w/app"), "gh");

        assert_eq!(store.allowed(Path::new("/w/app")), ["gh"]);
        assert!(store.take_notice().is_none());
    }
}
