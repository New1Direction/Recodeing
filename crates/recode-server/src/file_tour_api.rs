//! Changes, step by step (`/api/changes/tour/ranges`, `/api/changes/tour`): what is not committed yet, or
//! a range of commits, one file at a time and in the order they build on each other (data and settings, the
//! main code, how it is called, what people see, tests and documents). Each step names what it changes and
//! what to look at twice. The model of the open chat can sum it up; when it cannot, `summary_error` says why.

use crate::changes_api::{ChangedFileView, files_changed_in, has_repository};
use crate::oracle_model::{self, Ask};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_TOUR_STEPS: usize = 36;
const GIT_TIMEOUT: Duration = Duration::from_secs(12);
/// What a tour in a folder without a repository is of.
const WITHOUT_REPOSITORY: &str = "What agents changed in this folder";

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/changes/tour/ranges", get(list_tour_ranges))
        .route("/api/changes/tour", post(build_file_tour))
}

#[derive(Debug, Deserialize)]
pub(crate) struct TourRequest {
    #[serde(default)]
    pub range: Option<String>,
    #[serde(default)]
    pub synthesize: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct TourStep {
    pub step: usize,
    pub chapter_order: u8,
    pub chapter: &'static str,
    /// As the list of changes shows it.
    #[serde(flatten)]
    pub file: ChangedFileView,
    pub anchor_line: usize,
    pub headline: String,
    pub narrative: &'static str,
    pub symbols: Vec<String>,
    pub risks: Vec<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct FileTourPayload {
    pub range: String,
    pub range_label: String,
    pub branch: String,
    pub commits: Vec<String>,
    pub total_files: usize,
    pub total_added: usize,
    pub total_removed: usize,
    pub overview: String,
    pub synthesized: bool,
    /// Why the model did not sum it up, when it was asked to.
    pub summary_error: Option<String>,
    pub steps: Vec<TourStep>,
}

pub(crate) fn validate_range(raw: Option<&str>) -> Result<String, &'static str> {
    let s = raw
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("working");
    if s == "working" {
        return Ok("working".into());
    }
    if s.len() > 140
        || s.starts_with('-')
        || s.contains("@{")
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '~' | '^'))
    {
        return Err("This is not a range of commits. An example is main..HEAD.");
    }
    Ok(s.to_owned())
}

/// Not `worktree_commit::look`: a tour does not wait longer than [`GIT_TIMEOUT`] for a history.
async fn git_out(project: &Path, args: &[&str]) -> Option<String> {
    let fut = crate::project_git::look(project, args)
        .await
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    let out = tokio::time::timeout(GIT_TIMEOUT, fut).await.ok()?.ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn list_tour_ranges(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let branch = git_out(&project, &["rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|| "HEAD".into());
    let label = match has_repository(&state, &project) {
        true => "Not committed yet",
        false => WITHOUT_REPOSITORY,
    };
    let mut presets = vec![json!({ "id": "working", "label": label })];
    if let Some(last) = git_out(&project, &["log", "-n", "1", "--oneline"]).await {
        let subj = redact_string(last.trim()).0;
        if !subj.is_empty() {
            presets.push(json!({
                "id": "HEAD~1..HEAD",
                "label": format!("The last commit, {subj}")
            }));
        }
    }
    for base in ["main", "master", "origin/main"] {
        if branch != base
            && git_out(&project, &["rev-parse", "--verify", base])
                .await
                .is_some()
        {
            let range = format!("{base}..HEAD");
            presets.push(json!({
                "id": range,
                "label": format!("What {branch} adds to {base}")
            }));
            break;
        }
    }
    let commits: Vec<String> = git_out(&project, &["log", "-n", "8", "--oneline"])
        .await
        .unwrap_or_default()
        .lines()
        .map(|l| redact_string(l.trim()).0)
        .filter(|l| !l.is_empty())
        .collect();

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "branch": branch,
            "presets": presets,
            "recent_commits": commits,
        }),
    )
}

async fn build_file_tour(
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
            json!({ "error": "bad_request", "message": "Request body too large." }),
        );
    }
    let req = if body.is_empty() {
        TourRequest {
            range: None,
            synthesize: false,
        }
    } else {
        match serde_json::from_slice::<TourRequest>(&body) {
            Ok(r) => r,
            Err(_) => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "bad_request", "message": "Invalid JSON body." }),
                );
            }
        }
    };
    let range = match validate_range(req.range.as_deref()) {
        Ok(r) => r,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_range", "message": msg }),
            );
        }
    };

    let asks = req.synthesize.then_some(&headers);
    match generate_tour_for_project(&state, &range, asks).await {
        Ok(payload) => json_response(&state, StatusCode::OK, json!(payload)),
        Err(msg) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "tour_failed", "message": msg }),
        ),
    }
}

