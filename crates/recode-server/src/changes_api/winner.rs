//! Bringing what one variant of a bake-off changed into the project, and nothing else.
//!
//! The variant is compared with the commit that the bake-off started from, which has the uncommitted
//! changes of that moment. A file that is no longer in the project as it was then holds somebody's later
//! work, so it is not replaced or deleted unless the person said so for this very state of it. A checkpoint of
//! the project is made first, with every file that changes, and then it goes as a rewind does ([`carry_out`]).
//!
//! # Limits
//!
//! - What Git ignores where the variant is, such as what a build made, is not taken over. Neither is a new
//!   file in `node_modules` or `target`, anything in `.recode`, or a repository inside the project. The
//!   answer names them.
//! - A variant that was never committed and lost files because the system cleaned its folder looks as if it
//!   had deleted them. The checkpoint has them.
//! - What is staged in the project stays as it is.

use super::checkpoints::{self, Going, WithoutATurn, carry_out, failed, refusal};
pub(crate) use super::checkpoints::{Answer, to_the_end};
use super::snapshot::{self, MOST_NAMES, SnapshotError, Store, is_same_file, names};
use crate::{Shared, folder_copies, project_git, worktree_list};
use axum::http::StatusCode;
use recode_tape::checkout::Checkout;
use recode_tape::redact::redact_string;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const FAILED: &str = "apply_failed";
const KEEPING: WithoutATurn = WithoutATurn {
    doing: "applying a bake-off",
    before: "keeping a variant",
};

/// The variant to keep.
pub(crate) struct Winner<'a> {
    /// The project that the bake-off is of.
    pub project: &'a Path,
    /// Where the variant is.
    pub folder: &'a Path,
    /// The commit that the bake-off started from.
    pub base: &'a str,
    pub name: &'a str,
    /// The answer that named what the person changed too, when that may be replaced.
    pub anyway: Option<&'a str>,
}

/// Whether the folders are one and the same.
pub(crate) fn is_same_folder(one: &Path, other: &Path) -> bool {
    let (one, other) = (one.canonicalize(), other.canonicalize());
    one.is_ok_and(|one| other.is_ok_and(|other| one == other))
}

/// What Git has by one name: its kind and whether it can be run, and its content.
type Version = (String, String);

/// A file that two trees have in different versions. `None` where one does not have it.
#[derive(Debug)]
struct Different {
    old: Option<Version>,
    new: Option<Version>,
}

type Changes = BTreeMap<PathBuf, Different>;
/// Files of the person, each as it is now.
type Theirs = BTreeMap<PathBuf, Option<Version>>;

/// Bring the changes of the winner into the open project.
pub(crate) async fn keep_winner(state: &Shared, winner: Winner<'_>) -> Result<Value, Answer> {
    let Some(_alone) = state.files_gate.alone_soon().await else {
        return Err(checkpoints::files_busy());
    };
    let project = state.current_project();
    if !is_same_folder(winner.project, &project) {
        let said = format!(
            "This bake-off is of the project `{}`, and `{}` is open. Open that project first.",
            winner.project.display(),
            project.display()
        );
        return Err(conflict("other_project", &said));
    }
    state.refuse_during_a_turn(KEEPING.before).await?;
    let store = checkpoints::open(state, &project).await.map_err(cannot)?;
    refuse_replaced(&winner)?;
    let (changes, not_applied) = changes_of(&store, &winner).await?;
    let paths: Vec<PathBuf> = changes.keys().cloned().collect();
    let is_there = changes.iter().filter(|(_, change)| change.new.is_some());
    let to_write: Vec<PathBuf> = is_there.map(|(path, _)| path.clone()).collect();
    snapshot::refuse_in_the_way(&store, &to_write).map_err(cannot)?;

    // Before the look at them: an edit after this is found when the file is written.
    let before = snapshot::save(&store, &paths).await.map_err(cannot)?;
    let theirs = changed_since(&store, winner.base, &paths).await;
    let theirs = changed_too(&project, &changes, theirs.map_err(cannot)?);
    let name = name_of(&theirs);
    if !theirs.is_empty() && winner.anyway != Some(&name) {
        return Err(refused_for(&winner, theirs, &name));
    }

    let wanted = snapshot::save_only(&store, winner.folder, &to_write).await;
    let wanted = wanted.map_err(cannot)?;
    refuse_replaced(&winner)?;
    if let Some(gone) = to_write.iter().find(|path| !wanted.has(path)) {
        return Err(cannot(SnapshotError::Changing(gone.clone())));
    }
    let to = wanted.tree.clone();
    let plan = snapshot::plan_for(&store, before, wanted, &paths).await;
    let plan = plan.map_err(cannot)?;
    let mut copy = None;
    if !plan.is_empty() {
        let going = Going {
            label: format!("Before keeping {}", winner.name),
            to: &to,
            part: false,
            is_rewind: false,
            failed: FAILED,
            alone: Some(KEEPING),
        };
        let label = "What a bake-off made";
        let before = folder_copies::before_writing(state, &project, label, paths).await;
        let done = carry_out(state, &store, &plan, going).await;
        folder_copies::entered(before).await;
        copy = Some(done?);
    }
    Ok(json!({
        "files_applied": plan.written(),
        "files_removed": plan.removed(),
        "not_applied": not_applied,
        "safety_checkpoint": copy.as_ref().map(|copy| &copy.id),
        "safety_label": copy.as_ref().map(|copy| &copy.note.label),
    }))
}

