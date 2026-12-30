//! What a Git checkout says about itself in its own files: the commit it is at, and its index, which lists the files
//! that Git takes for unchanged and the ids that it has for what is in them.
//!
//! It is read in this process, because a turn begins too often to wait for the program Git each time. Git is asked only
//! when its list has lost the ids of its folders, as `git add` leaves it, and there are too many files to be named one
//! by one ([`Checkout::cover`]).
//!
//! # Limits
//!
//! - Index versions 2, 3 and 4 are understood, which is all that Git has written so far. A split or a sparse index is
//!   not, and then there is no list. A branch that is kept in a reftable gives no commit.
//! - Nothing here is compared with Git's objects. An id can be of something that Git has thrown away since.
//! - A submodule is one entry of the list, whose own files are not in it.

use crate::workspace::nanos;
use recode_tape::checkout::git_command;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

/// Longer than the index of any project that somebody opens here.
const MOST_BYTES: u64 = 256 * 1024 * 1024;
/// A file that was written this shortly before the index can have been written again within the same tick of the clock.
/// In nanoseconds.
const TICK: i64 = 20_000_000;
const DEEPEST: usize = 1_000;
/// How many files are named one by one before Git is asked.
const FEW: usize = 200;

/// The checkout that a project is in.
pub struct Checkout {
    place: Place,
    /// The project's folder in it with a `/` at the end, or nothing when both are the same.
    pub within: String,
    /// The commit that is checked out. `None` before the first one, and when it cannot be told.
    pub commit: Option<String>,
    /// `None` when there is none yet or it is not understood.
    pub list: Option<List>,
    /// Which list that is.
    pub stamp: Option<Stamp>,
}

/// Tells one version of Git's index from another: the file, its length and when it was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp(u64, u64, i64, i64);

impl Checkout {
    /// The checkout that `project` is in. `None` when it is in no repository.
    pub fn open(project: &Path) -> Option<Self> {
        let place = Place::of(project)?;
        let within = project.strip_prefix(&place.top).ok()?.to_str()?;
        let within = match within {
            "" => String::new(),
            within => format!("{within}/"),
        };
        // Before the list, so that one that is written meanwhile counts as another one.
        let stamp = place.stamp();
        Some(Self {
            within,
            commit: place.commit(),
            list: place.list(),
            stamp,
            place,
        })
    }

    /// The folder with the `.git` in it.
    pub fn top(&self) -> &Path {
        &self.place.top
    }

    /// The commit that is checked out by now.
    pub fn commit_now(&self) -> Option<String> {
        self.place.commit()
    }

    /// Whether Git has written its list again.
    pub fn is_written_again(&self) -> bool {
        self.place.stamp() != self.stamp
    }

    /// The trees that have what is listed in the project. An empty repository is made in the folder `beside` when Git has
    /// to be asked.
    pub fn cover(&self, beside: &Path) -> Cover {
        let Some(list) = &self.list else {
            return Cover::default();
        };
        let mut trees = list.trees(&self.within);
        trees.sort();
        let cover = Cover {
            trees,
            differing: BTreeSet::new(),
        };
        let (mut entries, mut left) = (list.entries(), 0);
        while let Some(entry) = entries.next_entry() {
            let path = entry.path.strip_prefix(self.within.as_bytes());
            let path = path.and_then(|path| std::str::from_utf8(path).ok());
            left += usize::from(path.is_some_and(|path| !cover.has(path)));
        }
        if left <= FEW {
            return cover;
        }
        self.asked(beside, list).unwrap_or(cover)
    }

    /// What Git says to differ from the commit. It reads none of the project's settings, which can name programs.
    fn asked(&self, beside: &Path, list: &List) -> Option<Cover> {
        let commit = self.commit.as_deref()?;
        let empty = empty_repository(beside, list.ids).ok()?;
        let mut git = git_command();
        for (name, _) in std::env::vars_os() {
            let bytes = name.as_encoded_bytes();
            if bytes.starts_with(b"GIT_") && bytes != b"GIT_EXEC_PATH" {
                git.env_remove(name);
            }
        }
        git.arg("--git-dir")
            .arg(&empty)
            .args([
                "diff-index",
                "--cached",
                "--name-only",
                "-z",
                "--no-renames",
            ])
            .arg(commit)
            .arg("--")
            .args((!self.within.is_empty()).then_some(&self.within))
            .current_dir(&empty)
            .stdin(Stdio::null())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_INDEX_FILE", self.place.own.join("index"))
            .env("GIT_OBJECT_DIRECTORY", self.place.shared.join("objects"))
            .env("GIT_LITERAL_PATHSPECS", "1")
            .env("GIT_OPTIONAL_LOCKS", "0")
            // One that is not here is not fetched. Git before 2.45 does not know the first of these.
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "");
        let output = git.output().ok().filter(|output| output.status.success())?;
        let names = output.stdout.split(|byte| *byte == 0);
        let names = names.filter(|name| !name.is_empty());
        let names = names.filter_map(|name| name.strip_prefix(self.within.as_bytes()));
        let names = names.filter_map(|name| std::str::from_utf8(name).ok());
        let tree = match self.within.trim_end_matches('/') {
            "" => commit.to_owned(),
            within => format!("{commit}:{within}"),
        };
        Some(Cover {
            trees: vec![(String::new(), tree)],
            differing: names.map(str::to_owned).collect(),
        })
    }
}

