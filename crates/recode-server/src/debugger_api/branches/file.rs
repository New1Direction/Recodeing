//! The folder of a group, and `group.json` in it.
//!
//! | Name | What it is |
//! | --- | --- |
//! | `group.json` | The [`Group`], written as a whole at every change of a state |
//! | `group.before.json` | The same one change earlier, for when the other one is damaged |
//! | `lock` | Held by whoever works on the group, and by what looks after its agents |
//! | `start/<project>/` | The files that all branches begin with, while some may still start |
//! | `<n>/<project>/` | Where the branch with that number works |
//! | `<n>.check/<project>/` | What is kept of it, while that is checked |
//!
//! # Limits
//!
//! - When both files are damaged, only what can still be read at the beginning of one is known, and nothing of the
//!   branches. When that does not name the chat either, the group is not shown.

use super::group::{FORMAT, Group, GroupState};
use crate::atomic_file;
use serde::de::{Deserializer as _, MapAccess, Visitor};
use serde_json::{Map, Value, json};
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const FOLDER: &str = "branches";
const NOW: &str = "group.json";
const BEFORE: &str = "group.before.json";
const LOCK: &str = "lock";
/// In the name of a folder that is being deleted.
const GONE: &str = ".gone-";
/// How soon the lock is tried again.
const LOCK_RETRY: Duration = Duration::from_millis(25);
/// Somebody who only looks, or is about to end, holds it for a moment.
pub(super) const PATIENCE: Duration = Duration::from_secs(2);

/// Where the groups of all projects are.
pub(super) fn all(data: &Path) -> PathBuf {
    data.join(FOLDER)
}

/// The folder of the group `id`. `None` when that is no name of a group: it goes into a path.
pub(super) fn folder(data: &Path, id: &str) -> Option<PathBuf> {
    let is_plain =
        |letter: char| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '_';
    let is_id = id.starts_with("bg_") && id.len() <= 64 && id.chars().all(is_plain);
    is_id.then(|| all(data).join(id))
}

/// The ids of all groups there are.
pub(super) fn ids(data: &Path) -> Vec<String> {
    let folders = fs::read_dir(all(data)).into_iter().flatten().flatten();
    let names = folders.filter_map(|entry| entry.file_name().into_string().ok());
    names.filter(|name| folder(data, name).is_some()).collect()
}

/// Makes the folder of a new group, for the person alone.
pub(super) fn make(folder: &Path) -> io::Result<()> {
    if let Some(all) = folder.parent() {
        private(all, true)?;
        half_deleted(all).into_iter().for_each(discard);
    }
    private(folder, false)
}

/// What is in `folder` that a program which was ended half way did not get to delete.
pub(super) fn half_deleted(folder: &Path) -> Vec<PathBuf> {
    named(folder, |name| name.contains(GONE))
}

/// What is in the folder of a group and is only needed while that is at work.
pub(super) fn scraps(folder: &Path) -> Vec<PathBuf> {
    named(folder, |name| {
        name == "start" || name.ends_with(".check") || name.contains(GONE)
    })
}

fn named(folder: &Path, is_meant: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let there = fs::read_dir(folder).into_iter().flatten().flatten();
    let meant = there.filter(|entry| entry.file_name().to_str().is_some_and(&is_meant));
    meant.map(|entry| entry.path()).collect()
}

/// Whether nothing in `folder` changed after `since_ms`. Not when that cannot be seen. What is not there did not change.
pub(super) fn is_as_it_was(folder: &Path, since_ms: u64) -> bool {
    let looks = || -> io::Result<bool> {
        let mut left = vec![folder.to_path_buf()];
        while let Some(path) = left.pop() {
            let about = fs::symlink_metadata(&path)?;
            let changed_ms = about.ctime() * 1_000 + about.ctime_nsec() / 1_000_000;
            if u64::try_from(changed_ms).is_ok_and(|changed_ms| changed_ms > since_ms) {
                return Ok(false);
            }
            if about.is_dir() {
                for entry in fs::read_dir(&path)? {
                    left.push(entry?.path());
                }
            }
        }
        Ok(true)
    };
    !folder.exists() || looks().unwrap_or(false)
}

fn private(folder: &Path, may_be_there: bool) -> io::Result<()> {
    let mut make = DirBuilder::new();
    make.recursive(may_be_there);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(folder)
}

/// Holds the group for whoever works on it, until the file is closed. `None` when somebody else still does after
/// `patience`.
pub(super) fn hold(folder: &Path, patience: Duration) -> io::Result<Option<File>> {
    let mut open = OpenOptions::new();
    open.create(true).truncate(false).write(true).read(true);
    let file = open.open(folder.join(LOCK))?;
    let begun = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) if begun.elapsed() < patience => {
                std::thread::sleep(LOCK_RETRY);
            }
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
    }
}

