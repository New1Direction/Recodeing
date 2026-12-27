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
//! - Helpers the agent starts (overdubs, swarm workers) do not read this list.

use recode_ext::allowed_outside;
use recode_gate::outside_sandbox::may_always_leave;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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
            match allowed_outside::programs(file, project) {
                // Plain program names, and none that says nothing about what will run: a shell, an
                // interpreter, a wrapper.
                Ok(saved) => programs.extend(saved.into_iter().filter(|name| may_always_leave(name))),
                Err(problem) => self.tell(format!(
                    "The programs allowed outside the sandbox could not be read. {problem} None of them is allowed until the file is fixed or removed, and new answers last for this conversation only."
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
        if let Err(problem) = allowed_outside::add(file, project, program) {
            self.tell(format!(
                "Could not save \"always allow {program} outside the sandbox\". {problem} It is allowed for this conversation only."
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
