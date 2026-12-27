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
//! People edit the project files by hand. One that is damaged is left as it is: requests that need it
//! answer with what is wrong, and the scheduler runs nothing until it is put right. The list of
//! automations is shown without the runs or the approvals when only those cannot be read.
//!
//! Limits: approval binds the command text and the project path, not the programs the command
//! starts or the files it reads. Approved commands require the offline OS sandbox.

use crate::state_reply::{Refusal, Trouble, error_view, respond};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_ext::state_file::{StateFile, StateFileError, Store};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

fn approvals_file(state: &Shared) -> Option<StateFile> {
    let dirs = state.resolve_dirs()?;
    Some(StateFile::private(dirs.automation_approvals_file()))
}

/// True only when this exact command was approved for this project.
pub(crate) fn is_command_approved(
    state: &Shared,
    project: &Path,
    command: &str,
) -> Result<bool, StateFileError> {
    let Some(file) = approvals_file(state) else {
        return Ok(false);
    };
    let wanted = CommandApproval {
        project: project_key(project),
        command: command.to_string(),
    };
    Ok(file.read::<Vec<CommandApproval>>()?.contains(&wanted))
}

/// Record the person's approval of one command for one project.
pub(crate) fn approve_command(
    state: &Shared,
    project: &Path,
    command: &str,
) -> Result<(), Refusal> {
    if is_command_approved(state, project, command)? {
        return Ok(());
    }
    let approval = CommandApproval {
        project: project_key(project),
        command: command.to_string(),
    };
    let file = approvals_file(state).ok_or(Refusal::NoFolder)?;
    file.update(|held: &mut Vec<CommandApproval>| {
        if !held.contains(&approval) {
            held.push(approval);
            held.drain(..held.len().saturating_sub(MAX_APPROVALS));
        }
        Ok(())
    })
}

fn job_command(job: &Automation) -> Option<&str> {
    job.command.as_deref().filter(|s| !s.trim().is_empty())
}

