//! Scheduled & on-demand background automations + unread Inbox API.
//!
//! Persists automations under `<project>/.recode/automations.json` and recent runs under
//! `<project>/.recode/automation_runs.json`, running interval triggers while the dashboard
//! server is open.
//!
//! The project file is untrusted: a cloned repository can ship one. The scheduler therefore runs
//! a shell command only when the person approved that exact command for that project from the
//! dashboard. Approvals are stored outside the project (`Dirs::automation_approvals_file`).
//!
//! Limits: approval binds the command text and the project path, not the programs the command
//! starts or the files it reads. Approved commands run unsandboxed with the user's permissions.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_AUTOMATIONS: usize = 32;
const MAX_RUNS: usize = 25;
const RUN_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_OUTPUT_BYTES: usize = 16 * 1024;
const MAX_APPROVALS: usize = 512;
const NEEDS_APPROVAL_STATUS: &str = "needs approval";

/// One approved shell command, bound to the project it was approved for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct CommandApproval {
    project: String,
    command: String,
}

fn project_key(project: &Path) -> String {
    fs::canonicalize(project)
        .unwrap_or_else(|_| project.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn approvals_file(state: &Shared) -> Option<PathBuf> {
    state
        .resolve_dirs()
        .map(|dirs| dirs.automation_approvals_file())
}

/// True only when this exact command was approved for this project. An unreadable or missing
/// approvals store means "not approved".
pub(crate) fn is_command_approved(state: &Shared, project: &Path, command: &str) -> bool {
    let Some(file) = approvals_file(state) else {
        return false;
    };
    let wanted = CommandApproval {
        project: project_key(project),
        command: command.to_string(),
    };
    load_json_list::<CommandApproval>(&file).contains(&wanted)
}

/// Record the person's approval of one command for one project.
pub(crate) fn approve_command(state: &Shared, project: &Path, command: &str) -> Result<(), String> {
    let file = approvals_file(state)
        .ok_or_else(|| "No data directory is available to record the approval.".to_string())?;
    let approval = CommandApproval {
        project: project_key(project),
        command: command.to_string(),
    };
    let existing = load_json_list::<CommandApproval>(&file);
    if existing.contains(&approval) {
        return Ok(());
    }
    let keep_from = (existing.len() + 1).saturating_sub(MAX_APPROVALS);
    let updated: Vec<CommandApproval> = existing
        .into_iter()
        .skip(keep_from)
        .chain(std::iter::once(approval))
        .collect();
    save_json_list(&file, &updated)
}

fn job_command(job: &Automation) -> Option<&str> {
    job.command.as_deref().filter(|s| !s.trim().is_empty())
}

/// A job without a command only lists directory names, so it needs no approval.
fn job_is_approved(state: &Shared, project: &Path, job: &Automation) -> bool {
    job_command(job).is_none_or(|command| is_command_approved(state, project, command))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Automation {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) prompt: String,
    #[serde(default)]
    pub(crate) command: Option<String>,
    pub(crate) schedule_label: String,
    pub(crate) interval_minutes: u64,
    pub(crate) enabled: bool,
    pub(crate) mode: String,
    pub(crate) last_run_at_ms: u64,
    pub(crate) last_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct AutomationRun {
    pub(crate) id: String,
    pub(crate) automation_id: String,
    pub(crate) automation_name: String,
    pub(crate) started_at_ms: u64,
    pub(crate) finished_at_ms: u64,
    pub(crate) status: String,
    pub(crate) summary: String,
    pub(crate) output: String,
    pub(crate) unread: bool,
}

#[derive(Default)]
pub(crate) struct AutomationManager {
    lock: Mutex<()>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn random_id(prefix: &str) -> String {
    let mut buf = [0_u8; 4];
    let _ = getrandom::fill(&mut buf);
    format!("{prefix}-{}", hex::encode(buf))
}

fn automations_file(project: &Path) -> PathBuf {
    project.join(".recode").join("automations.json")
}

fn runs_file(project: &Path) -> PathBuf {
    project.join(".recode").join("automation_runs.json")
}

fn load_json_list<T: for<'de> Deserialize<'de>>(path: &Path) -> Vec<T> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_json_list<T: Serialize>(path: &Path, items: &[T]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating directory: {e}"))?;
    }
    let body = serde_json::to_string_pretty(items).map_err(|e| format!("Serialize error: {e}"))?;
    fs::write(path, body).map_err(|e| format!("Write error: {e}"))
}

fn schedule_label_for(minutes: u64) -> String {
    match minutes {
        0 => "Manual".to_string(),
        1..=59 => format!("Every {minutes}m"),
        60 => "Hourly".to_string(),
        360 => "Every 6h".to_string(),
        1440 => "Daily".to_string(),
        _ if minutes.is_multiple_of(60) => format!("Every {}h", minutes / 60),
        _ => format!("Every {minutes}m"),
    }
}

fn starter_presets() -> Vec<serde_json::Value> {
    vec![
        json!({
            "id": "nightly-test-triage",
            "name": "Nightly Test Triage",
            "prompt": "Check project git status, run fast workspace checks, and summarize regressions.",
            "command": "git status -sb",
            "interval_minutes": 1440,
            "mode": "smart"
        }),
        json!({
            "id": "repo-health-audit",
            "name": "Repo Health & Diff Audit",
            "prompt": "Inspect uncommitted changes and flag risky patterns or missing tests.",
            "command": "git diff --stat",
            "interval_minutes": 360,
            "mode": "deep"
        }),
        json!({
            "id": "dependency-check",
            "name": "Dependency & Outdated Check",
            "prompt": "Inspect Cargo/package manifests and note stale dependencies or lockfile drift.",
            "command": "ls -la",
            "interval_minutes": 60,
            "mode": "rush"
        }),
    ]
}

fn bounded_redacted(raw: &str, max_bytes: usize) -> String {
    let clean = redact_string(raw).0;
    if clean.len() <= max_bytes {
        return clean;
    }
    let mut end = max_bytes;
    while end > 0 && !clean.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &clean[..end])
}

async fn execute_automation_job(project: &Path, job: &Automation) -> AutomationRun {
    let started = now_ms();
    let mut status = "ok".to_string();
    let summary;
    let mut output;

    if let Some(cmd_str) = job_command(job) {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(cmd_str).current_dir(project);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.kill_on_drop(true);
        match tokio::time::timeout(RUN_TIMEOUT, cmd.output()).await {
            Ok(Ok(out)) => {
                let text = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                output = bounded_redacted(text.trim(), MAX_OUTPUT_BYTES);
                if output.is_empty() {
                    output = "(command produced no output)".to_string();
                }
                if out.status.success() {
                    summary = format!("`{cmd_str}` exited 0 cleanly.");
                } else {
                    status = "failed".to_string();
                    summary = format!(
                        "`{cmd_str}` exited with status {}.",
                        out.status.code().unwrap_or(1)
                    );
                }
            }
            Ok(Err(err)) => {
                status = "failed".to_string();
                summary = format!("Failed to spawn command: {err}");
                output = summary.clone();
            }
            Err(_) => {
                status = "failed".to_string();
                summary = "Automation command timed out after 20s.".to_string();
                output = summary.clone();
            }
        }
    } else {
        let mut entries = Vec::new();
        if let Ok(rd) = fs::read_dir(project) {
            for ent in rd.flatten().take(12) {
                entries.push(ent.file_name().to_string_lossy().into_owned());
            }
        }
        entries.sort();
        summary = format!(
            "Scanned {} workspace entries for `{}`.",
            entries.len(),
            job.name
        );
        output = format!(
            "Prompt: {}\nMode: {}\nEntries: {}",
            job.prompt,
            job.mode,
            if entries.is_empty() {
                "(none)".to_string()
            } else {
                entries.join(", ")
            }
        );
    }

    AutomationRun {
        id: random_id("run"),
        automation_id: job.id.clone(),
        automation_name: job.name.clone(),
        started_at_ms: started,
        finished_at_ms: now_ms(),
        status,
        summary: bounded_redacted(&summary, 512),
        output,
        unread: true,
    }
}

pub(crate) async fn tick_due_automations(state: &Shared) {
    let project = state.current_project();
    let now = now_ms();
    let due: Vec<Automation> = {
        let _guard = state.automation_manager.lock.lock();
        load_json_list::<Automation>(&automations_file(&project))
            .into_iter()
            .filter(|a| {
                a.enabled
                    && a.interval_minutes > 0
                    && now.saturating_sub(a.last_run_at_ms)
                        >= a.interval_minutes.saturating_mul(60_000)
            })
            .collect()
    };
    for job in due {
        if !job_is_approved(state, &project, &job) {
            mark_needs_approval(state, &project, &job.id);
            continue;
        }
        let run = execute_automation_job(&project, &job).await;
        if let Ok(_guard) = state.automation_manager.lock.lock() {
            let mut list = load_json_list::<Automation>(&automations_file(&project));
            if let Some(target) = list.iter_mut().find(|a| a.id == job.id) {
                target.last_run_at_ms = run.finished_at_ms;
                target.last_status = run.status.clone();
            }
            let _ = save_json_list(&automations_file(&project), &list);

            let mut runs = load_json_list::<AutomationRun>(&runs_file(&project));
            runs.insert(0, run);
            runs.truncate(MAX_RUNS);
            let _ = save_json_list(&runs_file(&project), &runs);
        }
    }
}

/// Note once, in the project file, that a due job was skipped because its command is unapproved.
fn mark_needs_approval(state: &Shared, project: &Path, id: &str) {
    let Ok(_guard) = state.automation_manager.lock.lock() else {
        return;
    };
    let list = load_json_list::<Automation>(&automations_file(project));
    let already_marked = list
        .iter()
        .any(|a| a.id == id && a.last_status == NEEDS_APPROVAL_STATUS);
    if already_marked {
        return;
    }
    let updated: Vec<Automation> = list
        .into_iter()
        .map(|a| {
            if a.id == id {
                Automation {
                    last_status: NEEDS_APPROVAL_STATUS.to_string(),
                    ..a
                }
            } else {
                a
            }
        })
        .collect();
    // The skip itself is the safe outcome; a failed status note only loses the hint.
    let _ = save_json_list(&automations_file(project), &updated);
}

#[derive(Debug, Deserialize)]
struct UpsertAutomationRequest {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    interval_minutes: Option<u64>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    mode: Option<String>,
}

pub(crate) async fn list_automations(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let (automations, runs) = {
        let _guard = state.automation_manager.lock.lock();
        (
            load_json_list::<Automation>(&automations_file(&project)),
            load_json_list::<AutomationRun>(&runs_file(&project)),
        )
    };
    let unread_count = runs.iter().filter(|r| r.unread).count();
    let automations: Vec<serde_json::Value> = automations
        .iter()
        .map(|job| {
            let mut view = json!(job);
            view["approved"] = json!(job_is_approved(&state, &project, job));
            view
        })
        .collect();
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "automations": automations,
            "runs": runs,
            "unread_count": unread_count,
            "presets": starter_presets(),
        }),
    )
}

