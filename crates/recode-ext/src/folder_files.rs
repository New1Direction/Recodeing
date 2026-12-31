//! The files of a folder that has no repository, for a copy of the whole folder: a checkpoint, or the copy that an agent
//! works in. A repository says which files belong to a project. Here the names do: folders that hold what a program can
//! make again are passed over, and what a `.gitignore` in the folder names. Nothing is read but names and sizes, and no
//! program is started.
//!
//! # Limits
//!
//! - At most [`MOST_FILES`] files and [`MOST_BYTES`] together. A folder with more has no list, and the error says which
//!   limit it is: a copy of a part would pass for the whole.
//! - A file over [`LARGEST_FILE`] is not on the list and does not count for the sum. Such files are named beside it.
//! - A link is on the list as a link. What it leads to is not looked at.
//! - Of a repository inside the folder the files are on the list, as they are now. Its history is not.

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::{Match, WalkBuilder};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const MOST_FILES: usize = 10_000;
pub const MOST_BYTES: u64 = 256 * 1024 * 1024;
pub const LARGEST_FILE: u64 = 8 * 1024 * 1024;
/// Of folders and files together, however few of them are on the list.
const MOST_NAMES: usize = 10 * MOST_FILES;

/// Names of folders that mostly hold what a program can make again.
pub const MADE_AGAIN: [&str; 22] = [
    ".cache",
    ".git",
    ".gradle",
    ".mypy_cache",
    ".next",
    ".nuxt",
    ".parcel-cache",
    ".pytest_cache",
    ".ruff_cache",
    ".terraform",
    ".tox",
    ".turbo",
    ".venv",
    "DerivedData",
    "Pods",
    "__pycache__",
    "bower_components",
    "coverage",
    "dist",
    "node_modules",
    "target",
    "venv",
];
/// Recodeing's own copies of the folder, below its `.recode`.
const OWN_COPIES: [&str; 2] = ["worktrees", "bakeoff"];

/// Which files there are, by their paths in the folder, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderFiles {
    pub files: Vec<PathBuf>,
    /// Files that are too large to be listed, in order.
    pub too_large: Vec<PathBuf>,
    /// Folders that cannot be read.
    pub closed: Vec<PathBuf>,
}

/// Why there is no list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FolderError {
    #[error("it has more than {MOST_FILES} files")]
    TooMany,
    #[error("its files have more than {} MB together", MOST_BYTES / (1024 * 1024))]
    TooLarge,
    #[error("it is your home folder, or your home folder is in it")]
    Home,
}

impl recode_core::Coded for FolderError {
    fn code(&self) -> &'static str {
        "folder_too_large"
    }
}

/// Lists the files of `folder`. `home` is the person's home folder: it is never looked through, nor is one that holds it.
pub fn list(folder: &Path, home: Option<&Path>) -> Result<FolderFiles, FolderError> {
    if crate::home_folder::wide(folder, home).is_some() {
        return Err(FolderError::Home);
    }
    let root = folder.to_path_buf();
    let mut walk = WalkBuilder::new(folder);
    walk.hidden(false)
        .parents(false)
        .git_global(false)
        .git_exclude(false)
        .require_git(false)
        .ignore(false)
        .follow_links(false)
        .filter_entry(move |entry| {
            let is_folder = entry.file_type().is_some_and(|kind| kind.is_dir());
            !is_folder || entry.depth() == 0 || !is_passed_over(&root, entry.path())
        });
    let mut found = FolderFiles::default();
    let mut bytes = 0_u64;
    for (count, entry) in walk.build().enumerate() {
        if count > MOST_NAMES {
            return Err(FolderError::TooMany);
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                found.closed.extend(closed(&error, folder));
                continue;
            }
        };
        let Some(kind) = entry.file_type().filter(|kind| !kind.is_dir()) else {
            continue;
        };
        let Ok(path) = entry.path().strip_prefix(folder) else {
            continue;
        };
        if kind.is_file() {
            // One that is gone by now is not on the list.
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.len() > LARGEST_FILE {
                found.too_large.push(path.to_path_buf());
                continue;
            }
            bytes += meta.len();
        } else if !kind.is_symlink() {
            continue;
        }
        if found.files.len() >= MOST_FILES {
            return Err(FolderError::TooMany);
        }
        if bytes > MOST_BYTES {
            return Err(FolderError::TooLarge);
        }
        found.files.push(path.to_path_buf());
    }
    found.files.sort();
    found.too_large.sort();
    Ok(found)
}

/// What the `.gitignore` files of a folder name when the folder is not on the disk, by the same rules as in [`list`].
#[derive(Default)]
pub struct Rules(HashMap<PathBuf, Gitignore>);

impl Rules {
    /// Adds the `.gitignore` with this `text` in `folder`. A line that cannot be understood counts for nothing.
    pub fn add(&mut self, folder: &Path, text: &str) {
        let mut rules = GitignoreBuilder::new(Path::new("/").join(folder));
        for line in text.trim_start_matches('\u{feff}').lines() {
            drop(rules.add_line(None, line));
        }
        if let Ok(rules) = rules.build() {
            self.0.insert(folder.to_path_buf(), rules);
        }
    }

    /// Whether they leave out `file`, or a folder that it is in.
    pub fn leave_out(&self, file: &Path) -> bool {
        let mut up = file.ancestors().skip(1);
        self.name(file, false) || up.any(|folder| self.name(folder, true))
    }