/// A job without a command only lists directory names, so it needs no approval.
fn job_is_approved(
    state: &Shared,
    project: &Path,
    job: &Automation,
) -> Result<bool, StateFileError> {
    job_command(job).map_or(Ok(true), |command| {
        is_command_approved(state, project, command)
    })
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
    trouble: Trouble,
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

fn project_file(state: &Shared, project: &Path, name: &str) -> StateFile {
    let data = state.resolve_dirs().map(|dirs| dirs.data);
    StateFile::in_project(project, Path::new(".recode").join(name), data)
}

fn automations_file(state: &Shared, project: &Path) -> StateFile {
    project_file(state, project, "automations.json")
}

fn runs_file(state: &Shared, project: &Path) -> StateFile {
    project_file(state, project, "automation_runs.json")
}

/// The files that can be set aside when they are damaged.
pub(crate) fn stores(state: &Shared) -> Vec<Store> {
    let project = state.current_project();
    let jobs = automations_file(state, &project);
    let runs = runs_file(state, &project);
    let approvals = approvals_file(state).map(|file| {
        Store::of::<Vec<CommandApproval>>("the commands you approved for automations", file)
    });
    [
        Store::of::<Vec<Automation>>("the automations of this project", jobs),
        Store::of::<Vec<AutomationRun>>("the runs of this project's automations", runs),
    ]
    .into_iter()
    .chain(approvals)
    .collect()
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

/// What came of an automation: how it ended, that in a sentence, and what it said.
struct Ran {
    is_ok: bool,
    summary: String,
    output: String,
}

async fn run_line(line: &str, project: &Path, limit: Duration, launcher: &Path) -> Ran {
    let (verdict, code, text, _) = crate::worktree_api::verify::sandbox_check_with_launcher(
        project,
        line.to_owned(),
        limit,
        None,
        Some(launcher.to_owned()),
    )
    .await;
    let is_ok = verdict == "passed";
    let summary = match (is_ok, code) {
        (true, _) => "Sandboxed command passed.".to_string(),
        (false, Some(c)) => format!("Sandboxed command exited with status {c}."),
        (false, None) => "No exit status from sandboxed command.".to_string(),
    };
    Ran {
        is_ok,
        summary,
        output: bounded_redacted(&text, MAX_OUTPUT_BYTES),
    }
}

async fn execute_automation_job(
    project: &Path,
    job: &Automation,
    launcher: &Path,
) -> AutomationRun {
    let started = now_ms();
    let ran = if let Some(line) = job_command(job) {
        run_line(line, project, RUN_TIMEOUT, launcher).await
    } else {
        let mut entries = Vec::new();
        if let Ok(rd) = fs::read_dir(project) {
            for ent in rd.flatten().take(12) {
                entries.push(ent.file_name().to_string_lossy().into_owned());
            }
        }
        entries.sort();
        let summary = format!(
            "Scanned {} workspace entries for `{}`.",
            entries.len(),
            job.name
        );
        let output = format!(
            "Prompt: {}\nMode: {}\nEntries: {}",
            job.prompt,
            job.mode,
            if entries.is_empty() {
                "(none)".to_string()
            } else {
                entries.join(", ")
            }
        );
        Ran {
            is_ok: true,
            summary,
            output,
        }
    };

    AutomationRun {
        id: random_id("run"),
        automation_id: job.id.clone(),
        automation_name: job.name.clone(),
        started_at_ms: started,
        finished_at_ms: now_ms(),
        status: if ran.is_ok { "ok" } else { "failed" }.to_string(),
        summary: bounded_redacted(&ran.summary, 512),
        output: ran.output,
        unread: true,
    }
}

pub(crate) async fn tick_due_automations(state: &Shared) {
    let result = run_due_automations(state).await;
    state
        .automation_manager
        .trouble
        .note("automations", &result);
}

fn is_due(job: &Automation, now: u64) -> bool {
    let interval = job.interval_minutes.saturating_mul(60_000);
    job.enabled && job.interval_minutes > 0 && now.saturating_sub(job.last_run_at_ms) >= interval
}

/// Runs what is due. Nothing runs that could not be recorded, so an error ends the tick.
async fn run_due_automations(state: &Shared) -> Result<(), StateFileError> {
    let project = state.current_project();
    let now = now_ms();
    let jobs: Vec<Automation> = automations_file(state, &project).read()?;
    runs_file(state, &project).read::<Vec<AutomationRun>>()?;
    for job in jobs.into_iter().filter(|job| is_due(job, now)) {
        if !job_is_approved(state, &project, &job)? {
            mark_needs_approval(state, &project, &job)?;
        } else if claim(state, &project, &job.id, now)? {
            let run = execute_automation_job(&project, &job, &state.config.executable).await;
            record_run(state, &project, &run)?;
        }
    }
    Ok(())
}

/// Notes that a due job starts now, before it does. A command whose run could not be noted would be
/// due again at every tick. False when the job is gone, or something else has started it.
fn claim(state: &Shared, project: &Path, id: &str, now: u64) -> Result<bool, StateFileError> {
    automations_file(state, project).update(|jobs: &mut Vec<Automation>| {
        let job = jobs.iter_mut().find(|job| job.id == id && is_due(job, now));
        let is_claimed = job.is_some();
        if let Some(job) = job {
            job.last_run_at_ms = now_ms();
        }
        Ok(is_claimed)
    })
}

/// Notes on the job how its run ended, and puts the run in the inbox.
fn record_run(state: &Shared, project: &Path, run: &AutomationRun) -> Result<(), StateFileError> {
    automations_file(state, project).update(|jobs: &mut Vec<Automation>| {
        if let Some(job) = jobs.iter_mut().find(|job| job.id == run.automation_id) {
            job.last_run_at_ms = run.finished_at_ms;
            job.last_status.clone_from(&run.status);
        }
        Ok::<(), StateFileError>(())
    })?;
    runs_file(state, project).update(|runs: &mut Vec<AutomationRun>| {
        runs.insert(0, run.clone());
        runs.truncate(MAX_RUNS);
        Ok(())
    })
}

/// Note once, in the project file, that a due job was skipped because its command is unapproved.
fn mark_needs_approval(
    state: &Shared,
    project: &Path,
    job: &Automation,
) -> Result<(), StateFileError> {
    if job.last_status == NEEDS_APPROVAL_STATUS {
        return Ok(());
    }
    automations_file(state, project).update(|jobs: &mut Vec<Automation>| {
        if let Some(held) = jobs.iter_mut().find(|held| held.id == job.id) {
            held.last_status = NEEDS_APPROVAL_STATUS.to_string();
        }
        Ok(())
    })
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
    respond(&state, automations_view(&state))
}

/// Link a click to the project and definition on the displayed row. Run history can
/// change between listing and clicking. This is a version check, never authorization.
fn run_revision(project: &Path, job: &Automation) -> String {
    let root = fs::canonicalize(project).unwrap_or_else(|_| project.to_owned());
    let definition = json!([
        job.id,
        job.name,
        job.prompt,
        job.command,
        job.schedule_label,
        job.interval_minutes,
        job.enabled,
        job.mode
    ]);
    let mut hash = Sha256::new();
    hash.update(root.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(definition.to_string());
    hex::encode(hash.finalize())
}

fn automation_view(project: &Path, job: &Automation) -> Value {
    let mut view = json!(job);
    view["run_revision"] = json!(run_revision(project, job));
    view
}

/// The automations. Their runs and approvals are `null` while they cannot be read, and `runs_error`
/// or `approvals_error` says why.
fn automations_view(state: &Shared) -> Result<Value, Refusal> {
    let project = state.current_project();
    let jobs: Vec<Automation> = automations_file(state, &project).read()?;
    let (runs, runs_error) = match runs_file(state, &project).read::<Vec<AutomationRun>>() {
        Ok(runs) => (Some(runs), None),
        Err(error) => (None, Some(error)),
    };
    let mut approvals_error = None;
    let mut automations = Vec::with_capacity(jobs.len());
    for job in &jobs {
        let approved = job_is_approved(state, &project, job);
        let mut view = automation_view(&project, job);
        view["approved"] = json!(approved.as_ref().ok());
        automations.push(view);
        approvals_error = approvals_error.or(approved.err());
    }
    let unread = |runs: &Vec<AutomationRun>| runs.iter().filter(|run| run.unread).count();
    let mut view = json!({
        "ok": true,
        "automations": automations,
        "unread_count": runs.as_ref().map(unread),
        "runs": runs,
        "presets": starter_presets(),
    });
    for (field, error) in [
        ("runs_error", runs_error),
        ("approvals_error", approvals_error),
    ] {
        if let Some(error) = error {
            view[field] = error_view(&error);
        }
    }
    Ok(view)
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
    let jobs = automations_file(&state, &project);
    let saved = jobs.update(|jobs| upsert(&state, &project, jobs, req));
    respond(
        &state,
        saved.map(|job| json!({ "ok": true, "automation": automation_view(&project, &job) })),
    )
}

/// Changes the job the request names, or adds one. Its command is approved first: a job whose
/// approval cannot be stored is not saved.
fn upsert(
    state: &Shared,
    project: &Path,
    jobs: &mut Vec<Automation>,
    req: UpsertAutomationRequest,
) -> Result<Automation, Refusal> {
    let wanted = req.id.clone().filter(|id| !id.trim().is_empty());
    let known = wanted.and_then(|id| jobs.iter_mut().find(|job| job.id == id));
    let Some(job) = known else {
        let created = new_automation(req)?;
        if let Some(command) = job_command(&created) {
            approve_command(state, project, command)?;
        }
        jobs.insert(0, created.clone());
        jobs.truncate(MAX_AUTOMATIONS);
        return Ok(created);
    };
    // Enabling or renaming a job that came with the project approves nothing: only a request that
    // carries the command text counts as the person choosing that command.
    let command_sent = req.command.is_some();
    change_automation(job, req);
    if command_sent && let Some(command) = job_command(job) {
        approve_command(state, project, command)?;
    }
    Ok(job.clone())
}

fn change_automation(item: &mut Automation, req: UpsertAutomationRequest) {
    if let Some(name) = req.name.filter(|s| !s.trim().is_empty()) {
        item.name = name;
    }
    if let Some(prompt) = req.prompt.filter(|s| !s.trim().is_empty()) {
        item.prompt = prompt;
    }
    if req.command.is_some() {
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
}

fn new_automation(req: UpsertAutomationRequest) -> Result<Automation, Refusal> {
    let name = req.name.unwrap_or_default().trim().to_string();
    let prompt = req.prompt.unwrap_or_default().trim().to_string();
    if name.is_empty()
        || (prompt.is_empty() && req.command.as_deref().is_none_or(|c| c.trim().is_empty()))
    {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "Automation requires a name and prompt or command",
        ));
    }
    let mins = req.interval_minutes.unwrap_or(0);
    Ok(Automation {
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
    })
}

#[derive(Deserialize)]
struct RunRequest {
    run_revision: String,
}

pub(crate) async fn run_automation_now(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let job = match runnable_job(&state, &project, &id) {
        Ok(job) => job,
        Err(refusal) => return refusal.answer(&state),
    };

    if body.len() > MAX_BODY_BYTES
        || !matches!(serde_json::from_slice::<RunRequest>(&body),
            Ok(row) if row.run_revision == run_revision(&project, &job))
    {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({
                "error": "automation_changed",
                "message": "Refresh the list and review the current command before running it."
            }),
        );
    }

    // "Run now" is the person's own click on a row that shows the command, so it approves that
    // command for later scheduled runs. A failed record does not block this explicit run.
    let approval_warning = job_command(&job)
        .and_then(|command| approve_command(&state, &project, command).err())
        .map(|refusal| refusal.to_string());

    let run = execute_automation_job(&project, &job, &state.config.executable).await;
    if let Err(error) = record_run(&state, &project, &run) {
        return Refusal::from(error).answer_with(&state, json!({ "run": run }));
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "run": run, "approval_warning": approval_warning }),
    )
}

