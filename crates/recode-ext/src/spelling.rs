//! Two spellings of one name. Most disks of a Mac or of Windows do not tell `Readme.md` and `README.md` apart, nor `é` as
//! one character and as two. Both paths lead to the same file then.
//!
//! The name a file really has is the one its folder lists.
//!
//! # Limits
//!
//! - When two hard links are in one folder and a path is spelled like neither, the one counts that differs from it only in
//!   upper and lower case, or else the first by name.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The disk, and the file's number there.
type Number = (u64, u64);

/// What two paths to one file have in common, and two hard links as well. `None` when nothing is there.
#[cfg(unix)]
pub fn number(path: &Path) -> Option<Number> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

/// Not known here, so every name counts as one of its own.
#[cfg(not(unix))]
pub fn number(_: &Path) -> Option<Number> {
    None
}

/// The names in the folders below `root`, each folder read once.
pub struct Listed<'a> {
    root: &'a Path,
    /// By the folder as it is listed. Each name with the number of its file.
    folders: HashMap<PathBuf, BTreeMap<OsString, u64>>,
}

impl<'a> Listed<'a> {
    pub fn of(root: &'a Path) -> Self {
        Self {
            root,
            folders: HashMap::new(),
        }
    }

    /// Whether `path` is spelled as the folders on the way list it.
    pub fn has(&mut self, path: &Path) -> bool {
        self.name_of(path).is_some_and(|name| name == path)
    }

    /// How the folders on the way list what `path` leads to. `None` when nothing is there, or only behind a link.
    pub fn name_of(&mut self, path: &Path) -> Option<PathBuf> {
        let mut name = PathBuf::new();
        for part in path.components() {
            let Component::Normal(part) = part else {
                return None;
            };
            let listed = self.listed(&name, part)?;
            name.push(listed);
        }
        Some(name)
    }

    fn listed(&mut self, folder: &Path, part: &OsStr) -> Option<OsString> {
        let root = self.root;
        let names = self
            .folders
            .entry(folder.to_path_buf())
            .or_insert_with(|| names_in(root, folder));
        if names.contains_key(part) {
            return Some(part.to_owned());
        }
        let (_, number) = number(&root.join(folder).join(part))?;
        let lower = |name: &OsStr| name.to_string_lossy().to_lowercase();
        let same = names.iter().filter(|(_, of)| **of == number);
        let same = same.map(|(name, _)| name);
        same.min_by_key(|name| lower(name) != lower(part)).cloned()
    }

    /// Give what `to` leads to this very spelling, and the folders on the way too. The answer is how it was spelled before,
    /// or `None` when nothing had to be done.
    pub fn respell(&mut self, to: &Path) -> io::Result<Option<PathBuf>> {
        let Some(from) = self.name_of(to).filter(|from| from != to) else {
            return Ok(None);
        };
        respell(self.root, &from, to)?;
        self.note(&from, to);
        Ok(Some(from))
    }

    /// The first folder in which a name is another one now lists that one. What is below it is read again when it is asked for.
    fn note(&mut self, from: &Path, to: &Path) {
        let mut folder = PathBuf::new();
        for (old, new) in from.components().zip(to.components()) {
            if old != new {
                self.folders
                    .retain(|below, _| !below.starts_with(folder.join(old)));
                if let Some(names) = self.folders.get_mut(&folder)
                    && let Some(number) = names.remove(old.as_os_str())
                {
                    names.insert(new.as_os_str().to_owned(), number);
                }
                return;
            }
            folder.push(new);
        }
    }
}

/// Nothing for one that is a link.
fn names_in(root: &Path, folder: &Path) -> BTreeMap<OsString, u64> {
    let place = root.join(folder);
    let is_own = folder.as_os_str().is_empty()
        || fs::symlink_metadata(&place).is_ok_and(|meta| meta.is_dir());
    let entries = is_own.then(|| fs::read_dir(&place).ok()).flatten();
    let entries = entries.into_iter().flatten().flatten();
    entries
        .map(|entry| (entry.file_name(), number_of(&entry)))
        .collect()
}

#[cfg(unix)]
fn number_of(entry: &fs::DirEntry) -> u64 {
    std::os::unix::fs::DirEntryExt::ino(entry)
}

#[cfg(not(unix))]
fn number_of(_: &fs::DirEntry) -> u64 {
    0
}