/// A repository in `beside` that has nothing in it.
fn empty_repository(beside: &Path, ids: usize) -> io::Result<PathBuf> {
    let dir = beside.join("empty.git");
    if !dir.join("HEAD").exists() {
        fs::create_dir_all(dir.join("refs"))?;
        fs::create_dir_all(dir.join("objects"))?;
        let format = if ids == 32 { "sha256" } else { "sha1" };
        let settings = format!(
            "[core]\n\trepositoryformatversion = 1\n\tbare = true\n[extensions]\n\tobjectformat = {format}\n"
        );
        fs::write(dir.join("config"), settings)?;
        fs::write(dir.join("HEAD"), "ref: refs/heads/none\n")?;
    }
    Ok(dir)
}

/// Which of the listed files are as in a tree that Git has.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cover {
    /// Folders of the project with a `/` at the end, or nothing for all of it, each with what Git calls the tree. None
    /// is in another one.
    pub trees: Vec<(String, String)>,
    /// Files in those folders that are listed with something else.
    differing: BTreeSet<String>,
}

impl Cover {
    /// Whether the listed file `path` is as in one of the trees.
    pub fn has(&self, path: &str) -> bool {
        let up_to = self.trees.partition_point(|(folder, _)| &**folder <= path);
        let nearest = self.trees[..up_to].last();
        nearest.is_some_and(|(folder, _)| path.starts_with(&**folder))
            && !self.differing.contains(path)
    }
}

/// Where a repository keeps what is asked for here.
#[derive(Clone)]
struct Place {
    top: PathBuf,
    /// Of this checkout alone.
    own: PathBuf,
    /// Of all checkouts of the repository.
    shared: PathBuf,
}

impl Place {
    fn of(project: &Path) -> Option<Self> {
        project.ancestors().find_map(|top| {
            let git = top.join(".git");
            let about = fs::symlink_metadata(&git).ok()?;
            let own = if about.is_dir() {
                git
            } else if about.is_file() {
                let said = text(&git, 8192)?;
                top.join(said.strip_prefix("gitdir:")?.trim())
            } else {
                return None;
            };
            text(&own.join("HEAD"), 8192)?;
            let shared = text(&own.join("commondir"), 8192);
            let shared = shared.map_or_else(|| own.clone(), |to| own.join(to.trim()));
            Some(Self {
                top: top.to_path_buf(),
                own,
                shared,
            })
        })
    }

    fn commit(&self) -> Option<String> {
        let head = text(&self.own.join("HEAD"), 8192)?;
        let Some(branch) = head.strip_prefix("ref:") else {
            return id(&head);
        };
        let branch = branch.trim();
        let mut parts = Path::new(branch).components();
        // A name from the project must not lead out of the repository.
        if !branch.starts_with("refs/") || !parts.all(|part| matches!(part, Component::Normal(_))) {
            return None;
        }
        let mut loose = [&self.own, &self.shared].into_iter();
        let loose = loose.find_map(|dir| id(&text(&dir.join(branch), 8192)?));
        loose.or_else(|| {
            let packed = text(&self.shared.join("packed-refs"), MOST_BYTES)?;
            packed.lines().find_map(|line| {
                let (found, name) = line.split_once(' ')?;
                (name == branch).then(|| id(found))?
            })
        })
    }

    fn stamp(&self) -> Option<Stamp> {
        let about = fs::metadata(self.own.join("index")).ok()?;
        Some(Stamp(
            about.ino(),
            about.len(),
            about.mtime(),
            about.mtime_nsec(),
        ))
    }

    fn list(&self) -> Option<List> {
        let index = self.own.join("index");
        let about = fs::metadata(&index).ok()?;
        let bytes = bytes(&index, MOST_BYTES)?;
        let settings = text(&self.shared.join("config"), 1024 * 1024).unwrap_or_default();
        let is_sha256 = settings.lines().any(|line| {
            let line = line.to_ascii_lowercase();
            let setting = line.split_once('=');
            setting.is_some_and(|(name, to)| {
                name.trim() == "objectformat" && to.trim().trim_matches('"') == "sha256"
            })
        });
        List::read(
            bytes,
            if is_sha256 { 32 } else { 20 },
            about.modified().ok().and_then(nanos),
        )
    }
}

