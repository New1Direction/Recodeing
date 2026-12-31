//! `⚡ 2x Parallel Bake-Off` API (`/api/bakeoff`, `/api/bakeoff/{id}`,
//! `/api/bakeoff/{id}/preview/{side}/{*path}`, `/api/bakeoff/{id}/apply`).
//!
//! Forks two isolated Git worktrees concurrently (e.g. Claude vs Gemini, or two design/architecture
//! directions), serves live side-by-side web previews from both worktrees simultaneously, computes
//! per-variant diff & verification metrics, and brings what the chosen winner changed into the workspace
//! ([`keep_winner`]).
//!
//! A damaged file of bake-offs is left as it is, and every request here answers with what is wrong.

use crate::changes_api::winner::{Answer, Winner, is_same_folder, keep_winner, to_the_end};
use crate::folder_copies;
use crate::state_reply::{Refusal, respond};
use crate::worktree_api::read_worktree_diff_detail;
use crate::worktree_commit::{OWN_NAME, commit_all};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_core::Coded;
use recode_ext::state_file::{StateFile, StateFileError, Store};
use recode_gate::programs;
use recode_tape::checkout::{git_command_in, said_by};
use recode_tape::redact::redact_string;
use recode_tools::HeldFolder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

#[path = "bakeoff_preview.rs"]
mod bakeoff_preview;
use bakeoff_preview::serve_worktree_file;