pub(crate) async fn save_automation(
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
            StatusCode::BAD_REQUEST,
            json!({ "error": "Request body too large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<UpsertAutomationRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON automation request" }),
        );
    };
    let project = state.current_project();
    let _guard = state.automation_manager.lock.lock();
    let mut list = load_json_list::<Automation>(&automations_file(&project));

    if let Some(existing_id) = req.id.as_deref().filter(|s| !s.trim().is_empty())
        && let Some(item) = list.iter_mut().find(|a| a.id == existing_id)
    {
        if let Some(name) = req.name.filter(|s| !s.trim().is_empty()) {
            item.name = name;
        }
        if let Some(prompt) = req.prompt.filter(|s| !s.trim().is_empty()) {
            item.prompt = prompt;
        }
        let command_sent = req.command.is_some();
        if command_sent {
            item.command = req.command.filter(|s| !s.trim().is_empty());
        }
        if let Some(mins) = req.interval_minutes {
            item.interval_minutes = mins;
            item.schedule_label = schedule_label_for(mins);
        }
        if let Some(en) = req.enabled {
            item.enabled = en;
        }
        if let Some(mode) = req.mode.filter(|s| !s.trim().is_empty()) {
            item.mode = mode;
        }
        let updated = item.clone();
        // Enabling or renaming a job that came with the project approves nothing: only a
        // request that carries the command text counts as the person choosing that command.
        if command_sent
            && let Some(command) = job_command(&updated)
            && let Err(err) = approve_command(&state, &project, command)
        {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": err }),
            );
        }
        if let Err(err) = save_json_list(&automations_file(&project), &list) {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": err }),
            );
        }
        return json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "automation": updated }),
        );
    }

    let name = req.name.unwrap_or_default().trim().to_string();
    let prompt = req.prompt.unwrap_or_default().trim().to_string();
    if name.is_empty()
        || (prompt.is_empty() && req.command.as_deref().is_none_or(|c| c.trim().is_empty()))
    {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Automation requires a name and prompt or command" }),
        );
    }
    let mins = req.interval_minutes.unwrap_or(0);
    let created = Automation {
        id: random_id("auto"),
        name,
        prompt: if prompt.is_empty() {
            "Run scheduled workspace check".to_string()
        } else {
            prompt
        },
        command: req.command.filter(|s| !s.trim().is_empty()),
        schedule_label: schedule_label_for(mins),
        interval_minutes: mins,
        enabled: req.enabled.unwrap_or(true),
        mode: req
            .mode
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "smart".to_string()),
        last_run_at_ms: 0,
        last_status: "idle".to_string(),
    };
    if let Some(command) = job_command(&created)
        && let Err(err) = approve_command(&state, &project, command)
    {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": err }),
        );
    }
    list.insert(0, created.clone());
    list.truncate(MAX_AUTOMATIONS);
    if let Err(err) = save_json_list(&automations_file(&project), &list) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": err }),
        );
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "automation": created }),
    )
}

