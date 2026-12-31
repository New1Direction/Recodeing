//! What a branch made, kept as a tree in the store.
//!
//! The folder is an agent's, and its `.git` can say anything. So Git looks at it with the store as its repository, and
//! with the files that the branch began with as the ones it knows.
//!
//! # Limits
//!
//! - New files are held within the limits of a snapshot. The others are named, and so is a repository that an agent made
//!   inside the folder.
//! - A file that cannot be read is named and not held. Then it looks deleted in a comparison.

use super::super::has_repository;
use super::super::snapshot::{
    self, Disk, SnapshotError, Store, ask_project, entries, first_line, git_path, joined, paths,
};
use super::compare::{Changed, is_test, listed};
use super::{Answer, Of, Side, cannot, keep, kept};
use recode_ext::folder_files;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// How many files are named.
const MOST_NAMED: usize = 20;
/// How many files that cannot be read are passed over, before something else is wrong.
const MOST_CLOSED: usize = 200;

/// What a branch changed.
#[derive(Debug, Default)]
pub(crate) struct End {
    /// How many files.
    pub changed: usize,
    /// How many lines, in the files that have some.
    pub added: u64,
    pub removed: u64,
    pub paths: Vec<PathBuf>,
    /// Files with tests among them.
    pub tests: Vec<PathBuf>,
    /// Files that are in the folder and not kept.
    pub missing: Vec<PathBuf>,
}

/// Keep what is in `folder`, where the branch `n` worked, but for the dependencies `along`.
pub(crate) async fn end(
    of: Of<'_>,
    n: u32,
    folder: &Path,
    along: &[PathBuf],
) -> Result<End, Answer> {
    let ended = async {
        let store = of.store().await?;
        let start = kept(&store, &of.name(Side::Start)).await?;
        let known = entries(&store, &start.tree, &[]).await?;
        let found = match has_repository(of.state, of.project) {
            true => with_git(&store, &start.tree, of.project, folder).await?,
            false => by_name(of, folder).await?,
        };
        let is_along = |path: &Path| along.iter().any(|folder| path.starts_with(folder));
        let new = found.into_iter();
        let new = new.filter(|path| !known.contains_key(path) && !is_along(path));
        let new: Vec<PathBuf> = new.collect();
        let mut disk = Disk::new(folder);
        let mut closed = BTreeSet::new();
        let (held, _) = disk.within_limits(new.clone(), &mut closed);
        let held: BTreeSet<PathBuf> = held.into_iter().map(|(path, _)| path).collect();
        let mut missing: Vec<PathBuf> = new
            .into_iter()
            .filter(|path| !held.contains(path))
            .collect();
        let mut known: Vec<PathBuf> = known.into_keys().collect();
        let mut held: Vec<PathBuf> = held.into_iter().collect();
        let saved = loop {
            match snapshot::save_found(&store, folder, &known, &held).await {
                Err(SnapshotError::Unreadable(path)) if missing.len() < MOST_CLOSED => {
                    known.retain(|other| *other != path);
                    held.retain(|other| *other != path);
                    missing.push(path);
                }
                done => break done?,
            }
        };
        let name = of.name(Side::Branch(n));
        keep(&store, &name, &saved.tree, &saved.modes, None).await?;
        let changed = listed(&store, &start.tree, &saved.tree).await?;
        Ok(summed_up(&changed, missing))
    };
    ended.await.map_err(cannot)
}

fn summed_up(changed: &[Changed], missing: Vec<PathBuf>) -> End {
    let paths = changed.iter().map(|file| &file.path);
    let tests = paths.clone().filter(|path| is_test(path));
    let sum = |of: fn(&Changed) -> Option<u64>| changed.iter().filter_map(of).sum();
    End {
        changed: changed.len(),
        added: sum(|file| file.added),
        removed: sum(|file| file.removed),
        paths: paths.take(MOST_NAMED).cloned().collect(),
        tests: tests.take(MOST_NAMED).cloned().collect(),
        missing: missing.into_iter().take(MOST_NAMED).collect(),
    }
}

/// The files in `folder` that are not in the tree `start` and that Git does not ignore, by the folder's own rules and by
/// those that the person has for the project and for everything.
async fn with_git(
    store: &Store,
    start: &str,
    project: &Path,
    folder: &Path,
) -> Result<Vec<PathBuf>, SnapshotError> {
    let aside = store.aside(folder)?;
    aside.git(&["read-tree", start]).await?;
    let mut rules = vec![git_path(project, "info/exclude").await?];
    rules.extend(everywhere(project).await);
    let rules = rules.iter().filter(|file| file.is_file());
    let rules = rules.filter_map(|file| Some(format!("--exclude-from={}", file.to_str()?)));
    let rules: Vec<String> = rules.collect();
    let mut list = vec!["ls-files", "-z", "--others", "--exclude-standard"];
    list.extend(rules.iter().map(String::as_str));
    let found = aside.git(&list).await;
    aside.forget_index()?;
    Ok(paths(&found?))
}

/// The file with what the person has Git ignore in every project.
async fn everywhere(project: &Path) -> Option<PathBuf> {
    let named = ["config", "--path", "--get", "core.excludesFile"];
    if let Ok(said) = ask_project(project, &named, Vec::new()).await {
        return Some(PathBuf::from(first_line(&said)));
    }
    let folder = |name: &str| std::env::var_os(name).filter(|folder| !folder.is_empty());
    let settings = folder("XDG_CONFIG_HOME").map(PathBuf::from);
    let settings = settings.or_else(|| Some(PathBuf::from(folder("HOME")?).join(".config")));
    Some(settings?.join("git/ignore"))
}

/// The files in `folder`, which is a copy of a project without a repository.
async fn by_name(of: Of<'_>, folder: &Path) -> Result<Vec<PathBuf>, SnapshotError> {
    let (folder, home) = (folder.to_path_buf(), of.state.home_folder());
    let listing = move || folder_files::list(&folder, home.as_deref());
    let found = tokio::task::spawn_blocking(listing).await;
    let found = found.map_err(|error| SnapshotError::Files(error.to_string()))??;
    Ok(found.files)
}

/// A tree with only the files `wanted` of another one, each by what Git calls its kind and its content.
pub(super) async fn tree_with<'a>(
    store: &Store,
    wanted: impl Iterator<Item = (&'a PathBuf, &'a (String, String))>,
) -> Result<String, SnapshotError> {
    let aside = store.aside(store.project())?;
    let mut told = Vec::new();
    for (path, (kind, id)) in wanted {
        told.extend_from_slice(format!("{kind} {id}\t").as_bytes());
        told.extend(joined(&[path]));
    }
    aside
        .git_with(&["update-index", "-z", "--index-info"], told)
        .await?;
    let tree = first_line(&aside.git(&["write-tree"]).await?);
    aside.forget_index()?;
    Ok(tree)
}