/// Give what `from` leads to the spelling `to`, and the folders on the way too. Both lead to it already. When one of the
/// names cannot be changed, all stay as they were.
pub fn respell(root: &Path, from: &Path, to: &Path) -> io::Result<()> {
    let mut folder = root.to_path_buf();
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (from, to) in from.components().zip(to.components()) {
        let (old, new) = (folder.join(from), folder.join(to));
        if from != to {
            if let Err(error) = fs::rename(&old, &new) {
                for (old, new) in done.iter().rev() {
                    fs::rename(new, old)?;
                }
                return Err(error);
            }
            done.push((old, new.clone()));
        }
        folder = new;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const ONE: &str = "caf\u{e9}";
    const TWO: &str = "cafe\u{301}";

    /// A folder with `files`. `None` where the disk tells the spellings apart, as most of Linux do.
    fn folder(files: &[&str]) -> Option<tempfile::TempDir> {
        let dir = tempfile::tempdir().unwrap();
        for file in files {
            let place = dir.path().join(file);
            fs::create_dir_all(place.parent().unwrap()).unwrap();
            fs::write(place, file).unwrap();
        }
        let is_one = number(&dir.path().join(files[0].to_uppercase()));
        assert!(
            is_one.is_some() || cfg!(not(target_os = "macos")),
            "a Mac's disk"
        );
        is_one.map(|_| dir)
    }

    fn names(folder: &Path) -> Vec<String> {
        let names = names_in(folder, Path::new(""));
        let names = names.into_keys().map(|name| name.into_string().unwrap());
        names.collect()
    }

    #[test]
    fn a_file_has_the_name_that_its_folders_list() {
        let Some(dir) = folder(&["src/Read.me", ONE, "last"]) else {
            return;
        };
        let mut listed = Listed::of(dir.path());
        for (path, name) in [
            ("src/Read.me", Some("src/Read.me")),
            ("SRC/read.ME", Some("src/Read.me")),
            ("Src", Some("src")),
            (ONE, Some(ONE)),
            (TWO, Some(ONE)),
            ("src/last", None),
            ("SRC/last", None),
            ("last/Read.me", None),
            ("../last", None),
        ] {
            assert_eq!(listed.name_of(Path::new(path)), name.map(Into::into));
            assert_eq!(listed.has(Path::new(path)), name == Some(path), "{path}");
        }
    }

    #[test]
    fn two_hard_links_are_two_names() {
        let Some(dir) = folder(&["a", "b"]) else {
            return;
        };
        fs::remove_file(dir.path().join("b")).unwrap();
        fs::hard_link(dir.path().join("a"), dir.path().join("b")).unwrap();
        let mut listed = Listed::of(dir.path());
        for (path, name) in [("a", "a"), ("b", "b"), ("A", "a"), ("B", "b")] {
            let found = listed.name_of(Path::new(path));
            assert_eq!(found, Some(name.into()), "{path}");
        }
    }

    #[test]
    fn nothing_is_told_of_what_is_behind_a_link() {
        let Some(dir) = folder(&["src/Read.me"]) else {
            return;
        };
        symlink("src", dir.path().join("link")).unwrap();
        let mut listed = Listed::of(dir.path());
        assert_eq!(listed.name_of(Path::new("link/Read.me")), None);
        assert_eq!(listed.name_of(Path::new("Link")), Some("link".into()));
    }

    #[test]
    fn a_new_spelling_goes_for_the_folders_too_and_can_go_back() {
        let files = ["src/deep/a.txt", "src/deep/b.txt", "src/c.txt", ONE];
        let Some(dir) = folder(&files) else {
            return;
        };
        let mut listed = Listed::of(dir.path());
        // All is read before it changes.
        let known = files.iter().all(|file| listed.has(Path::new(file)));
        assert!(known);
        for (to, from) in [
            ("Src/Deep/A.txt", Some("src/deep/a.txt")),
            ("Src/Deep/B.txt", Some("Src/Deep/b.txt")),
            ("Src/c.txt", None),
            (TWO, Some(ONE)),
            ("gone", None),
        ] {
            let was = listed.respell(Path::new(to)).unwrap();
            assert_eq!(was, from.map(Into::into), "{to}");
            assert_eq!(listed.has(Path::new(to)), to != "gone", "{to}");
        }
        assert_eq!(names(dir.path()), ["Src", TWO]);
        assert_eq!(names(&dir.path().join("Src")), ["Deep", "c.txt"]);
        assert_eq!(names(&dir.path().join("Src/Deep")), ["A.txt", "B.txt"]);
        let (now, was) = (Path::new("Src/Deep/A.txt"), Path::new("src/deep/a.txt"));
        respell(dir.path(), now, was).unwrap();
        assert_eq!(names(&dir.path().join("src/deep")), ["B.txt", "a.txt"]);
        let text = fs::read_to_string(dir.path().join("src/deep/a.txt"));
        assert_eq!(text.unwrap(), "src/deep/a.txt");
    }

    #[test]
    fn a_name_that_cannot_be_changed_leaves_all_as_they_were() {
        let Some(dir) = folder(&["src/deep/a.txt"]) else {
            return;
        };
        // The outer folder can get its new name, the one in it or its file cannot.
        let deep = dir.path().join("src/deep");
        fs::set_permissions(&deep, fs::Permissions::from_mode(0o500)).unwrap();
        let mut listed = Listed::of(dir.path());
        let changed = listed.respell(Path::new("Src/Deep/A.txt"));
        fs::set_permissions(&deep, fs::Permissions::from_mode(0o700)).unwrap();
        if changed.is_err() {
            assert_eq!(names(dir.path()), ["src"]);
            assert_eq!(names(&dir.path().join("src")), ["deep"]);
            assert!(listed.has(Path::new("src/deep/a.txt")));
        } else {
            // Root may do everything.
            assert_eq!(names(&dir.path().join("Src/Deep")), ["A.txt"]);
        }
    }

    #[test]
    fn a_folder_that_has_its_old_name_again_is_read_again() {
        let Some(dir) = folder(&["src/a.txt"]) else {
            return;
        };
        let mut listed = Listed::of(dir.path());
        for (to, from) in [("Src/A.txt", "src/a.txt"), ("src", "Src")] {
            assert_eq!(
                listed.respell(Path::new(to)).unwrap(),
                Some(from.into()),
                "{to}"
            );
        }
        assert!(listed.has(Path::new("src/A.txt")));
        assert!(!listed.has(Path::new("src/a.txt")));
    }
}
