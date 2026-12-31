//! The files of a folder, for a person to choose from or to search in.
//!
//! The folder is looked through one level after the other, so the files near its top are there even when it holds more
//! than is listed. What a tool made and can make again is left out: folders that `.gitignore` or `.ignore` name, a few
//! that are known by name, and those with a `CACHEDIR.TAG`. An ignored file in a folder that is listed, such as `.env`,
//! is there and marked.
//!
//! # Limits
//! At most `most` files and `time` of looking, checked between entries: one slow call of the file system can take
//! longer. `cut` says that there was more. Links are neither followed nor listed. The folder can change meanwhile.

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Folders that are never looked into: the stores of version control, and what is installed or built.
const SKIPPED: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".jj",
    "node_modules",
    "__pycache__",
    ".venv",
    ".next",
];
/// The files that name what to leave out. The later one decides.
const RULES: [&str; 2] = [".gitignore", ".ignore"];
/// The file with which a tool says that a folder is a cache (<https://bford.info/cachedir/>), as cargo's `target` has.
const CACHE_TAG: &str = "CACHEDIR.TAG";

/// How far to look.
#[derive(Clone, Copy, Debug)]
pub struct FilesWanted {
    /// The most files to list.
    pub most: usize,
    /// The longest time to look.
    pub time: Duration,
    /// Only the files directly in the folder.
    pub top_only: bool,
}

impl Default for FilesWanted {
    fn default() -> Self {
        Self {
            most: 20_000,
            time: Duration::from_secs(3),
            top_only: false,
        }
    }
}

/// One file of a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectFile {
    /// Its path from the folder, with `/` between the parts.
    pub path: String,
    pub size: u64,
    /// `.gitignore` or `.ignore` names it.
    pub ignored: bool,
}

/// The files of a folder, by their path.
#[derive(Clone, Debug, Default)]
pub struct ProjectFiles {
    pub files: Vec<ProjectFile>,
    /// There are more than these, or it took too long to know.
    pub cut: bool,
}

/// The files in `root`, as far as `wanted` says. A folder that cannot be read counts as one without files.
#[must_use]
pub fn project_files(root: &Path, wanted: FilesWanted) -> ProjectFiles {
    let start = Instant::now();
    let is_late = || start.elapsed() >= wanted.time;
    let mut found = ProjectFiles::default();
    let mut folders = VecDeque::from([(root.to_path_buf(), rules_around(root))]);
    'folders: while let Some((folder, around)) = folders.pop_front() {
        if is_late() {
            found.cut = true;
            break;
        }
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        let mut entries: Vec<_> = entries
            .flatten()
            .map(|entry| (entry.file_name(), entry))
            .collect();
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        if folder != root && entries.iter().any(|(name, _)| name == CACHE_TAG) {
            continue;
        }
        let rules = with_rules_of(&folder, around);
        for (count, (name, entry)) in entries.iter().enumerate() {
            if count % 256 == 255 && is_late() {
                found.cut = true;
                break 'folders;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                let is_skipped = wanted.top_only || SKIPPED.iter().any(|skipped| name == skipped);
                if !is_skipped && !is_ignored(rules.as_ref(), &path, true) {
                    folders.push_back((path, rules.clone()));
                }
            } else if kind.is_file()
                && let Ok(inside) = path.strip_prefix(root)
            {
                if found.files.len() == wanted.most {
                    found.cut = true;
                    break 'folders;
                }
                found.files.push(ProjectFile {
                    path: inside.to_string_lossy().replace('\\', "/"),
                    size: entry.metadata().map_or(0, |about| about.len()),
                    ignored: is_ignored(rules.as_ref(), &path, false),
                });
            }
        }
    }
    found
        .files
        .sort_by(|left, right| left.path.cmp(&right.path));
    found
}

/// What the files of one folder say to leave out, and those of the folders around it.
struct Rules {
    own: Gitignore,
    around: Option<Arc<Rules>>,
}

fn with_rules_of(folder: &Path, around: Option<Arc<Rules>>) -> Option<Arc<Rules>> {
    let mut own = GitignoreBuilder::new(folder);
    let mut has_rules = false;
    for name in RULES {
        let file = folder.join(name);
        // A link can lead anywhere, and reading a pipe would wait.
        if std::fs::symlink_metadata(&file).is_ok_and(|about| about.is_file()) {
            // A line that is not a pattern says nothing, as with git.
            let _ = own.add(&file);
            has_rules = true;
        }
    }
    match own.build() {
        Ok(own) if has_rules => Some(Arc::new(Rules { own, around })),
        _ => around,
    }
}

/// What the repository around `root` says to leave out. Nothing when it leaves out `root` itself: then the person
/// opened something that the repository is not about, and wants to see what is in it.
fn rules_around(root: &Path) -> Option<Arc<Rules>> {
    let top = root
        .ancestors()
        .position(|folder| folder.join(".git").exists())?;
    let way: Vec<&Path> = root.ancestors().take(top + 1).collect();
    let mut rules = None;
    for folder in way.into_iter().rev() {
        if is_ignored(rules.as_ref(), folder, true) {
            return None;
        }
        if folder != root {
            rules = with_rules_of(folder, rules);
        }
    }
    rules
}

/// The innermost folder that says something about `path` decides.
fn is_ignored(mut rules: Option<&Arc<Rules>>, path: &Path, is_folder: bool) -> bool {
    while let Some(here) = rules {
        match here.own.matched(path, is_folder) {
            Match::Ignore(_) => return true,
            Match::Whitelist(_) => return false,
            Match::None => rules = here.around.as_ref(),
        }
    }
    false
}

#[cfg(test)]
#[path = "project_files_tests.rs"]
mod tests;
