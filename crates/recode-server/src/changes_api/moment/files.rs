//! Which files there were at a moment: those in the trees that the recording names, and over them the ones that it tells
//! one by one.
//!
//! # Limits
//!
//! - When Git has deleted a tree of the moment, the files in it are not known, so there is no list of all.
//! - Which files a sparse checkout leaves out is known as it is now, not as it was at that moment.

use super::super::snapshot::{Disk, Found, SnapshotError, ask_project, path_of};
use super::blocking;
use recode_debugger::checkout::Checkout;
use recode_debugger::index::{Moment, Part};
use recode_debugger::trace::Held;
use recode_tape::checkout::is_in_repository;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How many files Git is asked about in one go.
const AT_ONCE: usize = 500;

/// A folder that is known as a tree of Git: with a `/` at its end, or empty for the whole project.
pub(super) struct Tree {
    pub folder: String,
    /// `None` when Git does not have it any more.
    pub id: Option<String>,
}

/// The trees of `moment`, which can be told by a commit.
pub(super) async fn trees_of(project: &Path, moment: &Moment) -> Result<Vec<Tree>, SnapshotError> {
    if moment.trees.is_empty() || !is_in_repository(project) {
        let trees = moment.trees.iter().map(|(folder, _)| Tree {
            folder: folder.clone(),
            id: None,
        });
        return Ok(trees.collect());
    }
    let name = |tree: &String| match tree.contains(':') {
        true => format!("{tree}\n"),
        false => format!("{tree}^{{tree}}\n"),
    };
    let names: String = moment.trees.iter().map(|(_, tree)| name(tree)).collect();
    let check = "--batch-check=%(objectname) %(objecttype)";
    let said = ask_project(project, &["cat-file", check], names.into_bytes()).await?;
    let said = String::from_utf8_lossy(&said);
    let mut ids = said
        .lines()
        .map(|line| line.strip_suffix(" tree").map(str::to_owned));
    let trees = moment.trees.iter().map(|(folder, _)| Tree {
        folder: folder.clone(),
        id: ids.next().flatten(),
    });
    Ok(trees.collect())
}

/// What the trees of a moment have.
#[derive(Default)]
pub(super) struct Listed {
    pub files: BTreeMap<PathBuf, Part>,
    /// Repositories inside the project.
    others: Vec<PathBuf>,
}

/// The files of `trees`, or those of `only` that are in them. A tree that Git does not have any more has none.
pub(super) async fn listed(
    project: &Path,
    trees: &[Tree],
    only: Option<&[PathBuf]>,
) -> Result<Listed, SnapshotError> {
    let mut found = Listed::default();
    for Tree { folder, id } in trees {
        let Some(id) = id else { continue };
        let all = ["ls-tree", "--full-tree", "-z", id];
        let Some(only) = only else {
            let args = [&all[..], &["-r"]].concat();
            found.add(folder, &ask_project(project, &args, Vec::new()).await?)?;
            continue;
        };
        let inside = only
            .iter()
            .filter_map(|path| path.to_str()?.strip_prefix(&**folder));
        let inside: Vec<&str> = inside.collect();
        for some in inside.chunks(AT_ONCE) {
            let args = [&all[..], &["--"], some].concat();
            found.add(folder, &ask_project(project, &args, Vec::new()).await?)?;
        }
    }
    Ok(found)
}

impl Listed {
    /// Add what `git ls-tree` said of the tree in `folder`.
    fn add(&mut self, folder: &str, said: &[u8]) -> Result<(), SnapshotError> {
        for line in said
            .split(|byte| *byte == 0)
            .filter(|line| !line.is_empty())
        {
            // `<mode> <type> <id>`, a tab, then the path.
            let mut parts = line.splitn(2, |byte| *byte == b'\t');
            let what = String::from_utf8_lossy(parts.next().unwrap_or_default());
            let what: Vec<&str> = what.split(' ').collect();
            let (&[mode, kind, id], Some(name)) = (&what[..], parts.next()) else {
                return Err(SnapshotError::Failed("an unknown answer".to_owned()));
            };
            let path = path_of(&[folder.as_bytes(), name].concat());
            match (kind, u32::from_str_radix(mode, 8)) {
                ("blob", Ok(mode)) => {
                    let held = Held::Git(id.to_owned().into());
                    let mode = Some(mode);
                    self.files.insert(path, Part { held, mode });
                }
                // A folder has the place of a file that somebody asked for.
                ("tree", _) => {}
                _ => self.others.push(path),
            }
        }
        Ok(())
    }