/// What is in the file at `path`, when it is a file and no longer than `most`.
fn bytes(path: &Path, most: u64) -> Option<Vec<u8>> {
    let about = fs::metadata(path).ok()?;
    if !about.is_file() || about.len() > most {
        return None;
    }
    fs::read(path).ok()
}

fn text(path: &Path, most: u64) -> Option<String> {
    String::from_utf8(bytes(path, most)?).ok()
}

/// The id in `text`, when there is nothing else in it.
fn id(text: &str) -> Option<String> {
    let id = text.trim();
    let is_id = matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_id.then(|| id.to_ascii_lowercase())
}

/// Git's index.
pub struct List {
    bytes: Vec<u8>,
    version: u32,
    count: u32,
    /// How long an id is.
    ids: usize,
    /// In nanoseconds since the Unix epoch.
    written: Option<i64>,
    /// The folders whose files are all in Git as they are listed, with the id of each, and those of which some are not.
    trees: Vec<(String, Option<String>)>,
}

/// One file in the list.
#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    /// From the top of the checkout.
    pub path: &'a [u8],
    /// 100644, 100755 for a program, 120000 for a link, 160000 for a submodule; all octal.
    pub mode: u32,
    pub id: &'a [u8],
    size: u32,
    modified: (u32, u32),
    /// When the list was written.
    written: Option<i64>,
    /// More than one line about a file that a merge could not decide.
    pub is_undecided: bool,
    /// The person has the file left out of the checkout.
    pub is_left_out: bool,
}

/// Goes through a [`List`].
pub struct Entries<'a> {
    list: &'a List,
    at: usize,
    left: u32,
    path: Vec<u8>,
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    let four = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(four.try_into().ok()?))
}

impl List {
    fn read(bytes: Vec<u8>, ids: usize, written: Option<i64>) -> Option<Self> {
        let version = number(&bytes, 4)?;
        if !bytes.starts_with(b"DIRC") || !(2..=4).contains(&version) {
            return None;
        }
        let mut list = Self {
            count: number(&bytes, 8)?,
            bytes,
            version,
            ids,
            written,
            trees: Vec::new(),
        };
        let mut entries = list.entries();
        while entries.next_entry().is_some() {}
        if entries.left > 0 {
            return None;
        }
        let (mut at, end) = (entries.at, list.bytes.len().checked_sub(ids)?);
        let mut trees = Vec::new();
        while at < end {
            let name = list.bytes.get(at..at + 4)?;
            let from = at + 8;
            let until = from.checked_add(number(&list.bytes, at + 4)? as usize)?;
            let said = list.bytes.get(from..until)?;
            match name {
                b"TREE" => trees = read_trees(said, ids)?,
                // Whoever does not know one with a small letter must not go on.
                _ if !name[0].is_ascii_uppercase() => return None,
                _ => {}
            }
            at = until;
        }
        list.trees = trees;
        Some(list)
    }

    /// All files in the list, in the order of the bytes of their names.
    pub fn entries(&self) -> Entries<'_> {
        Entries {
            list: self,
            at: 12,
            left: self.count,
            path: Vec::new(),
        }
    }

    /// The trees that have what the list has in the folder `within`: the folder of each from there on, and its id. As
    /// few as possible. A file that is in none of these folders is only in the list.
    fn trees(&self, within: &str) -> Vec<(String, String)> {
        let mut found: Vec<(String, String)> = Vec::new();
        for (folder, id) in &self.trees {
            let (Some(inner), Some(id)) = (folder.strip_prefix(within), id) else {
                continue;
            };
            // They come with each folder before what is in it.
            let is_covered = found
                .iter()
                .rev()
                .take(1)
                .any(|(up, _)| inner.starts_with(&**up));
            if !is_covered {
                found.push((inner.to_owned(), id.clone()));
            }
        }
        found
    }
}

impl Entry<'_> {
    pub fn is_link(&self) -> bool {
        self.mode == 0o120_000
    }

    pub fn is_submodule(&self) -> bool {
        self.mode == 0o160_000
    }

    /// Whether it is a program.
    pub fn runs(&self) -> bool {
        self.mode == 0o100_755
    }

    /// Whether a file with this length, written at `time` nanoseconds since the Unix epoch, is as it is listed. `None`
    /// when that does not tell without a look into it.
    pub fn compare(&self, size: u64, time: i64) -> Option<bool> {
        if self.size != size as u32 {
            // A length of nothing is also what Git writes when it is not sure.
            return (self.size != 0).then_some(false);
        }
        let (seconds, rest) = (
            time.div_euclid(1_000_000_000),
            time.rem_euclid(1_000_000_000),
        );
        if self.modified != (seconds as u32, rest as u32) {
            // Touched, copied, or listed by a program that counts in seconds.
            return None;
        }
        self.written
            .is_some_and(|written| time < written - TICK)
            .then_some(true)
    }
}

