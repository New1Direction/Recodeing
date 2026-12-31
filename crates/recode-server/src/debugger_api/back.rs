//! Going back to a step of a chat: what that would do, what it changes in one file, and doing it.
//!
//! The recording says how the project's files were, and [`crate::changes_api::moment`] makes files of it again. The chat
//! and its recording stay as they are.
//!
//! # Limits
//!
//! - What a call did besides changing files of the project, such as a message that it sent, is only named.
//! - A file that something else changed too, between two calls of the chat, is not marked.

use super::viewed::{self, Looking, Viewed};
use super::{Answer, Refusal};
use crate::changes_api::moment::{
    Asked, Contents, NoCopy, Preview, Recorded, difference, go_back, preview,
};
#[cfg(test)]
use crate::changes_api::moment::{Missing, write_out_moment};
use crate::changes_api::{parsed_up_to, to_the_end};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_debugger::index::{Gap, Moment};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::path::{Component, Path as FilePath, PathBuf};
use std::sync::Arc;

/// How many calls that reached further than the project are named, and how many are counted.
const MOST_BEYOND: usize = 100;
const MOST_COUNTED: u32 = 10_000;
/// How many files or folders are named for one gap.
const MOST_NAMED: usize = 20;
/// The names of many files are longer than what other routes read, in bytes.
const MOST_BYTES: usize = 1024 * 1024;

/// What another part of the dashboard answers with.
pub(super) type Said = (StatusCode, Value);

impl From<Refusal> for Said {
    fn from(refusal: Refusal) -> Self {
        let said = json!({ "error": refusal.code, "message": refusal.message });
        (refusal.status, said)
    }
}

/// What the recording says about the moment before the event `id`, once all of it has been read.
pub(super) async fn recorded(viewed: Arc<Viewed>, id: i64) -> Answer<Recorded> {
    let ask = move |it: &mut Looking<'_>| {
        let moment = it.index.moment(id)?.ok_or_else(Refusal::no_event)?;
        let later = it
            .index
            .changed_since(&moment, it.take.project_root.as_ref())?;
        Ok((moment, later))
    };
    let (moment, later) = Arc::clone(&viewed).ask_all(ask).await?;
    let contents: Contents = Arc::new(move |held| viewed.content(held));
    Ok(Recorded {
        moment,
        later,
        contents,
    })
}

pub(super) async fn moment(
    State(state): State<Arc<Shared>>,
    Path((take, id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let (status, said) = told(&state, &take, id)
        .await
        .unwrap_or_else(|refused| refused);
    json_response(&state, status, said)
}

async fn told(state: &Arc<Shared>, take: &str, id: i64) -> Result<Said, Said> {
    let project = state.current_project();
    let viewed = viewed::open_in(state, take, &project).await?;
    viewed.is_no_branch()?;
    let recorded = recorded(Arc::clone(&viewed), id).await?;
    let from = recorded.moment.event;
    let beyond = viewed.ask(move |it| Ok(it.index.beyond(from, MOST_COUNTED)?));
    let beyond = beyond.await?;
    let moment = recorded.moment.clone();
    let preview = preview(state, &project, recorded).await?;
    let gaps = gaps(&moment, &preview);
    let first = beyond.iter().take(MOST_BEYOND);
    let first = first.map(|call| json!({ "event": call.event.id, "reach": call.reach }));
    let said = json!({
        "event": moment.event,
        "turn": moment.turn,
        "commit": moment.commit,
        // No gap, and nothing without a copy that the project does not still have as it was.
        "is_exact": gaps.is_empty(),
        "gaps": gaps,
        "changed": preview.changed,
        "changed_count": preview.changed_count,
        "touched_count": preview.touched_count,
        "beyond": first.collect::<Vec<_>>(),
        "beyond_count": beyond.len(),
        "why_not": preview.why_not,
    });
    Ok((StatusCode::OK, said))
}

/// What is not known about the files, one entry for each reason.
pub(super) fn gaps(moment: &Moment, preview: &Preview) -> Vec<Value> {
    let gap = |why: &str, text: &str, names: &[String], count: u64| {
        let names: Vec<&String> = names.iter().take(MOST_NAMED).collect();
        json!({ "why": why, "text": text, "paths": names, "count": count })
    };
    let (mut no_start, mut lost, mut more, mut calls) = (0, 0, 0, 0);
    let mut folders: Vec<String> = Vec::new();
    for found in &moment.gaps {
        match found {
            Gap::NoStart => no_start += 1,
            Gap::Folder(folder) if !folders.contains(folder) => folders.push(folder.clone()),
            Gap::Folder(_) => {}
            Gap::Files(count) => more += count,
            Gap::Call(_) => calls += 1,
            Gap::Lost => lost += 1,
        }
    }
    let without = &preview.without_copy;
    let of_folders = folders.len() as u64;
    let all = [
        (
            no_start,
            gap(
                "no_start",
                "Nobody wrote down how the files were as this turn began.",
                &[],
                no_start,
            ),
        ),
        (
            of_folders,
            gap(
                "folder",
                "What was in these folders could not be seen.",
                &folders,
                of_folders,
            ),
        ),
        (
            without.len() as u64,
            gap(
                "files",
                "There is no copy of what was in these files, and they are not as they were any more.",
                without,
                without.len() as u64,
            ),
        ),
        (
            more,
            gap(
                "files",
                "There were more files than the recording names.",
                &[],
                more,
            ),
        ),
        (
            calls,
            gap(
                "call",
                "Nobody looked at the files after these calls, so what they changed is not known.",
                &[],
                calls,
            ),
        ),
        (
            lost,
            gap(
                "lost",
                "A part of the recording is missing or damaged.",
                &[],
                lost,
            ),
        ),
        (
            u64::from(preview.is_forgotten),
            gap(
                "lost",
                "The project's Git has deleted a commit that files of this step were in.",
                &[],
                1,
            ),
        ),
    ];
    all.into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(_, gap)| gap)
        .collect()
}

#[derive(Deserialize)]
pub(super) struct WhichFile {
    path: String,
}

pub(super) async fn file(
    State(state): State<Arc<Shared>>,
    Path((take, id)): Path<(String, i64)>,
    Query(which): Query<WhichFile>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let said = of_file(&state, &take, id, &which.path).await;
    let (status, said) = said.unwrap_or_else(|refused| refused);
    json_response(&state, status, said)
}

async fn of_file(state: &Arc<Shared>, take: &str, id: i64, path: &str) -> Result<Said, Said> {
    let project = state.current_project();
    let viewed = viewed::open_in(state, take, &project).await?;
    viewed.is_no_branch()?;
    let recorded = recorded(viewed, id).await?;
    let Some(found) = difference(&project, recorded, path).await? else {
        let message = "This chat did not change this file after this step.";
        return Err(Refusal::new(StatusCode::NOT_FOUND, "file_not_found", message).into());
    };
    let (why, file) = match found {
        Ok(file) => (None, file),
        Err(why) => (Some(why), None),
    };
    let said = json!({
        "path": path,
        "unknown": why.map(NoCopy::code),
        "why": why.map(NoCopy::said),
        "file": file,
    });
    Ok((StatusCode::OK, said))
}

/// A word that is not known here is refused: without the names of files, all of them would go back.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    #[serde(default)]
    paths: Option<Vec<String>>,
    #[serde(default)]
    anyway: Option<String>,
}

