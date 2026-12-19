//! `⚡ 2x Parallel Bake-Off` API (`/api/bakeoff`, `/api/bakeoff/{id}`,
//! `/api/bakeoff/{id}/preview/{side}/{*path}`, `/api/bakeoff/{id}/apply`).
//!
//! Forks two isolated Git worktrees concurrently (e.g. Claude vs Gemini, or two design/architecture
//! directions), serves live side-by-side web previews from both worktrees simultaneously, computes
//! per-variant diff & verification metrics, and applies the chosen winner into the workspace.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

#[path = "bakeoff_preview.rs"]
mod bakeoff_preview;
use bakeoff_preview::{copy_worktree_to_workspace, serve_worktree_file};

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

fn load_records(state: &Shared) -> Vec<BakeoffRecord> {
    let Some(path) = store_path(state) else {
        return Vec::new();
    };
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<BakeoffRecord>>(&bytes).unwrap_or_default()
}

fn save_records(state: &Shared, records: &[BakeoffRecord]) {
    let Some(path) = store_path(state) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(payload) = serde_json::to_vec_pretty(records) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, payload).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
}

fn update_record(state: &Shared, id: &str, mut f: impl FnMut(&mut BakeoffRecord)) {
    let mut all = load_records(state);
    if let Some(rec) = all.iter_mut().find(|r| r.id == id) {
        f(rec);
        save_records(state, &all);
    }
}

async fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("git failed: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

async fn ensure_git_base_sha(project: &Path, bake_id: &str) -> Result<String, String> {
    if !project.join(".git").exists() {
        run_git(project, &["init"]).await?;
        let _ = run_git(project, &["config", "user.email", "recode@local"]).await;
        let _ = run_git(project, &["config", "user.name", "Recodeing"]).await;
        let _ = run_git(project, &["add", "-A"]).await;
        let _ = run_git(
            project,
            &[
                "commit",
                "--allow-empty",
                "-m",
                "Initial workspace snapshot",
            ],
        )
        .await;
    }
    let head = match run_git(project, &["rev-parse", "HEAD"]).await {
        Ok(h) => h,
        Err(_) => {
            let _ = run_git(project, &["config", "user.email", "recode@local"]).await;
            let _ = run_git(project, &["config", "user.name", "Recodeing"]).await;
            let _ = run_git(project, &["add", "-A"]).await;
            run_git(
                project,
                &[
                    "commit",
                    "--allow-empty",
                    "-m",
                    "Initial workspace snapshot",
                ],
            )
            .await?;
            run_git(project, &["rev-parse", "HEAD"]).await?
        }
    };

    // Zero-mutation dirty snapshot via temporary GIT_INDEX_FILE so uncommitted edits are in both variants.
    let tmp_idx = std::env::temp_dir().join(format!("recode-bake-idx-{bake_id}"));
    let real_idx = run_git(project, &["rev-parse", "--git-path", "index"])
        .await
        .map(|rel| {
            let p = PathBuf::from(&rel);
            if p.is_absolute() { p } else { project.join(p) }
        })
        .unwrap_or_else(|_| project.join(".git").join("index"));
    if real_idx.is_file() {
        let _ = fs::copy(&real_idx, &tmp_idx);
    }
    let idx_str = tmp_idx.to_string_lossy().into_owned();
    let _ = Command::new("git")
        .arg("-C")
        .arg(project)
        .args(["add", "-A"])
        .env("GIT_INDEX_FILE", &idx_str)
        .stdin(Stdio::null())
        .status()
        .await;
    let tree_out = Command::new("git")
        .arg("-C")
        .arg(project)
        .arg("write-tree")
        .env("GIT_INDEX_FILE", &idx_str)
        .stdin(Stdio::null())
        .output()
        .await;
    let _ = fs::remove_file(&tmp_idx);
    if let Ok(t) = tree_out
        && t.status.success()
    {
        let tree_sha = String::from_utf8_lossy(&t.stdout).trim().to_owned();
        let head_tree = run_git(project, &["rev-parse", "HEAD^{tree}"])
            .await
            .unwrap_or_default();
        if !tree_sha.is_empty()
            && tree_sha != head_tree
            && let Ok(snap) = run_git(
                project,
                &[
                    "commit-tree",
                    &tree_sha,
                    "-p",
                    &head,
                    "-m",
                    "Bake-off dirty workspace snapshot",
                ],
            )
            .await
        {
            return Ok(snap);
        }
    }
    Ok(head)
}

async fn refresh_variant_metrics(wt: &Path, base_sha: &str, v: &mut VariantState) {
    v.has_web_preview = wt.join("index.html").is_file()
        || wt.join("public/index.html").is_file()
        || wt.join("dist/index.html").is_file();

    let mut changed = Vec::new();
    if let Ok(status_out) = run_git(wt, &["status", "--porcelain"]).await {
        for line in status_out.lines() {
            if line.len() > 3 {
                changed.push(line[3..].trim().to_owned());
            }
        }
    }
    if let Ok(committed) = run_git(wt, &["diff", "--name-only", base_sha]).await {
        for f in committed.lines() {
            let trimmed = f.trim().to_owned();
            if !trimmed.is_empty() && !changed.contains(&trimmed) {
                changed.push(trimmed);
            }
        }
    }
    changed.sort();
    v.files_changed = changed;

    let mut ins = 0u64;
    let mut del = 0u64;
    if let Ok(numstat) = run_git(wt, &["diff", "--numstat", base_sha]).await {
        for line in numstat.lines() {
            let mut parts = line.split_whitespace();
            if let (Some(a), Some(d)) = (parts.next(), parts.next()) {
                ins = ins.saturating_add(a.parse::<u64>().unwrap_or(0));
                del = del.saturating_add(d.parse::<u64>().unwrap_or(0));
            }
        }
    }
    v.insertions = ins;
    v.deletions = del;
}

async fn list_bakeoffs(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let mut records = load_records(&state);
    records.reverse();
    records.truncate(15);
    json_response(&state, StatusCode::OK, json!({ "bakeoffs": records }))
}

async fn get_bakeoff(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let mut all = load_records(&state);
    let Some(pos) = all.iter().position(|r| r.id == id) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "not_found" }),
        );
    };
    let wt_a = PathBuf::from(&all[pos].variant_a.worktree_dir);
    let wt_b = PathBuf::from(&all[pos].variant_b.worktree_dir);
    let base_sha = all[pos].base_sha.clone();
    if wt_a.is_dir() {
        refresh_variant_metrics(&wt_a, &base_sha, &mut all[pos].variant_a).await;
    }
    if wt_b.is_dir() {
        refresh_variant_metrics(&wt_b, &base_sha, &mut all[pos].variant_b).await;
    }
    let updated = all[pos].clone();
    save_records(&state, &all);
    json_response(&state, StatusCode::OK, json!({ "bakeoff": updated }))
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

    let project = state.current_project();
    let id = format!("bake_{}", random_short_id());
    let base_sha = match ensure_git_base_sha(&project, &id).await {
        Ok(s) => s,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "git_init_failed", "message": e }),
            );
        }
    };

    let root_wt = std::env::temp_dir().join("recode-bakeoffs").join(&id);
    let _ = fs::create_dir_all(&root_wt);
    let wt_a = root_wt.join("a");
    let wt_b = root_wt.join("b");
    let branch_a = format!("bakeoff/{id}-a");
    let branch_b = format!("bakeoff/{id}-b");

    for (wt, br) in [(&wt_a, &branch_a), (&wt_b, &branch_b)] {
        if let Err(e) = run_git(
            &project,
            &[
                "worktree",
                "add",
                "-B",
                br,
                &wt.to_string_lossy(),
                &base_sha,
            ],
        )
        .await
        {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "worktree_failed", "message": e }),
            );
        }
    }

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
        log_tail: String::new(),
    };
    refresh_variant_metrics(&wt_a, &base_sha, &mut var_a).await;
    refresh_variant_metrics(&wt_b, &base_sha, &mut var_b).await;

    let record = BakeoffRecord {
        id: id.clone(),
        prompt: prompt.clone(),
        project_path: project.to_string_lossy().into_owned(),
        base_sha: base_sha.clone(),
        verify_command: req.verify_command.clone(),
        created_unix: now_unix(),
        applied_winner: None,
        variant_a: var_a,
        variant_b: var_b,
    };

    let mut all = load_records(&state);
    all.push(record.clone());
    save_records(&state, &all);

    if should_spawn {
        for (side_is_a, wt, spec) in [(true, wt_a, spec_a), (false, wt_b, spec_b)] {
            let st = state.clone();
            let bid = id.clone();
            let base = base_sha.clone();
            let user_prompt = prompt.clone();
            let verify_cmd = req.verify_command.clone();
            tokio::spawn(async move {
                run_variant_worker(st, bid, side_is_a, wt, base, spec, user_prompt, verify_cmd)
                    .await;
            });
        }
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "bakeoff": record }),
    )
}