/// Writes the group down. What was there before stays beside it.
pub(super) fn save(folder: &Path, group: &Group) -> io::Result<()> {
    let text = serde_json::to_vec_pretty(group)?;
    match fs::rename(folder.join(NOW), folder.join(BEFORE)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    atomic_file::create(&folder.join(NOW), &text)
}

/// The group in `folder`. `None` when there is none, or when nobody can say any more what it belongs to.
pub(super) fn read(folder: &Path) -> Option<Group> {
    let texts = [NOW, BEFORE].map(|name| fs::read(folder.join(name)).ok());
    let whole = |text: &Option<Vec<u8>>| parsed(text.as_deref()?);
    if let Some(group) = whole(&texts[0]) {
        return Some(group);
    }
    if let Some(mut group) = whole(&texts[1]) {
        // While it is written there is only the other one, which is no reason to say anything.
        if texts[0].is_some() {
            group.error = Some(
                "The file with these branches was damaged. This is how they were one step before."
                    .to_owned(),
            );
        }
        return Some(group);
    }
    texts.iter().flatten().find_map(|text| beginning(text))
}

fn parsed(text: &[u8]) -> Option<Group> {
    let group: Group = serde_json::from_slice(text).ok()?;
    (group.format == FORMAT).then_some(group)
}

/// What is left of a group whose file is damaged.
fn beginning(text: &[u8]) -> Option<Group> {
    let mut fields = Map::new();
    let mut from = serde_json::Deserializer::from_slice(text);
    // It ends with an error, as the file does.
    let _ = from.deserialize_map(Fields(&mut fields));
    fields.insert("branches".into(), json!([]));
    for (name, unknown) in [
        ("upto", Value::Null),
        ("check", Value::Null),
        ("is_exact", json!(false)),
        ("ceiling_micro_usd", json!(0)),
        ("at_once", json!(1)),
        ("made_ms", json!(0)),
        ("files", json!("then")),
    ] {
        fields.entry(name).or_insert(unknown);
    }
    fields.insert("state".into(), json!(GroupState::Failed));
    let said = "The file with these branches is damaged, so nothing more is known of them. Their chats are still there.";
    fields.insert("error".into(), json!(said));
    parsed(&serde_json::to_vec(&fields).ok()?)
}

/// Puts every field there that can be read.
struct Fields<'a>(&'a mut Map<String, Value>);

impl<'de> Visitor<'de> for Fields<'_> {
    type Value = ();

    fn expecting(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        to.write_str("a group of branches")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some((name, value)) = map.next_entry()? {
            self.0.insert(name, value);
        }
        Ok(())
    }
}

/// Every copy of the project in the folder of a group: what its branches begin with, work in and are checked in.
pub(super) fn copies(folder: &Path) -> Vec<PathBuf> {
    let folders = |of: &Path| -> Vec<PathBuf> {
        let entries = fs::read_dir(of).into_iter().flatten().flatten();
        entries
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect()
    };
    folders(folder)
        .iter()
        .flat_map(|own| folders(own))
        .collect()
}

/// Takes a folder away without anybody waiting for it: it gets another name at once and is gone a little later.
pub(super) fn discard(folder: PathBuf) {
    let Some(name) = folder.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let mut random = [0_u8; 6];
    // Without a name of its own it is deleted where it is.
    let name = name.split(GONE).next().unwrap_or(name);
    let aside = match getrandom::fill(&mut random) {
        Ok(()) => folder.with_file_name(format!("{name}{GONE}{}", hex::encode(random))),
        Err(_) => folder.clone(),
    };
    let gone = match fs::rename(&folder, &aside) {
        Ok(()) => aside,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(_) => folder,
    };
    let deleting = move || {
        if let Err(error) = delete(&gone) {
            tracing::warn!(%error, "the folder of a branch stays on the disk");
        }
    };
    // On a thread of its own: it can take long, and the end of the program need not wait for it.
    let thread = std::thread::Builder::new().name("branches".into());
    if let Err(error) = thread.spawn(deleting) {
        tracing::warn!(%error, "the folder of a branch stays on the disk");
    }
}

/// An agent can have made folders that it may not change itself.
fn delete(folder: &Path) -> io::Result<()> {
    let first = fs::remove_dir_all(folder);
    if first.is_ok() {
        return first;
    }
    open_up(folder);
    fs::remove_dir_all(folder)
}

#[cfg(unix)]
fn open_up(folder: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let Ok(found) = fs::symlink_metadata(folder) else {
        return;
    };
    if !found.is_dir() {
        return;
    }
    let _ = fs::set_permissions(folder, fs::Permissions::from_mode(0o700));
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        open_up(&entry.path());
    }
}

#[cfg(not(unix))]
fn open_up(_folder: &Path) {}
