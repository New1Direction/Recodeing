//! Mistakes the person reported about an agent's replies, in their own words.
//!
//! They are kept per project in Recodeing's data folder, never inside the project. A lesson
//! ([`crate::lessons`]) is what to do; a correction is what went wrong, before anybody knows why. So
//! nothing is concluded from one here. A model reads them only when the person types
//! `/investigate-mistakes`, and a panel shows them only when the person allows it.
//!
//! # Limits
//!
//! - A project is known by its path, so a project that is moved starts without corrections.
//! - Only the newest [`MAX_CORRECTIONS`] are kept.

use crate::state_file::{StateFile, StateFileError, Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_CORRECTIONS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Correction {
    pub id: String,
    /// What was wrong, as the person wrote it.
    pub note: String,
    /// How the reply began, so that it can be found again.
    #[serde(default)]
    pub reply: Option<String>,
    #[serde(default)]
    pub take_id: Option<String>,
    pub created_ms: u64,
}

/// What the page sends for a new one.
#[derive(Clone, Debug, Default)]
pub struct NewCorrection {
    pub note: String,
    pub reply: Option<String>,
    pub take_id: Option<String>,
}

/// One project's corrections, newest first.
#[derive(Clone, Debug)]
pub struct Corrections {
    file: StateFile,
}

impl Corrections {
    pub fn of_project(data_dir: &Path, project: &Path) -> Self {
        Self {
            file: StateFile::private(corrections_file(data_dir, project)),
        }
    }

    pub fn store(&self) -> Store {
        Store::of::<Vec<Correction>>("the corrections of this project", self.file.clone())
    }

    pub fn read(&self) -> Result<Vec<Correction>, StateFileError> {
        self.file.read()
    }

    /// Keeps one more and returns it.
    pub fn add(&self, new: NewCorrection) -> Result<Correction, StateFileError> {
        self.file.update(|held: &mut Vec<Correction>| {
            let created_ms = now_ms();
            let mut n = 0;
            let id = loop {
                let id = format!("cor_{created_ms}_{n}");
                if held.iter().all(|known| known.id != id) {
                    break id;
                }
                n += 1;
            };
            let added = Correction {
                id,
                note: new.note,
                reply: new.reply,
                take_id: new.take_id,
                created_ms,
            };
            held.insert(0, added.clone());
            held.truncate(MAX_CORRECTIONS);
            Ok(added)
        })
    }

    /// Forgets one. Returns those that are left.
    pub fn remove(&self, id: &str) -> Result<Vec<Correction>, StateFileError> {
        self.file.update(|held: &mut Vec<Correction>| {
            held.retain(|known| known.id != id);
            Ok(held.clone())
        })
    }
}

fn corrections_file(data_dir: &Path, project: &Path) -> PathBuf {
    let project = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_path_buf());
    let digest = Sha256::digest(project.as_os_str().as_encoded_bytes());
    let name = format!("{}.json", hex::encode(&digest[..12]));
    data_dir.join("corrections").join(name)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(text: &str) -> NewCorrection {
        NewCorrection {
            note: text.to_owned(),
            ..NewCorrection::default()
        }
    }

    #[test]
    fn they_are_kept_newest_first_by_project_and_can_be_forgotten() {
        let data = tempfile::tempdir().unwrap();
        let of = |project: &str| Corrections::of_project(data.path(), Path::new(project));
        let first = of("/a").add(note("it skipped the tests")).unwrap();
        let second = of("/a").add(note("it did so again")).unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(of("/a").read().unwrap(), [second.clone(), first.clone()]);
        assert_eq!(of("/b").read().unwrap(), []);
        assert_eq!(of("/a").remove(&second.id).unwrap(), [first]);
    }

    #[test]
    fn only_the_newest_are_kept() {
        let data = tempfile::tempdir().unwrap();
        let all = Corrections::of_project(data.path(), Path::new("/a"));
        let held: Vec<_> = (0..MAX_CORRECTIONS)
            .map(|n| Correction {
                id: format!("cor_0_{n}"),
                note: "old".into(),
                reply: None,
                take_id: None,
                created_ms: 0,
            })
            .collect();
        let fill = |list: &mut Vec<Correction>| {
            *list = held;
            Ok::<_, StateFileError>(())
        };
        all.file.update(fill).unwrap();
        all.add(note("new")).unwrap();
        let kept = all.read().unwrap();
        assert_eq!(kept.len(), MAX_CORRECTIONS);
        assert_eq!(kept[0].note, "new");
    }
}
