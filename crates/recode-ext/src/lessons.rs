//! What was learned about a project and checked: build flags, test commands, rules to keep.
//!
//! The agent records lessons with `record_lesson`, the person in the dashboard. Both go through here,
//! to one file per project in Recodeing's data folder, never inside the project.
//!
//! # Limits
//!
//! - A project is known by its path, so a project that is moved starts without lessons.
//! - Only the newest [`MAX_LESSONS`] lessons are kept.

use crate::state_file::{StateFile, StateFileError, Store};
use serde::{Deserialize, Serialize};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_LESSONS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLesson {
    pub id: String,
    pub topic: String,
    pub lesson: String,
    #[serde(default)]
    pub evidence: Option<String>,
    pub updated_unix: u64,
}

/// One project's lessons, newest first.
#[derive(Clone, Debug)]
pub struct Lessons {
    file: StateFile,
}

impl Lessons {
    pub fn of_project(data_dir: &Path, project: &Path) -> Self {
        Self {
            file: StateFile::private(lessons_file(data_dir, project)),
        }
    }

    pub fn store(&self) -> Store {
        Store::of::<Vec<ProjectLesson>>("the lessons of this project", self.file.clone())
    }

    pub fn read(&self) -> Result<Vec<ProjectLesson>, StateFileError> {
        self.file.read()
    }

    /// Adds a lesson, or replaces the one on the same topic. Returns all that are kept now.
    pub fn record(
        &self,
        topic: &str,
        lesson: &str,
        evidence: Option<String>,
    ) -> Result<Vec<ProjectLesson>, StateFileError> {
        self.file.update(|held: &mut Vec<ProjectLesson>| {
            let now = now_unix();
            let same_topic = |held: &&mut ProjectLesson| held.topic.eq_ignore_ascii_case(topic);
            if let Some(known) = held.iter_mut().find(same_topic) {
                lesson.clone_into(&mut known.lesson);
                known.evidence = evidence;
                known.updated_unix = now;
            } else {
                let new = ProjectLesson {
                    id: format!("lsn_{now}_{}", held.len() + 1),
                    topic: topic.to_owned(),
                    lesson: lesson.to_owned(),
                    evidence,
                    updated_unix: now,
                };
                held.insert(0, new);
                held.truncate(MAX_LESSONS);
            }
            Ok(held.clone())
        })
    }

    /// Forgets one lesson. Returns those that are left.
    pub fn remove(&self, id: &str) -> Result<Vec<ProjectLesson>, StateFileError> {
        self.file.update(|held: &mut Vec<ProjectLesson>| {
            held.retain(|lesson| lesson.id != id);
            Ok(held.clone())
        })
    }
}

fn lessons_file(data_dir: &Path, project: &Path) -> PathBuf {
    let project = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_path_buf());
    let mut hasher = DefaultHasher::new();
    project.to_string_lossy().hash(&mut hasher);
    let name = format!("{:016x}.json", hasher.finish());
    data_dir.join("lessons").join(name)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::Coded;
    use std::fs;

    fn place() -> (tempfile::TempDir, Lessons, PathBuf) {
        let data = tempfile::tempdir().unwrap();
        let project = Path::new("/no/such/project");
        let lessons = Lessons::of_project(data.path(), project);
        let file = lessons_file(data.path(), project);
        (data, lessons, file)
    }

    #[test]
    fn the_file_is_the_one_that_earlier_versions_wrote() {
        // The name comes from a hash of the standard library. If it ever changes, every project
        // would lose its lessons.
        let (data, lessons, file) = place();
        assert_eq!(file, data.path().join("lessons/c58cb881e0088641.json"));
        fs::create_dir(file.parent().unwrap()).unwrap();
        let old = r#"[{"id":"lsn_1_1","topic":"build","lesson":"Use --locked.","updated_unix":1}]"#;
        fs::write(&file, old).unwrap();
        assert_eq!(lessons.read().unwrap()[0].lesson, "Use --locked.");
    }

    #[test]
    fn a_topic_is_kept_once_and_the_newest_comes_first() {
        let (_data, lessons, _) = place();
        lessons.record("build", "Use --locked.", None).unwrap();
        lessons.record("test", "Use nextest.", None).unwrap();
        let proof = Some("cargo build".to_owned());
        let held = lessons
            .record("Build", "Use --release.", proof.clone())
            .unwrap();
        let texts: Vec<&str> = held.iter().map(|held| held.lesson.as_str()).collect();
        assert_eq!(texts, ["Use nextest.", "Use --release."]);
        assert_eq!(held[1].evidence, proof);
        let left = lessons.remove(&held[0].id).unwrap();
        assert_eq!(left, lessons.read().unwrap());
        assert_eq!(left.len(), 1);
    }

    #[test]
    fn a_damaged_file_is_reported_and_never_written_over() {
        let (_data, lessons, file) = place();
        lessons.record("build", "Use --locked.", None).unwrap();
        let edited = fs::read_to_string(&file).unwrap().replace("}\n]", "},\n]");
        fs::write(&file, &edited).unwrap();
        for refusal in [
            lessons.read().unwrap_err(),
            lessons.record("test", "Use nextest.", None).unwrap_err(),
            lessons.remove("lsn_1_1").unwrap_err(),
        ] {
            assert_eq!(refusal.code(), "state_file_damaged");
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    }

    #[test]
    fn lessons_recorded_at_once_are_all_kept() {
        let (_data, lessons, _) = place();
        std::thread::scope(|scope| {
            for writer in 0..MAX_LESSONS {
                let lessons = &lessons;
                scope.spawn(move || lessons.record(&format!("topic {writer}"), "x", None));
            }
        });
        assert_eq!(lessons.read().unwrap().len(), MAX_LESSONS);
    }
}
