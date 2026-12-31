//! How the branches of a group differ from what they began with and from each other, and bringing one into the project.
//!
//! # Limits
//!
//! - Only what is kept can be compared: a branch that was interrupted has nothing yet, though its folder is there.

use super::super::back::{Said, named, recorded};
use super::super::viewed::{self, now};
use super::super::{Answer, Refusal, clean};
use super::group::{Branch, Files, Group};
use super::queue::AtWork;
use super::{answered, blocking, canonical, data, done, file, group_of, no_branch, no_group, read};
use crate::Shared;
use crate::changes_api::branch::{self, Asked, Of, Side};
use crate::changes_api::moment::Recorded;
use crate::changes_api::parsed_up_to;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::path::{Path as FilePath, PathBuf};
use std::sync::Arc;

/// How many files a list names.
const MOST_LISTED: usize = 500;
/// The names of many files are longer than what other routes read, in bytes.
const MOST_BYTES: usize = 1024 * 1024;

#[derive(Deserialize)]
pub(super) struct Against {
    /// The number of another branch. Without it, what the branches began with.
    #[serde(default)]
    against: Option<u32>,
}

#[derive(Deserialize)]
pub(super) struct WhichFile {
    path: String,
    #[serde(default)]
    against: Option<u32>,
}

/// The branch `n` of the group `id` of `project`, whose files are kept.
async fn kept(
    state: &Arc<Shared>,
    project: &FilePath,
    id: String,
    n: u32,
) -> Answer<(Group, Branch)> {
    let project = project.to_path_buf();
    let group = blocking(state, move |state| group_of(state, &project, &id)).await?;
    let branch = of(&group, n)?;
    Ok((group, branch))
}

fn of(group: &Group, n: u32) -> Answer<Branch> {
    let branch = group.branch(n).cloned().ok_or_else(no_branch)?;
    if branch.files.is_none() {
        let message = format!("What {} made is not kept yet.", branch.name);
        return Err(Refusal::new(StatusCode::CONFLICT, "not_kept", message));
    }
    Ok(branch)
}

/// What another branch made, or what all of them began with.
fn side(group: &Group, against: Option<u32>) -> Answer<Side> {
    let Some(n) = against else {
        return Ok(Side::Start);
    };
    of(group, n).map(|_| Side::Branch(n))
}

fn work<'a>(state: &'a Shared, group: &'a Group) -> Of<'a> {
    Of {
        state,
        project: &group.project,
        group: &group.id,
    }
}

pub(super) async fn changes(
    State(state): State<Arc<Shared>>,
    Path((id, n)): Path<(String, u32)>,
    Query(Against { against }): Query<Against>,
    headers: HeaderMap,
) -> Response {
    let work = async {
        let project = state.current_project();
        let (group, _) = kept(&state, &project, id, n).await?;
        let from = side(&group, against)?;
        let files = branch::changes(work(&state, &group), from, Side::Branch(n)).await?;
        let first = files.iter().take(MOST_LISTED).collect::<Vec<_>>();
        let said = json!({ "files": first, "count": files.len() });
        Ok((StatusCode::OK, clean(&said)?))
    };
    answered(&state, &headers, work).await
}

pub(super) async fn change(
    State(state): State<Arc<Shared>>,
    Path((id, n)): Path<(String, u32)>,
    Query(WhichFile { path, against }): Query<WhichFile>,
    headers: HeaderMap,
) -> Response {
    let work = async {
        let project = state.current_project();
        let file = named(std::slice::from_ref(&path))?;
        let (group, _) = kept(&state, &project, id, n).await?;
        let from = side(&group, against)?;
        let of = work(&state, &group);
        let found = branch::change(of, from, Side::Branch(n), &file[0]).await?;
        let (not_shown, file) = match found {
            Ok(None) => {
                let message = "Neither of the two has this file.";
                return Err(Refusal::new(StatusCode::NOT_FOUND, "file_not_found", message).into());
            }
            Ok(file) => (None, file),
            Err(why) => (Some(why), None),
        };
        let (unknown, why) = not_shown.unzip();
        let said = json!({ "path": path, "unknown": unknown, "why": why, "file": file });
        Ok((StatusCode::OK, clean(&said)?))
    };
    answered(&state, &headers, work).await
}

/// What the chat did since the branches began. `None` when they did not begin with the files of a step.
async fn since(
    state: &Arc<Shared>,
    project: &FilePath,
    group: &Group,
) -> Result<Option<Recorded>, Said> {
    if group.files == Files::Now {
        return Ok(None);
    }
    let viewed = viewed::open_in(state, group.take.as_str(), project).await?;
    Ok(Some(recorded(viewed, group.event).await?))
}

