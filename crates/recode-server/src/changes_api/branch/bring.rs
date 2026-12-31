//! Bringing what a branch changed into the project, and nothing else.
//!
//! The project can be another one by now. A file that is there neither as it was when the branch began nor as the branch
//! has it was changed by somebody else, also by the chat that the branch comes from, so it is not replaced or deleted
//! unless the person said so for this very state of it. A checkpoint of the project is made first, and then it goes as a
//! rewind does ([`carry_out`]), so going back to that checkpoint undoes it.
//!
//! What the chat itself changed after the step can be put back as well. Without that the project is not what the
//! branch's check ran on.
//!
//! Nobody can open more of a file than before: one that is there keeps its permission bits, but for those that the branch
//! took away. What goes back gets those that it had.
//!
//! # Limits
//!
//! - What a branch opened for more people stays closed, and nobody is told. A new file, also one that the branch only moved,
//!   gets the permission bits that it had in the branch.
//! - Private files, Recodeing's own ones, and new files that a program can make again stay out. The answer names them.
//! - Only branches from the files of a step know what the chat changed after it. For one that began with the files of a
//!   moment without a step, nothing goes back.
//! - What is staged in the project, and what was committed, stays as it is.

use super::super::checkpoints::{
    Answer, Going, WithoutATurn, carry_out, failed, files_busy, refusal,
};
use super::super::conflict::{
    Changes, Different, Theirs, Version, changed_too, changes_in, compare, is_left_out, name_of,
};
use super::super::moment::{GIVEN, REMAINS, Recorded, Seen, State, look};
use super::super::snapshot::{self, Files, SnapshotError, Store, entries, names};
use super::compare::What;
use super::end::tree_with;
use super::{Kept, Of, Side, kept};
use crate::folder_copies;
use axum::http::StatusCode;
use recode_core::paths::sensitive_project_path;
use recode_debugger::trace::Held;
use recode_ext::spelling::Listed;
use recode_tape::redact::redact_string;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

const FAILED: &str = "apply_failed";
const BRINGING: WithoutATurn = WithoutATurn {
    doing: "bringing in a branch",
    before: "bringing in a branch",
};
/// How many files an answer names, and how many that still differ.
const MOST_NAMED: usize = 500;
const MOST_DIFFER: usize = 20;
const PRIVATE: &str =
    "Its name says that it can hold credentials, so it is never copied or changed.";
const OF_ITS_OWN: &str =
    "It is a file of Recodeing or one that a program can make again, so it stays out.";
const NOT_CHANGED: &str = "This branch did not change it.";
const NO_COPY: &str = "There is no copy of what was in it, so it stays as it is.";

/// What is to be brought in.
pub(crate) struct Asked {
    /// Whether what the chat changed after the step goes back as well.
    pub with_back: bool,
    /// `None` for every file that the branch changed.
    pub paths: Option<Vec<PathBuf>>,
    /// The answer that named what somebody else changed, when that may be replaced.
    pub anyway: Option<String>,
}

/// What bringing a branch in would do.
pub(crate) struct Preview {
    /// The first files, as the page gets them.
    pub files: Vec<Value>,
    pub count: usize,
    pub touched_count: usize,
    pub back: Vec<Value>,
    pub back_count: usize,
    /// Why nothing can be brought in now.
    pub why_not: Option<String>,
}

