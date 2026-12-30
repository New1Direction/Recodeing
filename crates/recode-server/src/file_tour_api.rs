//! Commit-Range & Working-Tree "File Tour" Reviewer (`/api/changes/tour/ranges`,
//! `/api/changes/tour`). Orders multi-file diffs into a logical 5-chapter architectural narrative
//! (Contracts -> Core Logic -> API/Transport -> UI -> Verification & Docs) with symbol extraction,
//! risk callouts, and optional LLM executive synthesis.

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
const MAX_STEP_DIFF_BYTES: usize = 14 * 1024;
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
    pub path: String,
    pub status: String,
    pub added: usize,
    pub removed: usize,
    pub anchor_line: usize,
    pub headline: String,
    pub narrative: String,
    pub symbols: Vec<String>,
    pub risks: Vec<&'static str>,
    pub diff: String,
    pub truncated: bool,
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
        return Err("Invalid git commit range.");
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
    let label = match recode_tape::checkout::is_in_repository(&project) {
        true => "Working tree (uncommitted changes)",
        false => WITHOUT_REPOSITORY,
    };
    let mut presets = vec![json!({ "id": "working", "label": label })];
    if let Some(last) = git_out(&project, &["log", "-n", "1", "--oneline"]).await {
        let subj = redact_string(last.trim()).0;
        if !subj.is_empty() {
            presets.push(json!({
                "id": "HEAD~1..HEAD",
                "label": format!("Last commit ({subj})")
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
                "label": format!("Branch vs {base} ({branch})")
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

    let plain = crate::changes_api::diff_without_repository(state, &project).await;
    let plain = plain.map_err(|why| why.to_string())?;
    let (raw_diff, commits, range_label) = if let Some(diff) = plain {
        (diff, Vec::new(), WITHOUT_REPOSITORY.to_owned())
    } else if range == "working" {
        let tracked = git_out(&project, &["diff", "--unified=3", "HEAD"]).await;
        let diff_txt = match tracked {
            Some(t) => t,
            None => git_out(&project, &["diff", "--unified=3"])
                .await
                .ok_or_else(|| "Git cannot tell what changed in this project.".to_string())?,
        };
        (diff_txt, Vec::new(), format!("Working tree on {branch}"))
    } else {
        let diff_txt = git_out(&project, &["diff", "--unified=3", range])
            .await
            .ok_or_else(|| format!("Could not read git diff for `{range}`."))?;
        let log_lines: Vec<String> = git_out(&project, &["log", "--oneline", "-n", "12", range])
            .await
            .unwrap_or_default()
            .lines()
            .map(|l| redact_string(l.trim()).0)
            .filter(|l| !l.is_empty())
            .collect();
        (diff_txt, log_lines, format!("Commit range {range}"))
    };

    let mut steps = parse_diff_into_steps(&raw_diff);
    steps.sort_by(|a, b| {
        a.chapter_order
            .cmp(&b.chapter_order)
            .then_with(|| (b.added + b.removed).cmp(&(a.added + a.removed)))
            .then_with(|| a.path.cmp(&b.path))
    });
    let total_files = steps.len();
    let total_added: usize = steps.iter().map(|s| s.added).sum();
    let total_removed: usize = steps.iter().map(|s| s.removed).sum();
    steps.truncate(MAX_TOUR_STEPS);
    for (idx, step) in steps.iter_mut().enumerate() {
        step.step = idx + 1;
    }

    let mut synthesized = false;
    let mut overview = if steps.is_empty() {
        format!("No file changes detected in {range_label}.")
    } else {
        let chapters: Vec<&str> =
            steps
                .iter()
                .map(|s| s.chapter)
                .fold(Vec::new(), |mut acc, ch| {
                    if !acc.contains(&ch) {
                        acc.push(ch);
                    }
                    acc
                });
        format!(
            "Guided tour across {total_files} changed file(s) (+{total_added} / -{total_removed}) ordered across {} architectural stage(s): {}.",
            chapters.len(),
            chapters.join(" → ")
        )
    };

    if let Some(headers) = asks
        && !steps.is_empty()
    {
        let digest = steps
            .iter()
            .take(14)
            .map(|s| {
                format!(
                    "{}. [{}] {} (+{}/-{}) symbols={:?}",
                    s.step, s.chapter, s.path, s.added, s.removed, s.symbols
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
        if let Ok(ans) = oracle_model::ask(state, headers, ask).await {
            overview = redact_string(ans.text.trim()).0;
            synthesized = true;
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
        steps,
    })
}

fn classify_chapter(path: &str) -> (u8, &'static str, &'static str) {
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
            "Verification & Docs",
            "End the review by checking test coverage, invariants, and updated documentation.",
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
            "UI & Client Wiring",
            "Inspect how user-facing controls, state transitions, and styles consume the backend contract.",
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
            "API & Transport Boundary",
            "Check request validation, auth guards, status codes, and CLI/HTTP surface wiring.",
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
            "Contracts, Types & Config",
            "Start here: data structures, dependencies, and configuration define the shape of the change.",
        );
    }
    (
        2,
        "Core Engine & Domain Logic",
        "Review core state transitions, safety invariants, and execution behavior.",
    )
}

fn parse_diff_into_steps(raw_diff: &str) -> Vec<TourStep> {
    let mut steps = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut status = String::from("M");
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut anchor_line = 1usize;
    let mut anchor_set = false;
    let mut symbols: Vec<String> = Vec::new();
    let mut diff_buf = String::new();

    let flush = |steps: &mut Vec<TourStep>,
                 path: Option<String>,
                 status: &str,
                 added: usize,
                 removed: usize,
                 anchor_line: usize,
                 symbols: Vec<String>,
                 diff_buf: String| {
        let Some(p) = path else {
            return;
        };
        let (chapter_order, chapter, why) = classify_chapter(&p);
        let risks = detect_risks(&p, &diff_buf);
        let clean_diff = redact_string(&diff_buf).0;
        let (clipped, truncated) = clip_utf8(&clean_diff, MAX_STEP_DIFF_BYTES);
        let headline = if symbols.is_empty() {
            format!("{} ({status} · +{added}/-{removed})", short_basename(&p))
        } else {
            format!(
                "{} — {}",
                short_basename(&p),
                symbols
                    .iter()
                    .take(2)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let narrative = if symbols.is_empty() {
            why.to_owned()
        } else {
            format!("{why} Touches: {}.", symbols.join(", "))
        };
        steps.push(TourStep {
            step: 0,
            chapter_order,
            chapter,
            path: p,
            status: status.to_owned(),
            added,
            removed,
            anchor_line,
            headline,
            narrative,
            symbols,
            risks,
            diff: clipped,
            truncated,
        });
    };

    for line in raw_diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(
                &mut steps,
                cur_path.take(),
                &status,
                added,
                removed,
                anchor_line,
                std::mem::take(&mut symbols),
                std::mem::take(&mut diff_buf),
            );
            status = "M".into();
            added = 0;
            removed = 0;
            anchor_line = 1;
            anchor_set = false;
            let picked = rest
                .split_whitespace()
                .last()
                .unwrap_or("")
                .trim_start_matches("b/")
                .to_owned();
            if !picked.is_empty() {
                cur_path = Some(picked);
            }
            continue;
        }
        if cur_path.is_none() {
            continue;
        }
        if line.starts_with("new file mode") {
            status = "A".into();
        } else if line.starts_with("deleted file mode") {
            status = "D".into();
        } else if let Some(hunk) = line.strip_prefix("@@ ") {
            if !anchor_set && let Some(plus_idx) = hunk.find('+') {
                let digits: String = hunk[plus_idx + 1..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                if let Ok(n) = digits.parse::<usize>() {
                    anchor_line = n.max(1);
                    anchor_set = true;
                }
            }
            if let Some(ctx) = hunk.split("@@").nth(1).map(str::trim)
                && !ctx.is_empty()
            {
                push_symbol(&mut symbols, ctx);
            }
        } else if let Some(added_line) = line.strip_prefix('+') {
            if !line.starts_with("+++") {
                added += 1;
                if let Some(sym) = extract_symbol_from_line(added_line.trim()) {
                    push_symbol(&mut symbols, &sym);
                }
            }
        } else if line.starts_with('-') && !line.starts_with("---") {
            removed += 1;
        }
        diff_buf.push_str(line);
        diff_buf.push('\n');
    }
    flush(
        &mut steps,
        cur_path,
        &status,
        added,
        removed,
        anchor_line,
        symbols,
        diff_buf,
    );
    steps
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

fn detect_risks(path: &str, diff: &str) -> Vec<&'static str> {
    let low_p = path.to_ascii_lowercase();
    let low_d = diff.to_ascii_lowercase();
    let mut out = Vec::new();
    if low_p.contains("auth") || low_p.contains("gate") || low_d.contains("api_authenticated") {
        out.push("Auth / Gate");
    }
    if low_p.contains("sandbox") || low_d.contains("seatbelt") || low_d.contains("command::new") {
        out.push("Process / Sandbox");
    }
    if low_p.ends_with("cargo.toml") || low_p.ends_with("package.json") {
        out.push("Dependencies");
    }
    if low_p.contains("migration")
        || low_d.contains("create table")
        || low_d.contains("alter table")
    {
        out.push("Schema");
    }
    out
}

fn clip_utf8(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_owned(), true)
}