pub(crate) async fn run_automation_now(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let target = {
        let _guard = state.automation_manager.lock.lock();
        load_json_list::<Automation>(&automations_file(&project))
            .into_iter()
            .find(|a| a.id == id)
    };
    let Some(job) = target else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Automation not found" }),
        );
    };

    // "Run now" is the person's own click on a row that shows the command, so it approves that
    // command for later scheduled runs. A failed record does not block this explicit run.
    let approval_warning =
        job_command(&job).and_then(|command| approve_command(&state, &project, command).err());

    let run = execute_automation_job(&project, &job).await;
    {
        let _guard = state.automation_manager.lock.lock();
        let mut list = load_json_list::<Automation>(&automations_file(&project));
        if let Some(item) = list.iter_mut().find(|a| a.id == id) {
            item.last_run_at_ms = run.finished_at_ms;
            item.last_status = run.status.clone();
        }
        let _ = save_json_list(&automations_file(&project), &list);

        let mut runs = load_json_list::<AutomationRun>(&runs_file(&project));
        runs.insert(0, run.clone());
        runs.truncate(MAX_RUNS);
        let _ = save_json_list(&runs_file(&project), &runs);
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "run": run, "approval_warning": approval_warning }),
    )
}

pub(crate) async fn mark_run_read(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let _guard = state.automation_manager.lock.lock();
    let mut runs = load_json_list::<AutomationRun>(&runs_file(&project));
    let mut found = false;
    for r in &mut runs {
        if r.id == run_id {
            r.unread = false;
            found = true;
        }
    }
    if !found {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Automation run not found" }),
        );
    }
    let _ = save_json_list(&runs_file(&project), &runs);
    json_response(&state, StatusCode::OK, json!({ "ok": true }))
}

pub(crate) async fn delete_automation(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let _guard = state.automation_manager.lock.lock();
    let mut list = load_json_list::<Automation>(&automations_file(&project));
    let before = list.len();
    list.retain(|a| a.id != id);
    if list.len() == before {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Automation not found" }),
        );
    }
    let _ = save_json_list(&automations_file(&project), &list);
    json_response(&state, StatusCode::OK, json!({ "ok": true }))
}
