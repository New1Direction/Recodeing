//! Bringing files of the project back to how they were at a moment.
//!
//! Only files that the chat changed after it go back. One that somebody else changed since is not replaced or deleted
//! unless the person said so for this very state of it. A checkpoint of the project is made first, and then it goes as a
//! rewind does ([`carry_out`]), so going back to that checkpoint undoes it.
//!
//! # Limits
//!
//! - Nothing goes back when a folder has the place of a file that is to be there, or the other way round.
//! - What is staged in the project, and what was committed, stays as it is.
//! - Where no checkpoint can be made, as in a very large folder without a repository, nothing goes back.

use super::super::checkpoints::{
    self, Answer, Going, WithoutATurn, carry_out, failed, files_busy, refusal,
};
use super::super::snapshot::{self, Disk, Found, SnapshotError, ask_project, names};
use super::super::{ChangedFileView, between};
use super::look::{REMAINS, Seen, State, look, not_proven};
use super::raw::{Raw, Versions};
use super::{Contents, NoCopy, blocking, is_ours, open, tree_of};
use crate::Shared;
use axum::http::StatusCode;
use recode_core::paths::sensitive_project_path;
use recode_debugger::index::{Later, Moment, Part};
use recode_debugger::trace::{Held, Why};
use recode_ext::spelling::Listed;
use recode_tape::redact::redact_string;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FAILED: &str = "restore_failed";
const GOING_BACK: WithoutATurn = WithoutATurn {
    doing: "going back to a step of a chat",
    before: "going back to this step",
};
/// How many files an answer names.
const MOST_NAMED: usize = 500;
/// The largest file of which a difference is shown, in bytes.
const LARGEST_SHOWN: u64 = 8 * 1024 * 1024;

/// What the recording says about a moment.
pub(crate) struct Recorded {
    pub moment: Moment,
    /// The files that the chat changed after it.
    pub later: Vec<Later>,
    pub contents: Contents,
}

/// Which files are to go back.
pub(crate) struct Asked {
    /// `None` for all that the chat changed.
    pub paths: Option<Vec<PathBuf>>,
    /// The answer that named what somebody else changed, when that may be replaced.
    pub anyway: Option<String>,
}

/// What going back would do.
pub(crate) struct Preview {
    /// The first files, as the page gets them.
    pub changed: Vec<Value>,
    pub changed_count: usize,
    pub touched_count: usize,
    /// Files of which nobody has what was in them.
    pub without_copy: Vec<String>,
    /// Git has deleted a commit that files were in.
    pub is_forgotten: bool,
    /// Why nothing can go back at all.
    pub why_not: Option<String>,
}

fn cannot(cause: SnapshotError) -> Answer {
    failed(FAILED, &cause)
}

fn in_place(project: &Path) -> Result<PathBuf, Answer> {
    snapshot::in_place(project).map_err(cannot)
}

/// What going back to the moment would do in `project`. Nothing is written.
pub(crate) async fn preview(
    state: &Shared,
    project: &Path,
    recorded: Recorded,
) -> Result<Preview, Answer> {
    let project = in_place(project)?;
    let Recorded {
        moment,
        later,
        contents,
    } = recorded;
    let is_known = !moment.trees.is_empty() || !moment.files.is_empty() || !later.is_empty();
    let home = state.home_folder();
    let at_work = state.refuse_during_a_turn(GOING_BACK.before).await.err();
    let at_work = at_work.and_then(|(_, said)| said["message"].as_str().map(str::to_owned));
    let why_not = if recode_ext::home_folder::wide(&project, home.as_deref()).is_some() {
        Some("No checkpoints are made of your home folder, so nothing can go back in it.")
    } else if !is_known {
        Some("Nobody wrote down how the files were at this step, so they cannot be brought back.")
    } else {
        None
    };
    let not_proven = not_proven(&project, &moment).await.map_err(cannot)?;
    let (mut without_copy, is_forgotten) = not_proven;
    let seen = look(&project, &moment, later, &contents).await;
    let mut seen = seen.map_err(cannot)?;
    seen.retain(|file| file.state != State::AsThen);
    let unknown = seen.iter().filter(|file| !file.has_copy);
    without_copy.extend(unknown.map(|file| file.path.display().to_string()));
    without_copy.sort();
    without_copy.dedup();
    let changed = seen.iter().take(MOST_NAMED).map(|file| {
        json!({
            "path": file.path.display().to_string(),
            "what": file.what,
            "state": match file.state {
                State::AsThen | State::Ready => "ready",
                State::Touched => "touched",
                State::Unknown(_) => "unknown",
                State::Remains => "remains",
            },
        })
    });
    Ok(Preview {
        changed: changed.collect(),
        changed_count: seen.len(),
        touched_count: seen
            .iter()
            .filter(|file| file.state == State::Touched)
            .count(),
        without_copy,
        is_forgotten,
        why_not: at_work.or(why_not.map(str::to_owned)),
    })
}