    /// The nearest file with rules that says something about `path` decides.
    fn name(&self, path: &Path, is_folder: bool) -> bool {
        let place = Path::new("/").join(path);
        let near = path.ancestors().skip(1);
        let mut near = near.filter_map(|folder| self.0.get(folder));
        near.find_map(|rules| match rules.matched(&place, is_folder) {
            Match::None => None,
            Match::Ignore(_) => Some(true),
            Match::Whitelist(_) => Some(false),
        })
        .unwrap_or(false)
    }
}

/// Whether the folder at `path` is one that is not copied.
fn is_passed_over(root: &Path, path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let own = path.strip_prefix(root.join(".recode"));
    MADE_AGAIN.contains(&&*name)
        || own.is_ok_and(|own| OWN_COPIES.iter().any(|copies| own == Path::new(copies)))
}

/// The folder that could not be read, by its path in `folder`. A rule file that cannot be understood is no folder.
fn closed(error: &ignore::Error, folder: &Path) -> Option<PathBuf> {
    match error {
        ignore::Error::WithPath { path, err } if err.is_io() => {
            Some(path.strip_prefix(folder).ok()?.to_path_buf())
        }
        ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => {
            closed(err, folder)
        }
        ignore::Error::Partial(errors) => errors.iter().find_map(|error| closed(error, folder)),
        _ => None,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn write(root: &Path, file: &str, size: usize) {
        let file = root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, vec![b'x'; size]).unwrap();
    }

    #[test]
    fn what_a_program_can_make_again_is_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for file in [
            "a.txt",
            ".hidden",
            "src/main.rs",
            "node_modules/x/index.js",
            "app/target/debug/x",
            ".venv/bin/python",
            ".recode/rules.md",
            ".recode/worktrees/w/a.txt",
            "inner/.git/HEAD",
            "inner/a.txt",
            "secret/skip.log",
        ] {
            write(root, file, 1);
        }
        write(root, "movie.bin", LARGEST_FILE as usize + 1);
        fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        std::os::unix::fs::symlink("/etc", root.join("link")).unwrap();
        let found = list(root, None).unwrap();
        let names: Vec<&str> = found
            .files
            .iter()
            .filter_map(|file| file.to_str())
            .collect();
        assert_eq!(
            names,
            [
                ".gitignore",
                ".hidden",
                ".recode/rules.md",
                "a.txt",
                "inner/a.txt",
                "link",
                "src/main.rs"
            ]
        );
        assert_eq!(found.too_large, [Path::new("movie.bin")]);
        assert!(found.closed.is_empty());
    }

    #[test]
    fn rules_say_the_same_about_names_as_about_files_that_are_there() {
        let dir = tempfile::tempdir().unwrap();
        let rules = [
            (
                "",
                "\u{feff}*.log\n!keep.log\n/top.txt\nout/\nsub/deep/*.x\n[\n# no.txt\n\\#yes.txt\n",
            ),
            ("sub", "!b.log\n*.tmp\ntop.txt\n/own/\n"),
            ("sub/deep", "!*.tmp\n*\n!.gitignore\n!c.x\n"),
            ("out", "!*\n"),
        ];
        let names = [
            "a.log",
            "keep.log",
            "top.txt",
            "no.txt",
            "#yes.txt",
            "out/a.txt",
            "sub/a.log",
            "sub/b.log",
            "sub/keep.log",
            "sub/a.tmp",
            "sub/top.txt",
            "sub/own/a.txt",
            "sub/out",
            "sub/deep/a.tmp",
            "sub/deep/b.txt",
            "sub/deep/c.x",
            "sub/deep/more/c.x",
            "own/a.txt",
            "with/out/b.txt",
            "with/a.log/b.txt",
            "caf\u{e9}/\u{e9}.log",
        ];
        for name in names {
            write(dir.path(), name, 1);
        }
        let mut told = Rules::default();
        for (folder, text) in rules {
            fs::write(dir.path().join(folder).join(".gitignore"), text).unwrap();
            told.add(Path::new(folder), text);
        }
        let own = rules.map(|(folder, _)| Path::new(folder).join(".gitignore"));
        let mut left: Vec<PathBuf> = names.map(PathBuf::from).into_iter().chain(own).collect();
        left.retain(|name| !told.leave_out(name));
        left.sort();
        assert_eq!(left, list(dir.path(), None).unwrap().files);
        assert!(left.len() > 8 && left.len() < names.len(), "{left:?}");
    }

    #[test]
    fn a_folder_over_a_limit_and_a_home_folder_have_no_list() {
        let dir = tempfile::tempdir().unwrap();
        for file in 0..=MOST_FILES {
            fs::File::create(dir.path().join(file.to_string())).unwrap();
        }
        assert_eq!(list(dir.path(), None), Err(FolderError::TooMany));

        let large = tempfile::tempdir().unwrap();
        for file in 0..=MOST_BYTES / LARGEST_FILE {
            // Without content on the disk.
            let file = fs::File::create(large.path().join(file.to_string())).unwrap();
            file.set_len(LARGEST_FILE).unwrap();
        }
        assert_eq!(list(large.path(), None), Err(FolderError::TooLarge));
        assert_eq!(
            list(large.path(), Some(large.path())),
            Err(FolderError::Home)
        );
    }

    #[test]
    fn a_folder_that_cannot_be_read_is_named() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "closed/a.txt", 1);
        let closed = dir.path().join("closed");
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let is_refused = fs::read_dir(&closed).is_err();
        let found = list(dir.path(), None).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
        if is_refused {
            assert_eq!(found.closed, [PathBuf::from("closed")]);
        }
    }
}