impl Entries<'_> {
    /// The next one. `None` at the end, or where the list is damaged: then there are some left.
    pub fn next_entry(&mut self) -> Option<Entry<'_>> {
        if self.left == 0 {
            return None;
        }
        let bytes = &self.list.bytes;
        let ids = self.list.ids;
        let from = self.at;
        let modified = (number(bytes, from + 8)?, number(bytes, from + 12)?);
        let (mode, size) = (number(bytes, from + 24)?, number(bytes, from + 36)?);
        let id = bytes.get(from + 40..from + 40 + ids)?;
        let mut at = from + 40 + ids;
        let flags = bytes.get(at..at + 2)?;
        let flags = u16::from_be_bytes([flags[0], flags[1]]);
        at += 2;
        let mut more = 0;
        if flags & 0x4000 != 0 {
            if self.list.version < 3 {
                return None;
            }
            let read = bytes.get(at..at + 2)?;
            more = u16::from_be_bytes([read[0], read[1]]);
            at += 2;
        }
        if self.list.version == 4 {
            // The name is told by the one before it: how much of its end to drop, and what comes instead.
            let mut byte = *bytes.get(at)?;
            at += 1;
            let mut drop = usize::from(byte & 0x7f);
            while byte & 0x80 != 0 {
                byte = *bytes.get(at)?;
                at += 1;
                drop = (drop.checked_add(1)?.checked_mul(128)?) + usize::from(byte & 0x7f);
            }
            self.path.truncate(self.path.len().checked_sub(drop)?);
        } else {
            self.path.clear();
        }
        let length = bytes.get(at..)?.iter().position(|byte| *byte == 0)?;
        self.path.extend_from_slice(&bytes[at..at + length]);
        at += length + 1;
        if self.list.version < 4 {
            // Filled up to a multiple of eight.
            at = from + (at - from).next_multiple_of(8);
        }
        self.at = at;
        self.left -= 1;
        Some(Entry {
            path: &self.path,
            mode,
            id,
            size,
            modified,
            written: self.list.written,
            is_undecided: flags & 0x3000 != 0,
            is_left_out: more & 0x4000 != 0,
        })
    }
}

/// The folders in a `TREE` part of the index, each before those in it, with a `/` at the end of every name but the
/// first, which is the top.
fn read_trees(said: &[u8], ids: usize) -> Option<Vec<(String, Option<String>)>> {
    let mut trees = Vec::new();
    // The folders that this one is in, and how many of theirs are still to come.
    let mut open: Vec<(String, u64)> = Vec::new();
    let mut at = 0;
    loop {
        let name = said.get(at..)?.split(|byte| *byte == 0).next()?;
        at += name.len() + 1;
        let line = said.get(at..)?.split(|byte| *byte == b'\n').next()?;
        at += line.len() + 1;
        let (files, folders) = std::str::from_utf8(line).ok()?.split_once(' ')?;
        let id = if files.starts_with('-') {
            None
        } else {
            let id = said.get(at..at + ids)?;
            at += ids;
            Some(hex::encode(id))
        };
        let up = open.last().map_or("", |(up, _)| up);
        let folder = match name {
            b"" => String::new(),
            name => format!("{up}{}/", String::from_utf8_lossy(name)),
        };
        trees.push((folder.clone(), id));
        open.push((folder, folders.parse().ok()?));
        while let Some((_, left)) = open.last_mut() {
            if *left > 0 {
                *left -= 1;
                break;
            }
            open.pop();
        }
        if open.is_empty() {
            return Some(trees);
        }
        if open.len() > DEEPEST {
            return None;
        }
    }
}

/// The id that Git gives a file with this in it, where ids are `ids` bytes long.
pub fn blob_id(content: &[u8], ids: usize) -> Vec<u8> {
    let head = format!("blob {}\0", content.len());
    if ids == 32 {
        return recode_ffi::sha256(&[head.as_bytes(), content].concat()).to_vec();
    }
    use sha1::Digest as _;
    let mut digest = sha1::Sha1::new();
    digest.update(head);
    digest.update(content);
    digest.finalize().to_vec()
}

#[cfg(test)]
pub(crate) mod tests;
