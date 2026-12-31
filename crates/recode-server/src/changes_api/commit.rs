//! The Commit button: everything that is uncommitted, as Ship commits it ([`ship_commit`]).

use super::checkpoints::{self, Answer, bad_request, parsed, refusal, to_the_end};
use super::git::current_branch;
use super::plain;
use super::view::{Wanted, collect_changes_fast};
use crate::chat_visuals_assets::ship_api::ship_commit;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const MAX_MESSAGE_BYTES: usize = 200;

#[derive(Debug, Deserialize)]
struct CommitRequest {
    message: String,
}

pub(crate) async fn commit_changes(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let shared = state.clone();
    let (status, answer) = to_the_end(async move {
        commit_everything(&shared, &body)
            .await
            .unwrap_or_else(|refused| refused)
    })
    .await;
    json_response(&state, status, answer)
}

/// Waits for a rewind that is under way, or the commit would have a half of it. Messages go to the agent meanwhile.
pub(super) async fn commit_everything(state: &Shared, body: &[u8]) -> Result<Answer, Answer> {
    let asked: CommitRequest = parsed(body, "Missing commit message.")?;
    let message = asked.message.trim();
    if message.is_empty()
        || message.len() > MAX_MESSAGE_BYTES
        || message.chars().any(char::is_control)
    {
        return Err(bad_request(
            "Commit message must be 1..=200 clean characters.",
        ));
    }
    let project = state.current_project();
    plain::refuse_without_repository(state, &project, "Nothing was committed").await?;
    let Some(_one) = state.files_gate.one_soon().await else {
        return Err(checkpoints::files_busy());
    };
    let shipped = ship_commit::commit_here(&project, message).await;
    let shipped = shipped.map_err(|stopped| {
        let message = redact_string(&stopped.message).0;
        refusal(stopped.status, stopped.error, &message)
    })?;
    let left_out = redact_string(shipped.left_out().trim()).0;
    if !shipped.committed {
        let said = redact_string(&shipped.said()).0;
        let message = format!("{said}. {left_out}");
        return Err(refusal(
            StatusCode::BAD_REQUEST,
            "nothing_to_commit",
            message.trim(),
        ));
    }
    let checkpoints = checkpoints::listed(state, &project).await;
    let left = collect_changes_fast(&project, &Wanted::List).await;
    let (files, more) = left
        .ok()
        .flatten()
        .map(|left| (left.files, left.more))
        .unwrap_or_default();
    let answer = json!({
        "is_git_repo": true,
        "branch": current_branch(&project).await,
        "committed": true,
        "commit_sha": shipped.sha.unwrap_or_default(),
        "left_out": left_out,
        "project": project.to_string_lossy(),
        "files": files,
        "more_omitted": more > 0,
        "more": more,
        "checkpoints": checkpoints,
    });
    Ok((StatusCode::OK, answer))
}