fn cannot(cause: SnapshotError) -> Answer {
    failed(FAILED, &cause)
}

/// The folders of the variants are among the temporary files, where the commands of another agent can put a link in the
/// place of one. Git is given such a folder by its name, so this is looked at before it is read and again after that.
fn refuse_replaced(winner: &Winner<'_>) -> Result<(), Answer> {
    let refused = |why| conflict("variant_unreadable", &format!("{}: {why}.", winner.name));
    worktree_list::check_place(winner.folder).map_err(refused)
}

fn conflict(error: &str, said: &str) -> Answer {
    let message = redact_string(&format!("{said} Nothing was changed.")).0;
    refusal(StatusCode::CONFLICT, error, &message)
}

fn refused_for(winner: &Winner<'_>, theirs: Theirs, name: &str) -> Answer {
    let files: Vec<PathBuf> = theirs.into_keys().collect();
    let said = format!(
        "These files changed in your project since the bake-off started, and {} changed them too ({}): {}.",
        winner.name,
        files.len(),
        names(&files)
    );
    let (status, mut answer) = conflict("changed_since_bakeoff", &said);
    let files = files.iter().map(|path| path.display().to_string());
    answer["files"] = files.collect();
    answer["anyway"] = json!(name);
    (status, answer)
}

/// What the variant changed since the bake-off started, and what of that is not taken over.
async fn changes_of(store: &Store, winner: &Winner<'_>) -> Result<(Changes, Value), Answer> {
    let look = Look::at(store, winner.folder, true).await.map_err(cannot)?;
    let added = look.git(&["add", "-A"], Vec::new()).await.map_err(cannot)?;
    let closed = snapshot::closed_folders(winner.folder, &added.stderr).await;
    if let [closed, ..] = &closed.map_err(cannot)?[..] {
        let said = format!("`{}` of {} cannot be read.", closed.display(), winner.name);
        return Err(conflict("variant_unreadable", &said));
    }
    let tree = look.tree().await.map_err(cannot)?;
    let head = look.git(&["rev-parse", "HEAD"], Vec::new()).await;
    let head = snapshot::first_line(&head.map_err(cannot)?.stdout);
    if head != winner.base {
        let since = look.differences(&head, &tree).await.map_err(cannot)?;
        let gone = since.into_iter().filter(|(_, change)| change.new.is_none());
        let gone: Vec<PathBuf> = gone.map(|(path, _)| path).collect();
        if !gone.is_empty() {
            let said = format!(
                "{} is not whole: its branch has files that are gone from its folder ({}): {}. The system \
                 cleans up temporary files. `git -C {} restore .` brings them back. If they are to go, \
                 commit that there.",
                winner.name,
                gone.len(),
                names(&gone),
                winner.folder.display()
            );
            return Err(conflict("variant_incomplete", &said));
        }
    }
    let ignored = [
        "ls-files",
        "-z",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--directory",
    ];
    let ignored = look.git(&ignored, Vec::new()).await.map_err(cannot)?;
    let changes = look.differences(winner.base, &tree).await.map_err(cannot)?;
    let (left, changes): (Changes, Changes) = changes
        .into_iter()
        .partition(|(path, change)| is_left_out(path, change));
    let mut left: Vec<PathBuf> = left.into_keys().collect();
    left.extend(snapshot::paths(&ignored.stdout));
    left.sort();
    let first = left.iter().take(MOST_NAMES);
    let first: Vec<String> = first.map(|path| path.display().to_string()).collect();
    Ok((changes, json!({ "count": left.len(), "names": first })))
}

fn is_left_out(path: &Path, change: &Different) -> bool {
    let has = |name: &str| path.components().any(|part| part.as_os_str() == name);
    let is_new = change.old.is_none();
    let mut versions = change.old.iter().chain(&change.new);
    has(".recode")
        || is_new && (has("node_modules") || has("target"))
        || versions.any(|(kind, _)| kind == "160000")
}