    /// Take out the files that the person keeps out of the checkout.
    async fn without_left_out(mut self, project: &Path) -> Result<Self, SnapshotError> {
        let project = project.to_path_buf();
        blocking(move || {
            let checkout = Checkout::open(&project);
            let list = checkout.as_ref().and_then(|it| it.list.as_ref());
            let within = checkout.as_ref().map_or("", |it| &it.within);
            let mut entries = list.map(|list| list.entries());
            let mut disk = Disk::new(&project);
            while let Some(entry) = entries.as_mut().and_then(|entries| entries.next_entry()) {
                let Some(path) = entry.path.strip_prefix(within.as_bytes()) else {
                    continue;
                };
                let path = path_of(path);
                if entry.is_left_out && matches!(disk.file(&path), Found::Nothing) {
                    self.files.remove(&path);
                    self.others.push(path);
                }
            }
            Ok(self)
        })
        .await
    }
}

/// One file of a moment.
pub(super) struct Wanted {
    pub part: Part,
    /// Whether one of the trees that Git is told has a file here, and whether that is this one.
    pub is_listed: bool,
    pub is_same: bool,
}

/// The trees that Git has, each with its folder; what these have that is no file of the project; and the files.
type All = (
    Vec<(String, String)>,
    Vec<PathBuf>,
    BTreeMap<PathBuf, Wanted>,
);

/// Every file of the moment.
pub(super) async fn all_files(project: &Path, moment: &Moment) -> Result<All, SnapshotError> {
    let trees = trees_of(project, moment).await?;
    let found = listed(project, &trees, None).await?;
    let found = found.without_left_out(project).await?;
    let in_tree = |(path, part)| {
        let (is_listed, is_same) = (true, true);
        let wanted = Wanted {
            part,
            is_listed,
            is_same,
        };
        (path, wanted)
    };
    let mut files: BTreeMap<PathBuf, Wanted> = found.files.into_iter().map(in_tree).collect();
    for (path, part) in &moment.files {
        let path = PathBuf::from(path);
        let wanted = Wanted {
            part: part.clone(),
            is_listed: files.contains_key(&path),
            is_same: false,
        };
        files.insert(path, wanted);
    }
    let trees = trees
        .into_iter()
        .map(|Tree { folder, id }| Some((folder, id?)));
    let trees: Option<Vec<(String, String)>> = trees.collect();
    Ok((trees.ok_or(SnapshotError::Forgotten)?, found.others, files))
}

/// Those of the files `only` that were there or are told as gone.
pub(super) async fn some_files(
    project: &Path,
    moment: &Moment,
    only: &[PathBuf],
) -> Result<BTreeMap<PathBuf, Wanted>, SnapshotError> {
    let told = |path: &Path| moment.files.get(path.to_str()?).cloned();
    let open = only.iter().filter(|path| told(path).is_none());
    let open: Vec<PathBuf> = open.cloned().collect();
    let mut found = Listed::default();
    if !open.is_empty() {
        let trees = trees_of(project, moment).await?;
        let is_forgotten = |path: &PathBuf| {
            let mut forgotten = trees.iter().filter(|tree| tree.id.is_none());
            forgotten.any(|tree| path.starts_with(&tree.folder))
        };
        if open.iter().any(is_forgotten) {
            return Err(SnapshotError::Forgotten);
        }
        found = listed(project, &trees, Some(&open)).await?;
    }
    let wanted = |path: &PathBuf| {
        let part = told(path).or_else(|| found.files.remove(path))?;
        let (is_listed, is_same) = (false, false);
        let wanted = Wanted {
            part,
            is_listed,
            is_same,
        };
        Some((path.clone(), wanted))
    };
    Ok(only.iter().filter_map(wanted).collect())
}