/// A variant works until it is done. It ends with the dashboard.
const NO_LIMIT: Duration = Duration::MAX;
/// How long the check of a variant may take. One that takes longer has not passed.
const CHECK_LIMIT: Duration = Duration::from_secs(600);
const MAX_BODY_BYTES: usize = 24 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct VariantSpec {
    label: String,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    style_hint: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct VariantState {
    side: String,
    spec: VariantSpec,
    branch: String,
    worktree_dir: String,
    status: String,
    duration_ms: u64,
    verified: Option<bool>,
    has_web_preview: bool,
    files_changed: Vec<String>,
    insertions: u64,
    deletions: u64,
    /// Why Git could not tell what changed when it was asked last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    changes_unknown: Option<String>,
    log_tail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BakeoffRecord {
    id: String,
    prompt: String,
    project_path: String,
    base_sha: String,
    verify_command: Option<String>,
    created_unix: u64,
    applied_winner: Option<String>,
    /// What is in neither copy of the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    variant_a: VariantState,
    variant_b: VariantState,
}

#[derive(Debug, Deserialize)]
struct StartBakeoffReq {
    prompt: String,
    #[serde(default)]
    variant_a: Option<VariantSpec>,
    #[serde(default)]
    variant_b: Option<VariantSpec>,
    #[serde(default)]
    verify_command: Option<String>,
    #[serde(default)]
    auto_run: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ApplyWinnerReq {
    winner: String,
    /// What the answer called `anyway` when the person had changed the same files: they may be replaced.
    #[serde(default)]
    anyway: Option<String>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/bakeoff", get(list_bakeoffs).post(start_bakeoff))
        .route("/api/bakeoff/{id}", get(get_bakeoff))
        .route("/api/bakeoff/{id}/apply", post(apply_winner))
        .route("/api/bakeoff/{id}/preview/{side}", get(preview_root))
        .route("/api/bakeoff/{id}/preview/{side}/", get(preview_root))
        .route(
            "/api/bakeoff/{id}/preview/{side}/{*path}",
            get(preview_path),
        )
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_short_id() -> String {
    let mut buf = [0u8; 6];
    if let Ok(mut f) = fs::File::open("/dev/urandom")
        && f.read_exact(&mut buf).is_ok()
    {
        return hex::encode(buf);
    }
    format!("{:012x}", now_unix())
}

fn store_path(state: &Shared) -> Option<PathBuf> {
    Some(state.resolve_dirs()?.data.join("bakeoffs.json"))
}

pub(crate) fn store(state: &Shared) -> Option<Store> {
    let file = StateFile::private(store_path(state)?);
    Some(Store::of::<Vec<BakeoffRecord>>("the bake-offs", file))
}

fn load_records(state: &Shared) -> Result<Vec<BakeoffRecord>, StateFileError> {
    store_path(state).map_or(Ok(Vec::new()), |path| StateFile::private(path).read())
}

fn change_records<R>(
    state: &Shared,
    change: impl FnOnce(&mut Vec<BakeoffRecord>) -> Result<R, Refusal>,
) -> Result<R, Refusal> {
    let path = store_path(state).ok_or(Refusal::NoFolder)?;
    StateFile::private(path).update(change)
}

fn not_found() -> Refusal {
    Refusal::new(StatusCode::NOT_FOUND, "not_found")
}

fn find_record(state: &Shared, id: &str) -> Result<BakeoffRecord, Refusal> {
    let mut all = load_records(state)?.into_iter();
    all.find(|record| record.id == id).ok_or_else(not_found)
}

/// Changes one bake-off as the file holds it now, and returns it.
fn update_record(
    state: &Shared,
    id: &str,
    change: impl FnOnce(&mut BakeoffRecord),
) -> Result<BakeoffRecord, Refusal> {
    change_records(state, |all| {
        let record = all.iter_mut().find(|record| record.id == id);
        let record = record.ok_or_else(not_found)?;
        change(record);
        Ok(record.clone())
    })
}

#[path = "bakeoff_base.rs"]
mod bakeoff_base;
use bakeoff_base::{add_worktrees, drop_worktrees, ensure_git_base_sha};

/// Not `worktree_commit::git`: Git can name the reason after a warning for each file, and that would cut it off.
async fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = Command::from(git_command_in(dir));
    command.args(args);
    finish(command).await
}

async fn finish(mut command: Command) -> Result<String, String> {
    let out = command
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("git failed: {e}"))?;
    match out.status.success() {
        true => Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned()),
        false => Err(said_by(&out)),
    }
}

async fn refresh_variant_metrics(project: &Path, wt: &Path, base_sha: &str, v: &mut VariantState) {
    v.has_web_preview = wt.join("index.html").is_file()
        || wt.join("public/index.html").is_file()
        || wt.join("dist/index.html").is_file();

    match read_worktree_diff_detail(project, wt, Some(base_sha)).await {
        Ok((files, _, _, added, removed)) => {
            v.files_changed = files;
            v.insertions = added;
            v.deletions = removed;
            v.changes_unknown = None;
        }
        // The numbers stay as they were seen last.
        Err(why) => v.changes_unknown = Some(redact_string(&why).0),
    }
}

fn keep_metrics(held: &mut VariantState, fresh: VariantState) {
    held.has_web_preview = fresh.has_web_preview;
    held.files_changed = fresh.files_changed;
    held.insertions = fresh.insertions;
    held.deletions = fresh.deletions;
    held.changes_unknown = fresh.changes_unknown;
}

/// Keeps what was measured, unless the worker has finished since and saved newer metrics.
fn refresh_metrics(held: &mut VariantState, seen: VariantState) {
    if held.status == seen.status {
        keep_metrics(held, seen);
    }
}

/// A bake-off as the page gets it. The winner of one that is not of the open project cannot be kept here.
fn shown(state: &Shared, record: &BakeoffRecord) -> Value {
    let mut shown = json!(record);
    let is_of_it = is_same_folder(Path::new(&record.project_path), &state.current_project());
    shown["is_of_open_project"] = json!(is_of_it);
    shown
}

async fn list_bakeoffs(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let listed = load_records(&state).map(|mut records| {
        records.reverse();
        records.truncate(15);
        let seen = records.iter().map(|record| shown(&state, record));
        json!({ "bakeoffs": seen.collect::<Vec<Value>>() })
    });
    respond(&state, listed.map_err(Refusal::from))
}

async fn get_bakeoff(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let refreshed = refreshed_record(&state, &id).await;
    let shown = refreshed.map(|record| json!({ "bakeoff": shown(&state, &record) }));
    respond(&state, shown)
}

/// The bake-off with its metrics measured again. Measuring takes a while, so only the metrics are
/// saved.
async fn refreshed_record(state: &Shared, id: &str) -> Result<BakeoffRecord, Refusal> {
    let mut seen = find_record(state, id)?;
    let project = PathBuf::from(&seen.project_path);
    for variant in [&mut seen.variant_a, &mut seen.variant_b] {
        let worktree = PathBuf::from(&variant.worktree_dir);
        if worktree.is_dir() {
            refresh_variant_metrics(&project, &worktree, &seen.base_sha, variant).await;
        }
    }
    update_record(state, id, |held| {
        refresh_metrics(&mut held.variant_a, seen.variant_a);
        refresh_metrics(&mut held.variant_b, seen.variant_b);
    })
}

async fn start_bakeoff(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "body_too_large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<StartBakeoffReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_json" }),
        );
    };
    let prompt = req.prompt.trim().to_owned();
    if prompt.is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "empty_prompt" }),
        );
    }

    // Asked before anything is made for a bake-off that could not be recorded.
    if let Err(error) = load_records(&state) {
        return Refusal::from(error).answer(&state);
    }
    let project = state.current_project();
    let id = format!("bake_{}", random_short_id());
    let work = match state.work_dir() {
        Ok(dir) => dir,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "not_started", "message": e.to_string() }),
            );
        }
    };
    let mut note = None;
    let base_sha = match folder_copies::ready(&state, &project).await {
        Ok(folder_copies::Start {
            kept: Some(kept),
            note: left_out,
        }) => {
            note = left_out;
            Ok(kept)
        }
        Ok(_) => ensure_git_base_sha(&project, &work, &id).await,
        Err(why) => {
            let message = format!(
                "Nothing was started: {why}. One agent at a time can work in the folder itself, from the chat."
            );
            let answer = json!({ "error": why.code(), "message": message });
            return json_response(&state, StatusCode::CONFLICT, answer);
        }
    };
    let base_sha = match base_sha {
        Ok(s) => s,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "not_started", "message": e }),
            );
        }
    };

    let made = add_worktrees(&std::env::temp_dir(), &project, &id, &base_sha).await;
    let sides = match made {
        Ok(sides) => sides,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "worktree_failed", "message": e }),
            );
        }
    };
    let [(wt_a, branch_a), (wt_b, branch_b)] = sides.clone();

    let spec_a = req.variant_a.unwrap_or(VariantSpec {
        label: "Variant A · Clean Craft".into(),
        provider: None,
        model: None,
        style_hint: Some("Prioritize crisp hierarchy, minimal surgical code, and clean UX.".into()),
    });
    let spec_b = req.variant_b.unwrap_or(VariantSpec {
        label: "Variant B · Bold Interactive".into(),
        provider: None,
        model: None,
        style_hint: Some(
            "Prioritize rich interactive polish, tactile micro-interactions, and visual depth."
                .into(),
        ),
    });

    let should_spawn = req
        .auto_run
        .unwrap_or(state.config.intro.mode != "demo" && state.config.executable.is_file());
    let init_status = if should_spawn { "RUNNING" } else { "READY" };

    let mut var_a = VariantState {
        side: "a".into(),
        spec: spec_a.clone(),
        branch: branch_a,
        worktree_dir: wt_a.to_string_lossy().into_owned(),
        status: init_status.into(),
        duration_ms: 0,
        verified: None,
        has_web_preview: wt_a.join("index.html").is_file(),
        files_changed: Vec::new(),
        insertions: 0,
        deletions: 0,
        changes_unknown: None,
        log_tail: String::new(),
    };
    let mut var_b = VariantState {
        side: "b".into(),
        spec: spec_b.clone(),
        branch: branch_b,
        worktree_dir: wt_b.to_string_lossy().into_owned(),
        status: init_status.into(),
        duration_ms: 0,
        verified: None,
        has_web_preview: wt_b.join("index.html").is_file(),
        files_changed: Vec::new(),
        insertions: 0,
        deletions: 0,
        changes_unknown: None,
        log_tail: String::new(),
    };
    refresh_variant_metrics(&project, &wt_a, &base_sha, &mut var_a).await;
    refresh_variant_metrics(&project, &wt_b, &base_sha, &mut var_b).await;

    let record = BakeoffRecord {
        id: id.clone(),
        prompt: prompt.clone(),
        project_path: project.to_string_lossy().into_owned(),
        base_sha: base_sha.clone(),
        verify_command: req.verify_command.clone(),
        created_unix: now_unix(),
        applied_winner: None,
        note,
        variant_a: var_a,
        variant_b: var_b,
    };

    let saved = change_records(&state, |all| {
        all.push(record.clone());
        Ok(())
    });
    if let Err(refusal) = saved {
        // Nobody would find them.
        drop_worktrees(&project, &sides).await;
        return refusal.answer(&state);
    }

    if should_spawn {
        for (side_is_a, wt, spec) in [(true, wt_a, spec_a), (false, wt_b, spec_b)] {
            let st = state.clone();
            let bid = id.clone();
            let proj = project.clone();
            let base = base_sha.clone();
            let user_prompt = prompt.clone();
            let verify_cmd = req.verify_command.clone();
            tokio::spawn(async move {
                run_variant_worker(
                    st,
                    bid,
                    proj,
                    side_is_a,
                    wt,
                    base,
                    spec,
                    user_prompt,
                    verify_cmd,
                )
                .await;
            });
        }
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "bakeoff": shown(&state, &record) }),
    )
}