pub(super) async fn preview(
    State(state): State<Arc<Shared>>,
    Path((id, n)): Path<(String, u32)>,
    headers: HeaderMap,
) -> Response {
    let work = async {
        let project = state.current_project();
        let (group, _) = kept(&state, &project, id, n).await?;
        let since = since(&state, &project, &group).await?;
        let looked = branch::preview(work(&state, &group), n, since).await?;
        let said = json!({
            "files": looked.files,
            "count": looked.count,
            "touched_count": looked.touched_count,
            "back": looked.back,
            "back_count": looked.back_count,
            "why_not": looked.why_not,
        });
        Ok((StatusCode::OK, clean(&said)?))
    };
    answered(&state, &headers, work).await
}

/// A word that is not known here is refused: without the names of files, all of them would be brought in.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    #[serde(default)]
    with_back: bool,
    #[serde(default)]
    paths: Option<Vec<String>>,
    #[serde(default)]
    anyway: Option<String>,
}

pub(super) async fn apply(
    State(state): State<Arc<Shared>>,
    Path((id, n)): Path<(String, u32)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let shared = Arc::clone(&state);
    let work = async move {
        let brought = brings(&shared, id, n, &body).await?;
        Ok((StatusCode::OK, brought))
    };
    done(&state, &headers, work).await
}

async fn brings(state: &Arc<Shared>, id: String, n: u32, body: &[u8]) -> Result<Value, Said> {
    const WRONG: &str = "The request has `with_back`, `paths` and `anyway`, and nothing else.";
    let wanted: Map<String, Value> = parsed_up_to(MOST_BYTES, body, WRONG)?;
    let wanted: Wanted = serde_json::from_value(wanted.into()).map_err(|_| Refusal::bad(WRONG))?;
    let paths: Option<Vec<PathBuf>> = wanted.paths.map(|paths| named(&paths)).transpose()?;
    let project = state.current_project();
    let (group, branch) = kept(state, &project, id, n).await?;
    let asked = Asked {
        with_back: wanted.with_back,
        paths,
        anyway: wanted.anyway,
    };
    let read = since(state, &project, &group);
    let brought = branch::bring(work(state, &group), n, &branch.name, asked, read).await?;
    if let Some(checkpoint) = brought["checkpoint"]["id"].as_str() {
        let kept = json!({ "checkpoint": checkpoint, "at_ms": now() / 1_000 });
        let put = move |group: &mut Group| {
            if let Some(branch) = group.branch_mut(n) {
                branch.kept = Some(kept.clone());
            }
        };
        let noted = blocking(state, move |state| note(state, &group.id, put)).await;
        // It is in the project all the same, and the answer has the checkpoint.
        if let Err(why) = noted {
            tracing::warn!(
                why = why.message,
                "that a branch was brought in is not written down"
            );
        }
    }
    Ok(clean(&brought)?)
}

/// The project went back to a checkpoint. What was brought in after that is not in it any more: `is_undone` says so of the
/// checkpoint that was saved just before.
pub(crate) async fn went_back(
    state: &Arc<Shared>,
    project: PathBuf,
    is_undone: impl Fn(&str) -> bool + Send + 'static,
) {
    let forgets = move |state: &Arc<Shared>| {
        let (data, project) = (data(state)?, canonical(&project));
        let is_gone = |branch: &Branch| {
            let before = branch.kept.as_ref().map(|kept| &kept["checkpoint"]);
            before.and_then(Value::as_str).is_some_and(&is_undone)
        };
        for id in file::ids(&data) {
            let group = read(state, &data, &id).filter(|group| group.project == project);
            if group.is_some_and(|group| group.branches.iter().any(is_gone)) {
                note(state, &id, |group| {
                    let branches = group.branches.iter_mut();
                    for branch in branches.filter(|branch| is_gone(branch)) {
                        branch.kept = None;
                    }
                })?;
            }
        }
        Ok(())
    };
    // The files are back all the same.
    if let Err(why) = blocking(state, forgets).await {
        let why = why.message;
        tracing::warn!(why, "that a branch was taken out again is not written down");
    }
}

/// Writes something down about the group `id`, also while it works.
fn note(state: &Arc<Shared>, id: &str, put: impl Fn(&mut Group)) -> Answer<()> {
    let at_work: Option<Arc<AtWork>> = state.debugger.branches.at_work(id);
    if at_work.is_some_and(|at_work| at_work.ask(&put).is_some()) {
        return Ok(());
    }
    let failed = |error: std::io::Error| {
        let status = StatusCode::INTERNAL_SERVER_ERROR;
        Refusal::new(status, "branch_failed", error.to_string())
    };
    let folder = file::folder(&data(state)?, id).ok_or_else(no_group)?;
    let held = file::hold(&folder, file::PATIENCE).map_err(failed)?;
    let busy = || {
        Refusal::new(
            StatusCode::CONFLICT,
            "still_working",
            "Something else has it.",
        )
    };
    let _held = held.ok_or_else(busy)?;
    let mut group = file::read(&folder).ok_or_else(no_group)?;
    put(&mut group);
    file::save(&folder, &group).map_err(failed)?;
    state.debugger.branches.tell();
    Ok(())
}