type Left = Vec<(PathBuf, &'static str)>;

fn cannot(cause: SnapshotError) -> Answer {
    failed(FAILED, &cause)
}

/// The two trees between which a branch did its work.
struct Work {
    start: Kept,
    end: Kept,
    /// Every file that the branch had at its end.
    has: Files,
    /// Everything that it changed.
    all: Changes,
}

impl Work {
    async fn of(store: &Store, of: Of<'_>, n: u32) -> Result<Self, SnapshotError> {
        let start = kept(store, &of.name(Side::Start)).await?;
        let end = kept(store, &of.name(Side::Branch(n))).await?;
        let listed = store.git(&compare(&start.tree, &end.tree)).await?;
        Ok(Self {
            has: entries(store, &end.tree, &[&end.modes]).await?,
            all: changes_in(&listed)?,
            start,
            end,
        })
    }

    /// What of the changes goes into the project, and why the rest does not. The two names of a file that only got another
    /// spelling go together, whichever of them was `asked` for.
    fn wanted(&self, project: &Path, asked: Option<&[PathBuf]>) -> (Changes, Left) {
        let asked = asked.map(|paths| paths.iter().collect::<HashSet<_>>());
        let mut listed = Listed::of(project);
        let files = asked.iter().flatten();
        let files = files.filter(|path| self.all.contains_key(**path));
        let files: HashSet<PathBuf> = files.filter_map(|path| listed.name_of(path)).collect();
        let mut is_wanted = |path: &PathBuf| {
            let is_asked = asked.as_ref().is_none_or(|asked| asked.contains(path));
            is_asked
                || listed
                    .name_of(path)
                    .is_some_and(|name| files.contains(&name))
        };
        let (mut wanted, mut left) = (Changes::new(), Left::new());
        for (path, change) in &self.all {
            if !is_wanted(path) {
                continue;
            }
            if sensitive_project_path(path) {
                left.push((path.clone(), PRIVATE));
            } else if is_left_out(path, change) {
                left.push((path.clone(), OF_ITS_OWN));
            } else {
                let change = Different {
                    old: change.old.clone(),
                    new: change.new.clone(),
                };
                wanted.insert(path.clone(), change);
            }
        }
        let others = asked.into_iter().flatten();
        let others = others.filter(|path| !self.all.contains_key(*path));
        left.extend(others.map(|path| (path.clone(), NOT_CHANGED)));
        (wanted, left)
    }

    /// The files that the chat changed after the step and the branch did not, and that are not as they were then.
    async fn back(
        &self,
        project: &Path,
        recorded: Option<&Recorded>,
    ) -> Result<Vec<Seen>, SnapshotError> {
        let Some(recorded) = recorded else {
            return Ok(Vec::new());
        };
        let (moment, later) = (&recorded.moment, recorded.later.clone());
        let mut seen = look(project, moment, later, &recorded.contents).await?;
        seen.retain(|file| file.state != State::AsThen && !self.all.contains_key(&file.path));
        Ok(seen)
    }

    /// How such a file was when the branch began, which the branch still has at its end. `Err` says why it stays.
    fn then(&self, file: &Seen) -> Result<Option<Version>, &'static str> {
        if sensitive_project_path(&file.path) {
            return Err(PRIVATE);
        }
        match file.state {
            State::Unknown(why) => return Err(why.said()),
            State::Remains => return Err(REMAINS),
            State::AsThen | State::Ready | State::Touched => {}
        }
        match (self.has.get(&file.path), &file.then) {
            (Some(entry), _) => Ok(Some((entry.mode.clone(), entry.id.clone()))),
            (None, Some(then)) if then.held == Held::Gone => Ok(None),
            (None, _) => Err(NO_COPY),
        }
    }
}

/// Of the files that the branch changed, those that are in the project neither as before nor as the branch has them.
fn touched(project: &Path, changes: &Changes, there: &Files) -> Theirs {
    let differ = changes.iter().filter_map(|(path, change)| {
        let now = version_in(there, path);
        let old = change.old.clone();
        (now != old).then(|| (path.clone(), Different { old, new: now }))
    });
    changed_too(project, changes, differ.collect())
}

fn version_in(files: &Files, path: &Path) -> Option<Version> {
    let entry = files.get(path)?;
    Some((entry.mode.clone(), entry.id.clone()))
}

/// The permission bits of a file that is to be `version` and is `there` now, when the branch had it like this at its `start`
/// and at its `end`. Whether it can be run goes with the version.
fn bits_of(
    path: &Path,
    version: &Version,
    there: &Files,
    [start, end]: [&Files; 2],
) -> Option<u32> {
    let [now, start, end] = [there, start, end].map(|files| files.get(path)?.bits);
    let Some(now) = now else {
        return end.map(|end| end & GIVEN);
    };
    if version_in(there, path).as_ref() == Some(version) {
        return Some(now);
    }
    let closed = end.filter(|end| start.is_some_and(|start| start != *end));
    Some(now & closed.unwrap_or(GIVEN) & GIVEN)
}