/// What going back changes in one file, or why that cannot be shown. `None` when the chat did not change the file after
/// the moment.
pub(crate) async fn difference(
    project: &Path,
    recorded: Recorded,
    name: &str,
) -> Result<Option<Result<Option<ChangedFileView>, NoCopy>>, Answer> {
    let project = in_place(project)?;
    let Recorded {
        moment,
        mut later,
        contents,
    } = recorded;
    later.retain(|file| file.path == name);
    let seen = look(&project, &moment, later, &contents).await;
    let Some(file) = seen.map_err(cannot)?.pop() else {
        return Ok(None);
    };
    if !is_ours(&file.path) {
        return Ok(Some(Err(NoCopy::Name)));
    }
    // What is in it is not read, whatever there is to show.
    if sensitive_project_path(&file.path) {
        return Ok(Some(Err(NoCopy::Recorded(Why::Private))));
    }
    let now = now(&project, &file.path).await.map_err(cannot)?;
    let then = then(&project, &file, &contents).await.map_err(cannot)?;
    let (now, then) = match (now, then) {
        (Ok(now), Ok(then)) => (now, then),
        (Err(why), _) | (_, Err(why)) => return Ok(Some(Err(why))),
    };
    let is_there = now.is_some() || then.is_some();
    let view = is_there.then(|| between(name, now.as_deref(), then.as_deref()));
    Ok(Some(Ok(view)))
}

/// What is in a file, where a link leads, or `None` when there is neither.
type Text = Result<Option<Vec<u8>>, NoCopy>;

const TOO_LARGE: Text = Err(NoCopy::Recorded(Why::Large));

async fn now(project: &Path, path: &Path) -> Result<Text, SnapshotError> {
    let (project, path) = (project.to_path_buf(), path.to_path_buf());
    blocking(move || {
        let there = match Disk::new(&project).file(&path) {
            Found::File(there) => there,
            Found::Nothing => return Ok(Ok(None)),
            Found::Unreadable => return Ok(Err(NoCopy::Recorded(Why::Unread))),
        };
        let mut text = Vec::new();
        if there.bits.is_none() {
            let to = std::fs::read_link(project.join(&path)).map_err(snapshot::files)?;
            text.extend_from_slice(to.as_os_str().as_encoded_bytes());
            return Ok(Ok(Some(text)));
        }
        let file = open(&project, &path).map_err(snapshot::files)?;
        let read = file.take(LARGEST_SHOWN + 1).read_to_end(&mut text);
        let read = read.map_err(snapshot::files)?;
        Ok(match read as u64 > LARGEST_SHOWN {
            true => TOO_LARGE,
            false => Ok(Some(text)),
        })
    })
    .await
}

async fn then(project: &Path, file: &Seen, contents: &Contents) -> Result<Text, SnapshotError> {
    let Some(part) = &file.then else {
        return Ok(Err(NoCopy::Forgotten));
    };
    match &part.held {
        Held::Gone => Ok(Ok(None)),
        Held::Without { why, .. } => Ok(Err(NoCopy::Recorded(*why))),
        Held::Copy(_) => {
            let (held, contents) = (part.held.clone(), Arc::clone(contents));
            let copy = blocking(move || Ok(contents(&held))).await?;
            Ok(copy.map(Some).ok_or(NoCopy::Recorded(Why::Unread)))
        }
        Held::Git(id) => from_git(project, &file.path, id, part).await,
    }
}