/// Whether `line` exits with 0 in `folder`. That is all of its answer: what it prints is not kept, and must not come out
/// where the dashboard writes, which is a log file in the Mac app. A server that it leaves running is not waited for.
async fn passes(line: &str, folder: &Path, limit: Duration) -> bool {
    let Ok(held) = HeldFolder::open(folder) else {
        return false;
    };
    let mut check = Command::new("sh");
    check.args(["-lc", line]).current_dir(&held);
    check.stdout(Stdio::null()).stderr(Stdio::null());
    let ended = programs::status_within(&mut check, limit).await;
    ended.is_ok_and(|status| status.success())
}

/// Runs the agent of a variant in `folder` until it ends.
async fn run_agent(
    state: &Shared,
    folder: &Path,
    spec: &VariantSpec,
    prompt: &str,
) -> Result<std::process::Output, String> {
    let agent = state.agent_in(folder).map_err(|error| error.to_string());
    let (mut agent, _held) = agent?;
    agent.args(["--full-auto", "--no-push"]);
    for (name, value) in [("--provider", &spec.provider), ("--model", &spec.model)] {
        if let Some(value) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            agent.args([name, value]);
        }
    }
    agent.args(["-p", prompt]);
    let ended = programs::output_within(&mut agent, NO_LIMIT).await;
    ended.map_err(|error| error.to_string())
}