/// What bringing in the branch `n` would do. `recorded` is what the chat did since the step. Nothing is written.
pub(crate) async fn preview(
    of: Of<'_>,
    n: u32,
    recorded: Option<Recorded>,
) -> Result<Preview, Answer> {
    let at_work = of.state.refuse_during_a_turn(BRINGING.before).await.err();
    let why_not = at_work.and_then(|(_, said)| said["message"].as_str().map(str::to_owned));
    let project = snapshot::in_place(of.project).map_err(cannot)?;
    let looked = async {
        let store = of.store().await?;
        let work = Work::of(&store, of, n).await?;
        let (changes, _) = work.wanted(&project, None);
        let paths: Vec<PathBuf> = changes.keys().cloned().collect();
        let there = snapshot::save_only(&store, &project, &paths).await?;
        let there = entries(&store, &there.tree, &[]).await?;
        let mut back = work.back(&project, recorded.as_ref()).await?;
        back.retain(|file| work.then(file).is_ok());
        Ok((changes, there, back))
    };
    let (changes, there, back) = looked.await.map_err(cannot)?;
    let touched = touched(&project, &changes, &there);
    let mut listed = Listed::of(&project);
    // A file that is there by another name of the list is not there by this one.
    let mut is_other = |path: &PathBuf| {
        let name = listed.name_of(path);
        name.is_some_and(|name| name != *path && changes.contains_key(&name))
    };
    let files = changes.iter().map(|(path, change)| {
        let state = match version_in(&there, path).filter(|_| !is_other(path)) {
            _ if touched.contains_key(path) => "touched",
            now if now == change.new => "same",
            _ => "ready",
        };
        json!({ "path": path.display().to_string(), "what": What::of(change), "state": state })
    });
    let goes_back = back.iter().take(MOST_NAMED).map(|file| {
        let state = match file.state {
            State::Touched => "touched",
            _ => "ready",
        };
        json!({ "path": file.path.display().to_string(), "what": file.what, "state": state })
    });
    Ok(Preview {
        files: files.take(MOST_NAMED).collect(),
        count: changes.len(),
        touched_count: touched.len(),
        back: goes_back.collect(),
        back_count: back.len(),
        why_not,
    })
}