pub(super) async fn restore(
    State(state): State<Arc<Shared>>,
    Path((take, id)): Path<(String, i64)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let shared = Arc::clone(&state);
    let work = async move {
        let went = goes_back(&shared, &take, id, &body).await;
        went.map_or_else(|refused| refused, |said| (StatusCode::OK, said))
    };
    // Also when the page is closed.
    let (status, said) = to_the_end(work).await;
    json_response(&state, status, said)
}

async fn goes_back(state: &Arc<Shared>, take: &str, id: i64, body: &[u8]) -> Result<Value, Said> {
    const WRONG: &str = "The request has `paths` and `anyway`, and nothing else.";
    let wanted: Map<String, Value> = parsed_up_to(MOST_BYTES, body, WRONG)?;
    let wanted: Wanted = serde_json::from_value(wanted.into()).map_err(|_| Refusal::bad(WRONG))?;
    let paths = wanted.paths.map(|paths| named(&paths)).transpose()?;
    let asked = Asked {
        paths,
        anyway: wanted.anyway,
    };
    let project = state.current_project();
    let viewed = viewed::open_in(state, take, &project).await?;
    viewed.is_no_branch()?;
    let read = async { Ok(recorded(viewed, id).await?) };
    go_back(state, &project, asked, read).await
}

/// The files of the project that `paths` name, each in the one way that the recording names it.
pub(super) fn named(paths: &[String]) -> Answer<Vec<PathBuf>> {
    let is_plain = |path: &&String| {
        let parts = FilePath::new(path).components();
        let names = parts.map(|part| match part {
            Component::Normal(name) => name
                .to_str()
                .filter(|name| !name.eq_ignore_ascii_case(".git") && !name.contains('\0')),
            _ => None,
        });
        let names: Option<Vec<&str>> = names.collect();
        names.is_some_and(|names| !names.is_empty() && names.join("/") == **path)
    };
    if paths.is_empty() || !paths.iter().all(|path| is_plain(&path)) {
        let message =
            "`paths` has the names of files in the project, or is left out for all of them.";
        return Err(Refusal::bad(message));
    }
    Ok(paths.iter().map(PathBuf::from).collect())
}

/// Write the project's files as they were before the event `id` of the chat `take` into the empty folder `into`. The
/// answer names those of which nobody has a copy.
#[cfg(test)]
pub(super) async fn write_out(
    state: &Arc<Shared>,
    take: &str,
    id: i64,
    into: &FilePath,
) -> Result<Vec<Missing>, Said> {
    let project = state.current_project();
    let viewed = viewed::open_in(state, take, &project).await?;
    viewed.is_no_branch()?;
    let recorded = recorded(viewed, id).await?;
    write_out_moment(state, &project, recorded, into).await
}