#[allow(clippy::too_many_arguments)]
async fn run_variant_worker(
    state: Arc<Shared>,
    bake_id: String,
    project: PathBuf,
    side_is_a: bool,
    wt: PathBuf,
    base_sha: String,
    spec: VariantSpec,
    prompt: String,
    verify_cmd: Option<String>,
) {
    let started = Instant::now();
    let full_prompt = match &spec.style_hint {
        Some(h) if !h.trim().is_empty() => format!("{prompt}\n\nApproach guidance: {}", h.trim()),
        _ => prompt,
    };
    let out = run_agent(&state, &wt, &spec, &full_prompt).await;
    let ok = out.as_ref().is_ok_and(|o| o.status.success());
    let log_raw = match &out {
        Ok(o) => format!(
            "{}\n{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
        Err(e) => format!("Worker launch failed: {e}"),
    };
    let redacted_tail: String = redact_string(log_raw.trim())
        .0
        .chars()
        .rev()
        .take(1400)
        .collect::<String>()
        .chars()
        .rev()
        .collect();

    let mut verified = None;
    if let Some(ref vcmd) = verify_cmd
        && !vcmd.trim().is_empty()
    {
        verified = Some(passes(vcmd.trim(), &wt, CHECK_LIMIT).await);
    }

    // Commit worktree edits onto its dedicated bakeoff branch so File Tour can inspect it too.
    let side = if side_is_a { "a" } else { "b" };
    let branch = format!("bakeoff/{bake_id}-{side}");
    let not_committed = commit_variant(&project, &wt, &branch, &spec.label).await;
    let log_tail = redacted_tail + &not_committed.unwrap_or_default();

    let elapsed = started.elapsed().as_millis() as u64;
    let mut temp_state = VariantState {
        side: side.into(),
        spec,
        branch: String::new(),
        worktree_dir: wt.to_string_lossy().into_owned(),
        status: if ok {
            "COMPLETED".into()
        } else {
            "READY".into()
        },
        duration_ms: elapsed,
        verified,
        has_web_preview: false,
        files_changed: Vec::new(),
        insertions: 0,
        deletions: 0,
        changes_unknown: None,
        log_tail,
    };
    refresh_variant_metrics(&project, &wt, &base_sha, &mut temp_state).await;

    let saved = update_record(&state, &bake_id, |rec| {
        let target = if side_is_a {
            &mut rec.variant_a
        } else {
            &mut rec.variant_b
        };
        target.status.clone_from(&temp_state.status);
        target.duration_ms = temp_state.duration_ms;
        target.verified = temp_state.verified;
        target.log_tail.clone_from(&temp_state.log_tail);
        keep_metrics(target, temp_state);
    });
    if let Err(error) = saved {
        tracing::warn!(bakeoff = %bake_id, %error, "the result of a bake-off variant was not saved");
    }
}

/// Commits what a variant made. What the page shows below its output when that did not succeed.
async fn commit_variant(
    project: &Path,
    worktree: &Path,
    branch: &str,
    label: &str,
) -> Option<String> {
    let message = format!("Bake-off {label}");
    let committed = commit_all(project, worktree, branch, OWN_NAME, &message).await;
    let why = committed.err()?;
    Some(format!("\n\nNot committed on `{branch}`: {why}"))
}

async fn apply_winner(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Ok(req) = serde_json::from_slice::<ApplyWinnerReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_json" }),
        );
    };
    let side = req.winner.trim().to_ascii_lowercase();
    if side != "a" && side != "b" {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_winner" }),
        );
    }
    let rec = match find_record(&state, &id) {
        Ok(rec) => rec,
        Err(refusal) => return refusal.answer(&state),
    };
    let shared = state.clone();
    let (status, answer) =
        to_the_end(async move { applied(&shared, rec, side, req.anyway).await }).await;
    json_response(&state, status, answer)
}