/// The job, once both files that its run is recorded in can be read.
fn runnable_job(state: &Shared, project: &Path, id: &str) -> Result<Automation, Refusal> {
    let jobs: Vec<Automation> = automations_file(state, project).read()?;
    runs_file(state, project).read::<Vec<AutomationRun>>()?;
    let job = jobs.into_iter().find(|job| job.id == id);
    job.ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "Automation not found"))
}

pub(crate) async fn mark_run_read(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let runs = runs_file(&state, &state.current_project());
    let marked = runs.update(|runs: &mut Vec<AutomationRun>| {
        let mut found = false;
        for run in runs.iter_mut().filter(|run| run.id == run_id) {
            run.unread = false;
            found = true;
        }
        found
            .then(|| json!({ "ok": true }))
            .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "Automation run not found"))
    });
    respond(&state, marked)
}

pub(crate) async fn delete_automation(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let jobs = automations_file(&state, &state.current_project());
    let deleted = jobs.update(|jobs: &mut Vec<Automation>| {
        let before = jobs.len();
        jobs.retain(|job| job.id != id);
        (jobs.len() < before)
            .then(|| json!({ "ok": true }))
            .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "Automation not found"))
    });
    respond(&state, deleted)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_relative_launcher_cannot_run_a_command() {
        let folder = tempfile::tempdir().unwrap();
        let ran = run_line(
            "touch unexpected",
            folder.path(),
            RUN_TIMEOUT,
            Path::new("recode"),
        )
        .await;
        assert!(!ran.is_ok);
        assert!(!folder.path().join("unexpected").exists());
    }

    #[tokio::test]
    async fn a_line_that_leaves_something_running_has_failed_and_all_of_it_is_stopped() {
        let launcher = crate::worktree_api::verify::launcher().expect("build the native launcher");
        let folder = tempfile::tempdir().unwrap();
        let limit = Duration::from_secs(1);
        let ran = run_line(
            "(sleep 3; touch late) & exit 0",
            folder.path(),
            limit,
            &launcher,
        )
        .await;
        assert!(!ran.is_ok);
        if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
            assert!(!folder.path().join("late").exists());
            return;
        }
        assert!(ran.output.contains("left work running"), "{}", ran.output);
        let slow = run_line("sleep 10", folder.path(), limit, &launcher).await;
        assert!(!slow.is_ok);
        assert_eq!(slow.output, "Verify timed out after 1s.");
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!folder.path().join("late").exists());

        let ran = run_line(
            "echo a; echo b >&2; exit 4",
            folder.path(),
            RUN_TIMEOUT,
            &launcher,
        )
        .await;
        assert!(!ran.is_ok);
        let lines: Vec<_> = ran.output.lines().collect();
        assert!(
            lines.contains(&"a") && lines.contains(&"b"),
            "{}",
            ran.output
        );
        assert!(
            ran.summary.ends_with("exited with status 4."),
            "{}",
            ran.summary
        );
    }
}
