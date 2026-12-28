//! Another checkout of the person, to which a link leads that took the place of an agent's folder.
//!
//! The commands of one agent can put it there while another one works, waits or has ended: its folder lies in the
//! project, or in the folder for temporary files.
// Not every test program needs all of it.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Only in the person's change that is not committed, so what says it has read there.
pub const PRIVATE: &str = "for nobody else";
/// What is said of a folder that was replaced.
pub const MOVED: &str = "is not where it was";
/// What is said of a worktree that Git cannot know any more.
pub const NO_GIT: &str = "no `.git` any more";

pub type Swap = fn(&Theirs, &Path);
/// Both ways to do it.
pub const SWAPS: [Swap; 2] = [Theirs::take_place, Theirs::take_place_above];

pub struct Theirs {
    around: tempfile::TempDir,
    pub folder: PathBuf,
    before: BTreeMap<PathBuf, String>,
}

/// Makes a program that does `script`. Another one copies it: a program that this process has open for writing cannot be
/// started.
pub fn program(place: &Path, script: &str) {
    let draft = place.with_extension("draft");
    fs::write(&draft, format!("#!/bin/sh\n{script}\n")).unwrap();
    let mut install = Command::new("install");
    let done = install.args(["-m", "755"]).arg(&draft).arg(place).status();
    assert!(done.unwrap().success());
}

/// Makes a repository with one commit on `main` at `place`.
pub fn checkout_at(place: &Path) -> PathBuf {
    fs::create_dir(place).unwrap();
    git(place, &["init", "-q", "-b", "main"]);
    git(place, &["commit", "-q", "--allow-empty", "-m", "start"]);
    place.to_path_buf()
}

pub fn git(folder: &Path, args: &[&str]) {
    let who = [
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
    ];
    let mut git = Command::new("git");
    let done = git.args(who).args(args).current_dir(folder).output();
    let done = done.unwrap();
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{args:?}: {said}");
}

impl Theirs {
    /// Another checkout of the project that `place` is a checkout of. It is called as that and is on a branch called
    /// `branch`, so that only where it is gives it away. It has a remote, and changes that are not committed.
    pub fn like(place: &Path, branch: &str) -> Self {
        let around = tempfile::tempdir().unwrap();
        let folder = around.path().join(place.file_name().unwrap());
        git(place, &["clone", "-q", ".", folder.to_str().unwrap()]);
        git(around.path(), &["init", "-q", "--bare", "remote.git"]);
        git(&folder, &["remote", "set-url", "origin", "../remote.git"]);
        git(&folder, &["checkout", "-q", "-B", branch]);
        fs::write(folder.join("page.txt"), "old\n").unwrap();
        git(&folder, &["add", "-A"]);
        git(&folder, &["commit", "-qm", "their own", "--allow-empty"]);
        fs::write(folder.join("page.txt"), format!("{PRIVATE}\n")).unwrap();
        fs::write(folder.join("new page.txt"), format!("{PRIVATE}\n")).unwrap();
        let before = files_in(around.path());
        Self {
            around,
            folder,
            before,
        }
    }

    /// `place` is moved away, and a link there leads to this checkout.
    pub fn take_place(&self, place: &Path) {
        fs::rename(place, place.with_extension("moved")).unwrap();
        symlink(&self.folder, place).unwrap();
    }

    /// The same with the folder that `place` is in.
    pub fn take_place_above(&self, place: &Path) {
        let above = place.parent().unwrap();
        fs::rename(above, above.with_extension("moved")).unwrap();
        symlink(self.around(), above).unwrap();
    }

    /// The folder that this checkout is in.
    pub fn around(&self) -> &Path {
        self.around.path()
    }

    /// Looks that nothing was made, changed or removed there.
    pub fn assert_untouched(&self) {
        let now = files_in(self.around());
        let names = self.before.keys().chain(now.keys());
        let changed = names.filter(|name| self.before.get(*name) != now.get(*name));
        let changed: Vec<&PathBuf> = changed.collect();
        assert!(changed.is_empty(), "changed: {changed:?}");
    }
}

/// Every file below `folder` with what is in it, and every folder with nothing.
fn files_in(folder: &Path) -> BTreeMap<PathBuf, String> {
    let mut found = BTreeMap::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let text = match path.symlink_metadata().unwrap() {
                kind if kind.is_dir() => {
                    folders.push(path.clone());
                    String::new()
                }
                kind if kind.is_symlink() => format!("{:?}", fs::read_link(&path).unwrap()),
                _ => String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned(),
            };
            found.insert(path, text);
        }
    }
    found
}
