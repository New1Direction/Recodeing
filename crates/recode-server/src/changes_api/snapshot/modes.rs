//! The permission bits of a checkpoint's files and folders. Git keeps only whether a file can be run.
//!
//! A checkpoint notes what most of its files have, then the others by name. So a project in which every
//! file is 0664 does not need a line for each. Folders are noted in the same way, on lines that begin with
//! a `d`: 1.31.0 and earlier pass over those. Those versions kept three digits, so four say that the bits
//! before them are known too.

use super::disk::can_be_run;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Stands for the files that are not named. No name is written like this: names are in hex.
const OTHERS: &str = "-";
const FOLDER: &str = "d";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::changes_api) struct Modes {
    named: BTreeMap<PathBuf, u32>,
    /// Of the files that are not named: those that cannot be run, and those that can.
    others: [Option<u32>; 2],
    folders: BTreeMap<PathBuf, u32>,
    other_folders: Option<u32>,
    /// Whether the bits before the usual nine are known as well.
    has_all_bits: bool,
}

/// The bits before the usual nine.
const SPECIAL: u32 = 0o7000;
/// How many digits a line has that says something about them.
const ALL_DIGITS: usize = 4;

impl Modes {
    pub(in crate::changes_api) fn of(
        files: impl Iterator<Item = (PathBuf, u32)>,
        folders: impl Iterator<Item = (PathBuf, u32)>,
    ) -> Self {
        Self {
            named: files.collect(),
            folders: folders.collect(),
            has_all_bits: true,
            ..Self::default()
        }
    }

    /// These, with other permission bits for some files.
    pub(in crate::changes_api) fn with(mut self, files: BTreeMap<PathBuf, u32>) -> Self {
        self.named.extend(files);
        self.has_all_bits = true;
        self
    }

    /// The permission bits of a folder, or `None` when nothing is known about it.
    pub(super) fn folder(&self, path: &Path) -> Option<u32> {
        self.folders.get(path).copied().or(self.other_folders)
    }

    /// The permission bits that the first of `known` has for `path`, which Git holds as `git_mode`. One that
    /// does not know all of them is completed by the next that does.
    pub(super) fn first_known(known: &[&Self], path: &Path, git_mode: &str) -> Option<u32> {
        let of = |modes: &&Self| modes.get(path, git_mode);
        let bits = known.iter().find_map(of)?;
        let all = known.iter().filter(|modes| modes.has_all_bits).find_map(of);
        Some(bits & !SPECIAL | all.unwrap_or(0) & SPECIAL)
    }

    /// The permission bits of `path`, which Git holds as `git_mode`.
    pub(super) fn get(&self, path: &Path, git_mode: &str) -> Option<u32> {
        let others = self.others[usize::from(git_mode == "100755")];
        self.named.get(path).copied().or(others)
    }

    /// One line for each file or kind of file: its permission bits and its name. A name can be any
    /// bytes, so it is in hex.
    pub fn note(&self) -> String {
        let kinds = [false, true].map(|run| {
            let of_kind = self
                .named
                .iter()
                .filter(move |(_, bits)| can_be_run(**bits) == run);
            lines("", of_kind)
        });
        kinds.concat() + &lines(FOLDER, self.folders.iter())
    }

    pub fn from_note(note: &str) -> Self {
        let mut modes = Self::default();
        for (bits, name) in note.lines().filter_map(|line| line.split_once(' ')) {
            let folder = bits.strip_prefix(FOLDER);
            modes.has_all_bits |= folder.is_none() && bits.len() >= ALL_DIGITS;
            let bits = u32::from_str_radix(folder.unwrap_or(bits), 8);
            let Ok(bits) = bits.map(|bits| bits & 0o7777) else {
                continue;
            };
            let name = match name {
                OTHERS => None,
                name => match hex::decode(name) {
                    Ok(name) => Some(super::path_of(&name)),
                    Err(_) => continue,
                },
            };
            match (folder, name) {
                (Some(_), Some(name)) => {
                    modes.folders.insert(name, bits);
                }
                (Some(_), None) => modes.other_folders = Some(bits),
                (None, Some(name)) => {
                    modes.named.insert(name, bits);
                }
                (None, None) => modes.others[usize::from(can_be_run(bits))] = Some(bits),
            }
        }
        modes
    }
}

/// What most of `all` have, then the others by name. Each line begins with `kind`.
fn lines<'a>(kind: &str, all: impl Iterator<Item = (&'a PathBuf, &'a u32)> + Clone) -> String {
    let usual = most_common(all.clone().map(|(_, bits)| *bits));
    let first = usual.map(|bits| format!("{kind}{bits:04o} {OTHERS}\n"));
    let named = all.filter(|(_, bits)| Some(**bits) != usual);
    let named = named.map(|(path, bits)| {
        let name = hex::encode(path.as_os_str().as_encoded_bytes());
        format!("{kind}{bits:04o} {name}\n")
    });
    first.into_iter().chain(named).collect()
}

fn most_common(all: impl Iterator<Item = u32>) -> Option<u32> {
    let mut counts: HashMap<u32, usize> = HashMap::new();
    for bits in all {
        *counts.entry(bits).or_default() += 1;
    }
    let most = counts
        .into_iter()
        .max_by_key(|(bits, count)| (*count, Reverse(*bits)));
    most.map(|(bits, _)| bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_gives_every_file_its_permission_bits_back() {
        let files = [
            ("a", 0o664),
            ("b", 0o664),
            ("odd \n name", 0o600),
            ("run", 0o775),
            ("shared", 0o644),
        ];
        let named = |(name, bits): &(&str, u32)| (name.into(), *bits);
        let modes = Modes::of(files.iter().map(named), std::iter::empty());
        let note = modes.note();
        assert_eq!(note.lines().count(), 4, "{note}");
        let read = Modes::from_note(&note);
        for (name, mode) in files {
            let git_mode = if name == "run" { "100755" } else { "100644" };
            assert_eq!(read.get(Path::new(name), git_mode), Some(mode), "{name}");
        }
    }

    #[test]
    fn a_note_gives_every_folder_its_permission_bits_back() {
        let folders = [
            ("a", 0o755),
            ("a/b", 0o2775),
            ("c", 0o755),
            ("private", 0o700),
        ];
        let named = folders.iter().map(|(name, bits)| (name.into(), *bits));
        let note = Modes::of([("run".into(), 0o700)].into_iter(), named).note();
        assert_eq!(
            note,
            "0700 -\nd0755 -\nd2775 612f62\nd0700 70726976617465\n"
        );
        let read = Modes::from_note(&note);
        for (name, bits) in folders {
            assert_eq!(read.folder(Path::new(name)), Some(bits), "{name}");
        }
        assert_eq!(read.get(Path::new("run"), "100755"), Some(0o700));
        assert_eq!(read.get(Path::new("private"), "100644"), None);
        assert_eq!(Modes::from_note("700 -\n").folder(Path::new("a")), None);
    }

    #[test]
    fn a_line_that_cannot_be_read_says_nothing() {
        let modes = Modes::from_note("\nnot a mode\n999 61\n600 xyz\n600 61\n");
        assert_eq!(modes.get(Path::new("a"), "100644"), Some(0o600));
        assert_eq!(modes.get(Path::new("b"), "100644"), None);
    }
}
