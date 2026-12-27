//! A repository with a remote, and what a check says about it.
#![allow(dead_code, reason = "each test uses some of it")]

use recode_core::Coded;
use recode_tape::outgoing::{Checked, OutgoingError, check};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A repository with one commit, and a bare one beside it that is its `origin` and has that commit.
pub struct Repo {
    pub top: tempfile::TempDir,
    pub work: PathBuf,
}

impl Repo {
    pub fn new() -> Self {
        let top = tempfile::tempdir().unwrap();
        let work = top.path().join("work");
        fs::create_dir(&work).unwrap();
        let repo = Self { top, work };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "t"]);
        repo.git(&["config", "user.email", "t@example.invalid"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo.remote("origin");
        repo.write("README.md", "hello\n");
        repo.commit("first");
        repo.git(&["push", "-q", "-u", "origin", "main"]);
        repo
    }

    pub fn remote(&self, name: &str) {
        let bare = self.top.path().join(format!("{name}.git"));
        let bare = bare.to_str().unwrap();
        self.git(&["init", "-q", "--bare", bare]);
        self.git(&["remote", "add", name, bare]);
    }

    pub fn git(&self, args: &[&str]) -> String {
        git(&self.work, args)
    }

    pub fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        let path = self.work.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    pub fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    pub fn check(&self) -> Result<Checked, OutgoingError> {
        check(&self.work, "HEAD", "origin")
    }
}

pub fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(folder)
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?}: {error}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub fn key() -> String {
    format!("sk-ant-api03-{}", "A".repeat(48))
}

pub fn setting() -> String {
    format!("export const K = '{}';\n", key())
}

/// What was found, one line for each place.
#[track_caller]
pub fn found(result: Result<Checked, OutgoingError>) -> Vec<String> {
    let error = result.unwrap_err();
    assert_eq!(error.code(), "outgoing_credential", "{error}");
    assert!(!error.to_string().contains(&key()), "{error}");
    match error {
        OutgoingError::Credential { places, .. } => places,
        other => panic!("{other}"),
    }
}

/// Nothing was found, and it may be pushed.
#[track_caller]
pub fn passes(result: Result<Checked, OutgoingError>) {
    drop(result.unwrap());
}

/// The line for a place with one kind of credential.
pub fn pattern(place: &str) -> String {
    format!("{place}: 1 credential pattern(s) detected")
}

#[track_caller]
pub fn not_checked(result: Result<Checked, OutgoingError>) -> String {
    let error = result.unwrap_err();
    assert_eq!(error.code(), "outgoing_not_checked", "{error}");
    error.to_string()
}