pub(crate) async fn generate_tour_for_project(
    state: &Arc<Shared>,
    range: &str,
    asks: Option<&HeaderMap>,
) -> Result<FileTourPayload, String> {
    let project = state.current_project();
    let branch = git_out(&project, &["rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|| "HEAD".into());

    let commits = (range != "working").then_some(range);
    let files = files_changed_in(state, &project, commits)
        .await
        .map_err(|why| why.to_string())?;
    let (commits, range_label) = match commits {
        _ if !has_repository(state, &project) => (Vec::new(), WITHOUT_REPOSITORY.to_owned()),
        None => (Vec::new(), format!("Not committed yet, on {branch}")),
        Some(range) => {
            let log = git_out(&project, &["log", "--oneline", "-n", "12", range]).await;
            let log = log.unwrap_or_default();
            let lines = log.lines().map(|line| redact_string(line.trim()).0);
            let commits = lines.filter(|line| !line.is_empty()).collect();
            (commits, range.to_owned())
        }
    };

    let mut steps: Vec<TourStep> = files.into_iter().map(step_of).collect();
    steps.sort_by(|a, b| {
        let size = |step: &TourStep| step.file.added.max(Some(0)).zip(step.file.removed);
        a.chapter_order
            .cmp(&b.chapter_order)
            .then_with(|| size(b).cmp(&size(a)))
            .then_with(|| a.file.path.cmp(&b.file.path))
    });
    let total_files = steps.len();
    let total_added: usize = steps.iter().filter_map(|step| step.file.added).sum();
    let total_removed: usize = steps.iter().filter_map(|step| step.file.removed).sum();
    steps.truncate(MAX_TOUR_STEPS);
    for (idx, step) in steps.iter_mut().enumerate() {
        step.step = idx + 1;
    }

    let mut synthesized = false;
    let mut summary_error = None;
    let mut overview = if steps.is_empty() {
        "Nothing has changed.".to_owned()
    } else {
        format!(
            "{} changed, {} added and {total_removed} removed. They are in the order in which they build on each other.",
            counted(total_files, "file"),
            counted(total_added, "line"),
        )
    };

    if let Some(headers) = asks
        && !steps.is_empty()
    {
        let digest = steps
            .iter()
            .take(14)
            .map(|s| {
                let [added, removed] =
                    [s.file.added, s.file.removed].map(Option::unwrap_or_default);
                format!(
                    "{}. [{}] {} (+{added}/-{removed}) symbols={:?}",
                    s.step, s.chapter, s.file.path, s.symbols
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let ask = Ask {
            title: "Oracle",
            system: "Write a concise 2-3 sentence architectural File Tour overview explaining how these changes fit together and where reviewers should pay extra attention.",
            user: format!(
                "Range: {range_label}\nCommits:\n{}\n\nOrdered stops:\n{digest}",
                commits.join("\n")
            ),
            model: None,
        };
        match oracle_model::ask(state, headers, ask).await {
            Ok(ans) => {
                overview = redact_string(ans.text.trim()).0;
                synthesized = true;
            }
            Err(why) => summary_error = Some(redact_string(&why.to_string()).0),
        }
    }

    Ok(FileTourPayload {
        range: range.to_owned(),
        range_label,
        branch,
        commits,
        total_files,
        total_added,
        total_removed,
        overview,
        synthesized,
        summary_error,
        steps,
    })
}

/// Where a file stands in the order of reading, the name of that part, and what it is about.
pub(crate) fn classify_chapter(path: &str) -> (u8, &'static str, &'static str) {
    let low = path.to_ascii_lowercase();
    if low.contains("test")
        || low.ends_with(".test.js")
        || low.ends_with(".test.cjs")
        || low.ends_with(".test.ts")
        || low.ends_with(".spec.ts")
        || low.starts_with("docs/")
        || low.ends_with(".md")
    {
        return (
            5,
            "Tests and documents",
            "What is checked, and what is written down.",
        );
    }
    if low.contains("/ui/")
        || low.ends_with(".css")
        || low.ends_with(".html")
        || low.ends_with(".tsx")
        || low.ends_with(".jsx")
        || low.ends_with(".js")
    {
        return (
            4,
            "What people see",
            "Screens and styles, which use the parts before.",
        );
    }
    if low.contains("_api.")
        || low.contains("routes")
        || low.contains("server")
        || low.contains("webhook")
        || low.ends_with("main.rs")
        || low.contains("/cli")
    {
        return (
            3,
            "How it is called",
            "Requests and commands: who may send them, and what comes back.",
        );
    }
    if low.contains("schema")
        || low.contains("model")
        || low.contains("types")
        || low.contains("config")
        || low.contains("migration")
        || low.ends_with("cargo.toml")
        || low.ends_with("package.json")
    {
        return (
            1,
            "Data and settings",
            "The rest of the change builds on this.",
        );
    }
    (2, "The main code", "What the change does.")
}

fn step_of(mut file: ChangedFileView) -> TourStep {
    let (chapter_order, chapter, narrative) = classify_chapter(&file.path);
    let mut symbols = Vec::new();
    for hunk in &file.hunks {
        // Behind its numbers, Git names what the hunk is in.
        let around = hunk.header.splitn(3, "@@").nth(2);
        push_symbol(&mut symbols, around.unwrap_or_default());
        let added = hunk.lines.iter().filter_map(|line| line.strip_prefix('+'));
        for name in added.filter_map(|line| extract_symbol_from_line(line.trim())) {
            push_symbol(&mut symbols, &name);
        }
    }
    let first = file.hunks.first().map(|hunk| new_line_of(&hunk.header));
    let name = short_basename(&file.path);
    let headline = match &symbols[..] {
        [] => name.to_owned(),
        [first, others @ ..] => {
            let second = others.first().map(|second| format!(", {second}"));
            format!("{name}: {first}{}", second.unwrap_or_default())
        }
    };
    let lines = file.hunks.iter().flat_map(|hunk| &hunk.lines);
    let risks = detect_risks(&file.path, lines);
    file.shorten();
    TourStep {
        step: 0,
        chapter_order,
        chapter,
        file,
        anchor_line: first.unwrap_or(1),
        headline,
        narrative,
        symbols,
        risks,
    }
}

/// Where a hunk with this `header` begins in the new file.
fn new_line_of(header: &str) -> usize {
    let new = header
        .split_once('+')
        .map_or("", |(_, new)| new)
        .split([',', ' '])
        .next();
    new.and_then(|line| line.parse().ok()).unwrap_or(1).max(1)
}

pub(crate) fn counted(how_many: usize, what: &str) -> String {
    format!("{how_many} {what}{}", if how_many == 1 { "" } else { "s" })
}

fn short_basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn push_symbol(list: &mut Vec<String>, raw: &str) {
    let trimmed: String = raw.trim().chars().take(48).collect();
    if !trimmed.is_empty() && list.len() < 5 && !list.contains(&trimmed) {
        list.push(trimmed);
    }
}

fn extract_symbol_from_line(line: &str) -> Option<String> {
    for prefix in [
        "pub async fn ",
        "pub(crate) async fn ",
        "async fn ",
        "pub fn ",
        "pub(crate) fn ",
        "fn ",
        "pub struct ",
        "struct ",
        "pub enum ",
        "enum ",
        "async function ",
        "export function ",
        "function ",
        "class ",
    ] {
        if let Some(rest) = line.strip_prefix(prefix) {
            let ident: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if ident.len() >= 2 {
                return Some(ident);
            }
        }
    }
    None
}

fn detect_risks<'a>(path: &str, lines: impl Iterator<Item = &'a String>) -> Vec<&'static str> {
    let low_p = path.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut found = |what| {
        if !out.contains(&what) {
            out.push(what);
        }
    };
    if low_p.contains("auth") || low_p.contains("gate") {
        found("Access");
    }
    if low_p.contains("sandbox") {
        found("Starts programs");
    }
    if low_p.ends_with("cargo.toml") || low_p.ends_with("package.json") {
        found("Dependencies");
    }
    if low_p.contains("migration") {
        found("Database");
    }
    for line in lines.map(|line| line.to_ascii_lowercase()) {
        for (word, what) in [
            ("api_authenticated", "Access"),
            ("seatbelt", "Starts programs"),
            ("command::new", "Starts programs"),
            ("create table", "Database"),
            ("alter table", "Database"),
        ] {
            if line.contains(word) {
                found(what);
            }
        }
    }
    out
}