#[allow(clippy::too_many_arguments)]
async fn run_variant_worker(
    state: Arc<Shared>,
    bake_id: String,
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
    let mut cmd = Command::new(&state.config.executable);
    cmd.args(["--full-auto", "--no-push"]);
    if let Some(ref p) = spec.provider
        && !p.trim().is_empty()
    {
        cmd.args(["--provider", p.trim()]);
    }
    if let Some(ref m) = spec.model
        && !m.trim().is_empty()
    {
        cmd.args(["--model", m.trim()]);
    }
    cmd.arg("-p")
        .arg(&full_prompt)
        .current_dir(&wt)
        .stdin(Stdio::null());

    let out = cmd.output().await;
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
        let vres = Command::new("sh")
            .args(["-lc", vcmd.trim()])
            .current_dir(&wt)
            .stdin(Stdio::null())
            .status()
            .await;
        verified = Some(vres.is_ok_and(|s| s.success()));
    }

    // Commit worktree edits onto its dedicated bakeoff branch so File Tour can inspect it too.
    let _ = run_git(&wt, &["add", "-A"]).await;
    let _ = run_git(&wt, &["commit", "-m", &format!("Bake-off {}", spec.label)]).await;

    let elapsed = started.elapsed().as_millis() as u64;
    let mut temp_state = VariantState {
        side: if side_is_a { "a".into() } else { "b".into() },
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
        log_tail: redacted_tail,
    };
    refresh_variant_metrics(&wt, &base_sha, &mut temp_state).await;

    update_record(&state, &bake_id, |rec| {
        let target = if side_is_a {
            &mut rec.variant_a
        } else {
            &mut rec.variant_b
        };
        target.status = temp_state.status.clone();
        target.duration_ms = temp_state.duration_ms;
        target.verified = temp_state.verified;
        target.has_web_preview = temp_state.has_web_preview;
        target.files_changed = temp_state.files_changed.clone();
        target.insertions = temp_state.insertions;
        target.deletions = temp_state.deletions;
        target.log_tail = temp_state.log_tail.clone();
    });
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
    let all = load_records(&state);
    let Some(rec) = all.iter().find(|r| r.id == id).cloned() else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "not_found" }),
        );
    };
    let chosen = if side == "a" {
        &rec.variant_a
    } else {
        &rec.variant_b
    };
    let wt_path = PathBuf::from(&chosen.worktree_dir);
    if !wt_path.is_dir() {
        return json_response(
            &state,
            StatusCode::GONE,
            json!({ "error": "worktree_missing" }),
        );
    }
    let project = state.current_project();
    let files = match copy_worktree_to_workspace(&wt_path, &project) {
        Ok(f) => f,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "apply_failed", "message": e }),
            );
        }
    };
    update_record(&state, &id, |r| r.applied_winner = Some(side.clone()));
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "applied": true,
            "winner": side,
            "branch": chosen.branch,
            "files_applied": files.len(),
        }),
    )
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
    let all = load_records(state);
    let Some(rec) = all.iter().find(|r| r.id == id) else {
        return status_response(state, StatusCode::NOT_FOUND);
    };
    let wt_str = match side {
        "a" => &rec.variant_a.worktree_dir,
        "b" => &rec.variant_b.worktree_dir,
        _ => return status_response(state, StatusCode::BAD_REQUEST),
    };
    serve_worktree_file(state, headers, id, side, wt_str, raw_rel)
}
