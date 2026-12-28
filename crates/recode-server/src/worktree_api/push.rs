//! Every push of the dashboard: `recode_tape::outgoing` looks at what it would send, away from the threads
//! that answer requests, and what is pushed is what was looked at.

use super::WorktreeThread;
use crate::{Shared, json_response};
use axum::http::StatusCode;
use axum::response::Response;
use recode_core::Coded;
use recode_tape::checkout::Checkout;
use recode_tape::outgoing::{self, Checked, OutgoingError, Public};
use recode_tools::HeldFolder;
use serde_json::json;
use std::path::Path;

/// Look at what a push of `rev` ([`outgoing::check`]) to `origin` would send, and push that. The branch
/// follows the one at `origin` then, as after `git push -u`.
pub(crate) async fn send(folder: &Path, rev: &str) -> Result<(), OutgoingError> {
    let rev = rev.to_owned();
    in_place(folder, move |folder| {
        let checked = outgoing::check(folder, &rev, "origin")?;
        checked.following().send()
    })
    .await
}

/// Project-anchored [`send`] for a worktree checkout (never reads `<worktree>/.git`).
pub(crate) async fn send_in(project: &Path, folder: &Path, rev: &str) -> Result<(), OutgoingError> {
    let (project, folder, rev) = (project.to_path_buf(), folder.to_path_buf(), rev.to_owned());
    aside(move || {
        let wt = Checkout::open_in_project(&project, &folder)
            .map_err(|why| OutgoingError::NotChecked(why.to_string()))?;
        let checked = outgoing::check_checkout(&wt, &rev, "origin")?;
        checked.following().send()
    })
    .await
}

/// [`outgoing::check_new`]. `public` has a file and a text in it for each text that may be sent.
pub(crate) async fn check_new(
    folder: &Path,
    name: &str,
    address: &str,
    public: &[(String, String)],
) -> Result<Checked, OutgoingError> {
    let (folder, public) = (folder.to_path_buf(), public.to_vec());
    let [name, address] = [name, address].map(str::to_owned);
    aside(move || {
        let public = public.iter().map(|(file, text)| Public { file, text });
        let public: Vec<_> = public.collect();
        outgoing::check_new(&folder, &name, &address, &public)
    })
    .await
}

/// The answer to a request for a push that was refused, failed or did not come to its end.
pub(crate) fn refusal(state: &Shared, refused: &OutgoingError) -> Response {
    let answer = json!({
        "ok": false,
        "error": refused.code(),
        "message": refused.to_string(),
        "retryable": refused.retryable(),
    });
    json_response(state, StatusCode::CONFLICT, answer)
}

/// Do in `project` what a plain `git push` does, and answer the request for it.
pub(crate) async fn push_plainly(state: &Shared, project: &Path) -> Response {
    let push = |folder: &Path| outgoing::check_default(folder)?.send_with_words();
    match in_place(project, push).await {
        Ok(said) => json_response(state, StatusCode::OK, json!({ "ok": true, "output": said })),
        Err(refused) => refusal(state, &refused),
    }
}

/// `work` in `folder` while that is held: what a link leads to that took its place is not pushed.
async fn in_place<T: Send + 'static>(
    folder: &Path,
    work: impl FnOnce(&Path) -> Result<T, OutgoingError> + Send + 'static,
) -> Result<T, OutgoingError> {
    let folder = folder.to_path_buf();
    aside(move || {
        let held = HeldFolder::open(&folder);
        let held = held.map_err(|why| OutgoingError::NotChecked(why.into()))?;
        work(held.as_ref())
    })
    .await
}

async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, OutgoingError> + Send + 'static,
) -> Result<T, OutgoingError> {
    let done = tokio::task::spawn_blocking(work).await;
    done.unwrap_or_else(|_| Err(OutgoingError::NotChecked("the check stopped".into())))
}

/// Refuse a pull request with a credential in what GitHub would show.
pub(crate) fn check_pull_request(title: &str, text: &str) -> Result<(), OutgoingError> {
    outgoing::check_texts(&[
        ("the title of the pull request", title),
        ("the text of the pull request", text),
    ])
}

/// What the pull request of `thread` says.
pub(super) fn text_of_pull_request(thread: &WorktreeThread) -> String {
    format!(
        "Automated PR from Recodeing Verified PR Inbox (`{branch}`).\n\n\
        - **Strategy:** `{strategy}`\n\
        - **Verification:** `{v_status}` ({v_cmd})\n\
        - **Diff Review:** `{r_status}` ({findings} findings)",
        branch = thread.branch,
        strategy = thread.strategy,
        v_status = thread.verify_status,
        v_cmd = thread.verify_command.as_deref().unwrap_or("none"),
        r_status = thread.review_status,
        findings = thread.review_findings.len(),
    )
}