async fn from_git(
    project: &Path,
    path: &PathBuf,
    id: &str,
    part: &Part,
) -> Result<Text, SnapshotError> {
    let raws = Versions::of(std::iter::once((path, part)));
    let raws = raws.find(project).await?;
    let raw = raws.get(path, id).clone();
    match raw {
        Raw::Kept(size) | Raw::Made { size, .. } | Raw::OnDisk(size, _) if size > LARGEST_SHOWN => {
            Ok(TOO_LARGE)
        }
        Raw::Kept(_) => {
            let blob = ask_project(project, &["cat-file", "blob", id], Vec::new()).await?;
            Ok(Ok(Some(blob)))
        }
        Raw::Made { at, size } => {
            let mut text = Vec::new();
            let read = raws.made(at, size);
            let read = read.and_then(|mut from| from.read_to_end(&mut text));
            read.map_err(snapshot::files)?;
            Ok(Ok(Some(text)))
        }
        Raw::OnDisk(..) => now(project, path).await,
        Raw::TooLarge => Ok(TOO_LARGE),
        Raw::Filtered(_) => Ok(Err(NoCopy::Filtered)),
        Raw::Forgotten => Ok(Err(NoCopy::Forgotten)),
    }
}

/// Files that stay as they are, each with why.
#[derive(Default)]
struct Left(Vec<(PathBuf, &'static str)>);

impl Left {
    fn add(&mut self, path: &Path, why: &'static str) {
        self.0.push((path.to_path_buf(), why));
    }

    /// Those of `seen` that cannot go back.
    fn add_kept(&mut self, seen: &[Seen]) {
        for file in seen {
            match file.state {
                State::Unknown(why) => self.add(&file.path, why.said()),
                State::Remains => self.add(&file.path, REMAINS),
                State::AsThen | State::Ready | State::Touched => {}
            }
        }
    }

    fn told(mut self, restored: &[PathBuf], checkpoint: Value) -> Value {
        self.0.sort();
        let left = self.0.iter().take(MOST_NAMED);
        let left =
            left.map(|(path, why)| json!({ "path": path.display().to_string(), "why": why }));
        let paths = restored.iter().take(MOST_NAMED);
        let paths = paths.map(|path| path.display().to_string());
        json!({
            "restored": restored.len(),
            "paths": paths.collect::<Vec<_>>(),
            "left": left.collect::<Vec<_>>(),
            "checkpoint": checkpoint,
        })
    }
}

/// Bring the files that were `asked` for back in `project`. What the recording says is `read` when nothing else can
/// change it or the files any more.
pub(crate) async fn go_back(
    state: &Shared,
    project: &Path,
    asked: Asked,
    read: impl Future<Output = Result<Recorded, Answer>>,
) -> Result<Value, Answer> {
    let Some(_alone) = state.files_gate.alone_soon().await else {
        return Err(files_busy());
    };
    state.refuse_during_a_turn(GOING_BACK.before).await?;
    let project = in_place(project)?;
    let Recorded {
        mut moment,
        later,
        contents,
    } = read.await?;
    let mut left = Left::default();
    let wanted = wanted(&project, &later, asked.paths.as_deref(), &mut left);
    if wanted.is_empty() {
        return Ok(left.told(&[], Value::Null));
    }
    // At all of them, because another file can be the reason why one stays.
    let look = async || {
        let seen = look(&project, &moment, later.clone(), &contents).await;
        let mut seen = seen.map_err(cannot)?;
        seen.retain(|file| wanted.contains(&file.path));
        Ok::<_, Answer>(seen)
    };

    let first = look().await?;
    let goes = |file: &&Seen| matches!(file.state, State::Ready | State::Touched);
    let paths = first.iter().filter(goes).map(|file| file.path.clone());
    let paths: Vec<PathBuf> = paths.collect();
    if paths.is_empty() {
        left.add_kept(&first);
        return Ok(left.told(&[], Value::Null));
    }
    let store = checkpoints::open(state, &project).await.map_err(cannot)?;
    // Before the look that counts: an edit after this is found when the file is written.
    let before = snapshot::save(&store, &paths).await.map_err(cannot)?;
    let seen = look().await?;
    left.add_kept(&seen);
    let (mut paths, mut touched) = (Vec::new(), Vec::new());
    for file in seen.iter().filter(goes) {
        if file.state == State::Touched {
            touched.push(file.path.clone());
        }
        if let (Some(name), Some(then)) = (file.path.to_str(), &file.then) {
            moment.files.insert(name.to_owned(), then.clone());
            paths.push(file.path.clone());
        }
    }
    if !touched.is_empty() {
        let versions = snapshot::versions(&store, &before, &touched).await;
        let name = name_of(&touched, &versions.map_err(cannot)?);
        if asked.anyway.as_ref() != Some(&name) {
            return Err(refused_for(&touched, &name));
        }
    }

    let was = tree_of(&store, &moment, &contents, Some(&paths)).await;
    let was = was.map_err(cannot)?;
    for missing in &was.missing {
        // It is not in the tree, and would be deleted.
        paths.retain(|path| *path != missing.path);
        left.add(&missing.path, missing.why.said());
    }
    let plan = snapshot::plan_to(&store, before, &was.tree, was.modes, &paths).await;
    let plan = plan.map_err(cannot)?;
    if plan.is_empty() {
        return Ok(left.told(&[], Value::Null));
    }
    let going = Going {
        label: format!("Before going back to step {} of a chat", moment.event),
        to: &was.tree,
        part: false,
        is_rewind: false,
        failed: FAILED,
        alone: Some(GOING_BACK),
    };
    let checkpoint = carry_out(state, &store, &plan, going).await?;
    let restored: Vec<PathBuf> = plan.paths().map(Path::to_path_buf).collect();
    Ok(left.told(&restored, json!(checkpoint)))
}

/// Of the files that the chat changed, those that were `asked` for. Two spellings of a name can lead to one file: both go
/// together.
fn wanted(
    project: &Path,
    later: &[Later],
    asked: Option<&[PathBuf]>,
    left: &mut Left,
) -> HashSet<PathBuf> {
    let path_of = |file: &Later| PathBuf::from(&file.path);
    let Some(asked) = asked else {
        return later.iter().map(path_of).collect();
    };
    let names: HashSet<&Path> = later.iter().map(|file| Path::new(&file.path)).collect();
    for path in asked.iter().filter(|path| !names.contains(path.as_path())) {
        left.add(path, "This chat did not change it after this step.");
    }
    let mut listed = Listed::of(project);
    let files = asked.iter().filter(|path| is_ours(path));
    let files: HashSet<PathBuf> = files.filter_map(|path| listed.name_of(path)).collect();
    let asked: HashSet<&Path> = asked.iter().map(PathBuf::as_path).collect();
    let mut is_wanted = |file: &Later| {
        let path = Path::new(&file.path);
        let mut is_other_name = || {
            is_ours(path)
                && listed
                    .name_of(path)
                    .is_some_and(|name| files.contains(&name))
        };
        asked.contains(path) || is_other_name()
    };
    let wanted = later.iter().filter(|file| is_wanted(file));
    wanted.map(path_of).collect()
}

/// Names these files in these versions, so that "anyway" is not said for later ones.
fn name_of(files: &[PathBuf], versions: &[Option<String>]) -> String {
    let mut name = Sha256::new();
    for (path, version) in files.iter().zip(versions) {
        name.update(path.as_os_str().as_encoded_bytes());
        name.update(format!("\0{}\0", version.as_deref().unwrap_or_default()));
    }
    hex::encode(name.finalize())
}

fn refused_for(files: &[PathBuf], name: &str) -> Answer {
    let said = format!(
        "Something else changed these files since the chat did ({}): {}. Going back would replace that. Nothing was \
         changed.",
        files.len(),
        names(files)
    );
    let message = redact_string(&said).0;
    let (status, mut answer) = refusal(StatusCode::CONFLICT, "changed_since", &message);
    let files = files.iter().map(|path| path.display().to_string());
    answer["files"] = files.collect();
    answer["anyway"] = json!(name);
    (status, answer)
}