/// Bring what the branch `n`, which is called `name`, changed into the project. What the chat did since the step is
/// `read` when nothing else can change it or the files any more.
pub(crate) async fn bring(
    of: Of<'_>,
    n: u32,
    name: &str,
    asked: Asked,
    read: impl Future<Output = Result<Option<Recorded>, Answer>>,
) -> Result<Value, Answer> {
    let Some(_alone) = of.state.files_gate.alone_soon().await else {
        return Err(files_busy());
    };
    of.state.refuse_during_a_turn(BRINGING.before).await?;
    let project = snapshot::in_place(of.project).map_err(cannot)?;
    let recorded = match asked.with_back {
        true => read.await?,
        false => None,
    };
    let store = of.store().await.map_err(cannot)?;
    let work = Work::of(&store, of, n).await.map_err(cannot)?;
    let (changes, mut left) = work.wanted(&project, asked.paths.as_deref());
    let first = work.back(&project, recorded.as_ref()).await;
    let first = first.map_err(cannot)?.into_iter().map(|file| file.path);
    let paths: Vec<PathBuf> = changes.keys().cloned().chain(first).collect();
    // Before the look that counts: an edit after this is found when the file is written.
    let before = snapshot::save(&store, &paths).await.map_err(cannot)?;
    let there = snapshot::found_by(&store, &before, &paths, &[&before.modes]).await;
    let there = there.map_err(cannot)?;

    let mut theirs = touched(&project, &changes, &there);
    let own: BTreeSet<PathBuf> = changes.keys().cloned().collect();
    let mut to: BTreeMap<PathBuf, Option<Version>> = changes
        .into_iter()
        .map(|(path, change)| (path, change.new))
        .collect();
    let mut bits = BTreeMap::new();
    let back = work.back(&project, recorded.as_ref()).await;
    for file in back.map_err(cannot)? {
        match work.then(&file) {
            Ok(then) => {
                if file.state == State::Touched {
                    theirs.insert(file.path.clone(), version_in(&there, &file.path));
                }
                bits.extend(file.bits().map(|bits| (file.path.clone(), bits)));
                to.insert(file.path, then);
            }
            Err(why) => left.push((file.path, why)),
        }
    }
    let digest = name_of(&theirs);
    if !theirs.is_empty() && asked.anyway.as_ref() != Some(&digest) {
        return Err(refused_for(name, theirs, &digest));
    }

    let files = to.iter();
    let files = files.filter_map(|(path, version)| Some((path, version.as_ref()?)));
    let tree = tree_with(&store, files.clone()).await.map_err(cannot)?;
    let start = entries(&store, &work.start.tree, &[&work.start.modes]).await;
    let start = start.map_err(cannot)?;
    for (path, version) in files {
        if !bits.contains_key(path) {
            let of_file = bits_of(path, version, &there, [&start, &work.has]);
            bits.extend(of_file.map(|bits| (path.clone(), bits)));
        }
    }
    let modes = work.end.modes.clone().with(bits);
    let paths: Vec<PathBuf> = to.into_keys().collect();
    let plan = snapshot::plan_to(&store, before, &tree, modes, &paths).await;
    let plan = plan.map_err(cannot)?;
    let mut checkpoint = Value::Null;
    if !plan.is_empty() {
        let going = Going {
            label: format!("Before bringing in {name}"),
            to: &tree,
            part: false,
            is_rewind: false,
            failed: FAILED,
            alone: Some(BRINGING),
        };
        let label = "What a branch of a chat made";
        let entry = folder_copies::before_writing(of.state, &project, label, paths).await;
        let done = carry_out(of.state, &store, &plan, going).await;
        folder_copies::entered(entry).await;
        checkpoint = json!(done?);
    }
    left.sort();
    let left = left.iter().take(MOST_NAMED);
    let left = left.map(|(path, why)| json!({ "path": path.display().to_string(), "why": why }));
    let went_back = plan.paths().filter(|path| !own.contains(*path)).count();
    Ok(json!({
        "applied": plan.paths().count() - went_back,
        "went_back": went_back,
        "paths": told(plan.paths(), MOST_NAMED),
        "left": left.collect::<Vec<_>>(),
        "checkpoint": checkpoint,
        "differs": differs(&store, &work).await.map_err(cannot)?,
    }))
}

fn told<'a>(paths: impl Iterator<Item = &'a Path>, most: usize) -> Vec<String> {
    let paths = paths.take(most);
    paths.map(|path| path.display().to_string()).collect()
}

/// In which files the project is not what the branch had at its end.
async fn differs(store: &Store, work: &Work) -> Result<Value, SnapshotError> {
    let has: Vec<PathBuf> = work.has.keys().cloned().collect();
    let now = snapshot::save(store, &has).await?;
    let differ = changes_in(&store.git(&compare(&work.end.tree, &now.tree)).await?)?;
    let paths = differ.keys().map(PathBuf::as_path);
    Ok(json!({ "count": differ.len(), "paths": told(paths, MOST_DIFFER) }))
}

fn refused_for(branch: &str, theirs: Theirs, digest: &str) -> Answer {
    let files: Vec<PathBuf> = theirs.into_keys().collect();
    let said = format!(
        "These files changed in your project since {branch} began, and bringing it in would replace that ({}): {}. \
         Nothing was changed.",
        files.len(),
        names(&files)
    );
    let message = redact_string(&said).0;
    let (status, mut answer) = refusal(StatusCode::CONFLICT, "changed_since", &message);
    answer["files"] = json!(told(files.iter().map(PathBuf::as_path), MOST_NAMED));
    answer["anyway"] = json!(digest);
    (status, answer)
}