/// Of `paths`, those that are not in the project as they were at `base`.
async fn changed_since(
    store: &Store,
    base: &str,
    paths: &[PathBuf],
) -> Result<Changes, SnapshotError> {
    let look = Look::at(store, store.project(), false).await?;
    look.git(&["read-tree", base], Vec::new()).await?;
    let update = ["update-index", "--add", "--remove", "-z", "--stdin"];
    look.git(&update, snapshot::joined(paths)).await?;
    look.differences(base, &look.tree().await?).await
}

/// Of what the person changed, the files that are neither as before nor as the variant has them.
fn changed_too(project: &Path, changes: &Changes, theirs: Changes) -> Theirs {
    let lower = |path: &Path| path.to_string_lossy().to_lowercase();
    // Where upper and lower case are not told apart, a file is there by its old and its new name.
    let is_renamed = |path: &PathBuf| {
        let mut others = changes.iter().filter(|(other, change)| {
            *other != path && change.new.is_none() && !theirs.contains_key(*other)
        });
        others.any(|(other, _)| {
            lower(other) == lower(path) && is_same_file(&project.join(other), &project.join(path))
        })
    };
    let conflicts = theirs.iter().filter(|(path, theirs)| {
        let wanted = changes.get(*path).map(|change| &change.new);
        wanted != Some(&theirs.new) && !is_renamed(path)
    });
    conflicts
        .map(|(path, theirs)| (path.clone(), theirs.new.clone()))
        .collect()
}

/// Names these files in these versions, so that "anyway" is not said for later ones.
fn name_of(theirs: &Theirs) -> String {
    let mut name = Sha256::new();
    for (path, version) in theirs {
        let (kind, id) = version.clone().unwrap_or_default();
        name.update(path.as_os_str().as_encoded_bytes());
        name.update(format!("\0{kind} {id}\0"));
    }
    hex::encode(name.finalize())
}

/// Git looks at what is in a folder, with the project's filters, as it did when the bake-off started. Its
/// index and what it stores are gone afterwards, so the repository stays as it is.
struct Look<'a> {
    store: &'a Store,
    checkout: Checkout,
    beside: tempfile::TempDir,
}

impl<'a> Look<'a> {
    /// `known` begins with the folder's own index, so that files which did not change are not read, and
    /// those that a sparse checkout leaves out do not count as deleted.
    async fn at(store: &'a Store, folder: &'a Path, known: bool) -> Result<Self, SnapshotError> {
        let beside = store.scratch()?;
        let checkout = Checkout::open_in_project(store.project(), folder)
            .map_err(|error| SnapshotError::Files(error.to_string()))?;
        let look = Self {
            store,
            checkout,
            beside,
        };
        if known {
            let index = look
                .checkout
                .open_admin_file(Path::new("index"))
                .map_err(|error| SnapshotError::Files(error.to_string()))?;
            let copied = project_git::copy_open_index(index, &look.beside.path().join("index"));
            copied.map_err(|error| SnapshotError::Files(error.to_string()))?;
        }
        Ok(look)
    }

    async fn git(
        &self,
        args: &[&str],
        input: Vec<u8>,
    ) -> Result<std::process::Output, SnapshotError> {
        let beside = self.beside.path();
        self.store
            .git_beside(beside, &self.checkout, args, input)
            .await
    }

    async fn tree(&self) -> Result<String, SnapshotError> {
        let tree = self.git(&["write-tree"], Vec::new()).await?;
        Ok(snapshot::first_line(&tree.stdout))
    }

    async fn differences(&self, old: &str, new: &str) -> Result<Changes, SnapshotError> {
        let compare = [
            "diff-tree",
            "-r",
            "-z",
            "--raw",
            "--no-renames",
            "--no-abbrev",
            old,
            new,
        ];
        let listed = self.git(&compare, Vec::new()).await?.stdout;
        let mut parts = listed
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty());
        let mut changes = Changes::new();
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        while let (Some(what), Some(path)) = (parts.next(), parts.next()) {
            let what = String::from_utf8_lossy(what);
            let what: Vec<&str> = what.trim_start_matches(':').split(' ').collect();
            let &[old_kind, new_kind, old_id, new_id, _] = &what[..] else {
                return Err(SnapshotError::Failed("an unknown answer".to_owned()));
            };
            let version =
                |kind: &str, id: &str| (kind != "000000").then(|| (kind.to_owned(), id.to_owned()));
            let change = Different {
                old: version(old_kind, old_id),
                new: version(new_kind, new_id),
            };
            changes.insert(snapshot::path_of(path), change);
        }
        Ok(changes)
    }
}