/// Bring what the variant `side` changed into the project, and note that it was kept.
async fn applied(
    state: &Shared,
    rec: BakeoffRecord,
    side: String,
    anyway: Option<String>,
) -> Answer {
    let chosen = if side == "a" {
        &rec.variant_a
    } else {
        &rec.variant_b
    };
    let name = format!("variant {}", side.to_ascii_uppercase());
    if chosen.status == "RUNNING" {
        let message = format!("Wait until {name} is done. Nothing was changed.");
        let answer = json!({ "error": "variant_running", "message": message });
        return (StatusCode::CONFLICT, answer);
    }
    let folder = PathBuf::from(&chosen.worktree_dir);
    if !folder.is_dir() {
        let message = format!(
            "The folder of {name} is gone: the system cleans up temporary files. What was committed there \
             is in the branch `{}`. Nothing was changed.",
            chosen.branch
        );
        let answer = json!({ "error": "worktree_missing", "message": message });
        return (StatusCode::GONE, answer);
    }
    let winner = Winner {
        project: Path::new(&rec.project_path),
        folder: &folder,
        base: &rec.base_sha,
        name: &name,
        anyway: anyway.as_deref(),
    };
    let mut done = match keep_winner(state, winner).await {
        Ok(done) => done,
        Err(refused) => return refused,
    };
    done["applied"] = json!(true);
    done["winner"] = json!(side);
    done["branch"] = json!(chosen.branch);
    // The files are in the workspace by now, so the answer says that even when it is an error.
    match update_record(state, &rec.id, |record| record.applied_winner = Some(side)) {
        Ok(_) => (StatusCode::OK, done),
        Err(refusal) => refusal.into_answer(done),
    }
}

async fn preview_root(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, side)): AxumPath<(String, String)>,
) -> Response {
    serve_bakeoff_preview(&state, &headers, &id, &side, "index.html")
}

async fn preview_path(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, side, path)): AxumPath<(String, String, String)>,
) -> Response {
    let target = if path.trim().is_empty() || path.ends_with('/') {
        format!("{path}index.html")
    } else {
        path
    };
    serve_bakeoff_preview(&state, &headers, &id, &side, &target)
}

fn serve_bakeoff_preview(
    state: &Shared,
    headers: &HeaderMap,
    id: &str,
    side: &str,
    raw_rel: &str,
) -> Response {
    let all = match load_records(state) {
        Ok(all) => all,
        Err(error) => return Refusal::from(error).answer_visitor(state),
    };
    let Some(rec) = all.iter().find(|r| r.id == id) else {
        return status_response(state, StatusCode::NOT_FOUND);
    };
    let wt_str = match side {
        "a" => &rec.variant_a.worktree_dir,
        "b" => &rec.variant_b.worktree_dir,
        _ => return status_response(state, StatusCode::BAD_REQUEST),
    };
    // Its copies are elsewhere, and have the same files.
    if state.wide_at(Path::new(&rec.project_path)).is_some() {
        return crate::preview_files::Refused::HomeFolder.answer(state);
    }
    serve_worktree_file(state, headers, id, side, wt_str, raw_rel)
}

#[cfg(test)]
#[path = "bakeoff_loss_tests.rs"]
mod loss_tests;
#[cfg(all(test, unix))]
#[path = "bakeoff_swapped_tests.rs"]
mod swapped_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_measured_before_a_worker_finished_do_not_replace_its_own() {
        let variant = |status: &str, insertions: u64| -> VariantState {
            serde_json::from_value(json!({
                "side": "a", "spec": { "label": "A" }, "branch": "a", "worktree_dir": "a",
                "status": status, "duration_ms": 0, "verified": null, "has_web_preview": false,
                "files_changed": [], "insertions": insertions, "deletions": 0, "log_tail": ""
            }))
            .unwrap()
        };
        let mut held = variant("COMPLETED", 9);
        refresh_metrics(&mut held, variant("RUNNING", 1));
        assert_eq!(held.insertions, 9);
        refresh_metrics(&mut held, variant("COMPLETED", 4));
        assert_eq!(held.insertions, 4);
    }
}
