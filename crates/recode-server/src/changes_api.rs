//! Interactive diff inspection, per-file revert, and non-destructive Git checkpoints/rewind.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_FILES: usize = 40;
const MAX_FILE_DIFF_BYTES: usize = 16 * 1024;
const MAX_CHECKPOINTS: usize = 20;
const GIT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Serialize)]
pub(crate) struct CheckpointEntry {
    pub id: String,
    pub label: String,
    pub created_unix: u64,
    pub git_ref: String,
    pub changed_count: usize,
}

#[derive(Clone, Debug, Serialize)]
struct DiffHunkView {
    index: usize,
    header: String,
    added: usize,
    removed: usize,
    lines: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
struct ChangedFileView {
    path: String,
    status: String,
    untracked: bool,
    added: usize,
    removed: usize,
    diff: String,
    truncated: bool,
    hunks: Vec<DiffHunkView>,
}

#[derive(Debug, Deserialize)]
struct CheckpointRequest {
    #[serde(default)]
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RevertFileRequest {
    path: String,
    #[serde(default)]
    untracked: bool,
}

#[derive(Debug, Deserialize)]
struct RevertHunkRequest {
    path: String,
    hunk_index: usize,
}

#[derive(Debug, Deserialize)]
struct CommitRequest {
    message: String,
}

#[derive(Debug, Deserialize)]
struct RewindRequest {
    checkpoint_id: String,
}

fn bounded_utf8(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_owned(), false);
    }
    let mut end = max_bytes;
    while !input.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    (format!("{}\n...[truncated]", &input[..end]), true)
}

fn safe_rel_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.starts_with('-')
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                if seg == ".git" {
                    return None;
                }
                clean.push(seg);
            }
            _ => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        None
    } else {
        Some(clean)
    }
}

async fn run_git(project: &Path, args: &[&str]) -> Result<(bool, String, String), String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Could not launch git: {e}"))?;
    let out = tokio::time::timeout(GIT_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| "git command timed out".to_string())?
        .map_err(|e| format!("git failed: {e}"))?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

async fn is_git_repo(project: &Path) -> bool {
    matches!(
        run_git(project, &["rev-parse", "--is-inside-work-tree"]).await,
        Ok((true, out, _)) if out.trim() == "true"
    )
}

fn count_diff_lines(diff: &str) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added, removed)
}

fn parse_diff_hunks(diff: &str) -> Vec<DiffHunkView> {
    let mut hunks = Vec::new();
    let mut cur_header: Option<String> = None;
    let mut cur_lines: Vec<String> = Vec::new();
    let mut cur_added = 0usize;
    let mut cur_removed = 0usize;

    let flush = |hunks: &mut Vec<DiffHunkView>,
                 hdr: &mut Option<String>,
                 lines: &mut Vec<String>,
                 added: &mut usize,
                 removed: &mut usize| {
        if let Some(header) = hdr.take() {
            let idx = hunks.len();
            hunks.push(DiffHunkView {
                index: idx,
                header,
                added: *added,
                removed: *removed,
                lines: std::mem::take(lines),
            });
            *added = 0;
            *removed = 0;
        }
    };

    for line in diff.lines() {
        if line.starts_with("@@") {
            flush(
                &mut hunks,
                &mut cur_header,
                &mut cur_lines,
                &mut cur_added,
                &mut cur_removed,
            );
            cur_header = Some(line.to_string());
            continue;
        }
        if cur_header.is_some() {
            if line.starts_with('+') && !line.starts_with("+++") {
                cur_added += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                cur_removed += 1;
            }
            cur_lines.push(line.to_string());
        }
    }
    flush(
        &mut hunks,
        &mut cur_header,
        &mut cur_lines,
        &mut cur_added,
        &mut cur_removed,
    );
    hunks
}

fn parse_branch_from_porcelain_header(line: &str) -> String {
    let raw = line.strip_prefix("## ").unwrap_or(line).trim();
    if raw.is_empty() || raw.starts_with("HEAD (") {
        return "HEAD".to_string();
    }
    let rest = raw
        .strip_prefix("No commits yet on ")
        .or_else(|| raw.strip_prefix("Initial commit on "))
        .unwrap_or(raw);
    let branch = rest
        .split("...")
        .next()
        .unwrap_or(rest)
        .split(" [")
        .next()
        .unwrap_or(rest)
        .trim();
    if branch.is_empty() {
        "HEAD".to_string()
    } else {
        branch.to_string()
    }
}

fn unquote_git_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        let inner = &trimmed[1..trimmed.len() - 1];
        inner
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
            .replace("\\t", "\t")
            .replace("\\n", "\n")
    } else {
        trimmed.to_string()
    }
}

fn extract_diff_chunk_path(chunk: &str) -> Option<String> {
    let mut header_line: Option<&str> = None;
    let mut plus_path: Option<String> = None;
    let mut minus_path: Option<String> = None;
    let mut rename_to: Option<String> = None;

    for line in chunk.lines() {
        if header_line.is_none() && line.starts_with("diff --git ") {
            header_line = Some(line);
        } else if let Some(p) = line.strip_prefix("+++ b/") {
            plus_path = Some(unquote_git_path(p));
            break;
        } else if let Some(p) = line.strip_prefix("rename to ") {
            rename_to = Some(unquote_git_path(p));
        } else if let Some(p) = line.strip_prefix("--- a/") {
            minus_path = Some(unquote_git_path(p));
        } else if line.starts_with("@@") {
            break;
        }
    }

    if let Some(p) = plus_path.or(rename_to).or(minus_path) {
        return Some(p);
    }

    if let Some(hdr) = header_line {
        let rest = hdr.strip_prefix("diff --git ")?;
        if let Some(body) = rest.strip_prefix("a/") {
            let mid = body.len().checked_sub(3).map(|n| n / 2);
            if let Some(m) = mid
                && body.is_char_boundary(m)
                && body[m..].starts_with(" b/")
                && body[..m] == body[m + 3..]
            {
                return Some(body[..m].to_string());
            }
            if let Some((_, rhs)) = rest.rsplit_once(" b/") {
                return Some(unquote_git_path(rhs));
            }
        }
    }
    None
}

fn split_batched_git_diff(diff_output: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut cur = String::new();
    for line in diff_output.split_inclusive('\n') {
        if line.starts_with("diff --git ") && !cur.is_empty() {
            if let Some(path) = extract_diff_chunk_path(&cur) {
                map.insert(path, std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
        cur.push_str(line);
    }
    if !cur.is_empty()
        && let Some(path) = extract_diff_chunk_path(&cur)
    {
        map.insert(path, cur);
    }
    map
}

struct ParsedStatusEntry {
    path_arg: String,
    rel_path: PathBuf,
    status: String,
    untracked: bool,
}

async fn read_untracked_preview(abs: &Path, path_arg: &str) -> String {
    let Ok(file) = tokio::fs::File::open(abs).await else {
        return format!("(untracked file: {path_arg})");
    };
    let mut bytes = Vec::with_capacity(4096);
    let mut limited = file.take((MAX_FILE_DIFF_BYTES + 1024) as u64);
    if limited.read_to_end(&mut bytes).await.is_err() {
        return format!("(untracked file: {path_arg})");
    }
    let preview = String::from_utf8_lossy(&bytes);
    let mut out = format!("--- /dev/null\n+++ b/{path_arg}\n");
    for l in preview.lines().take(200) {
        out.push('+');
        out.push_str(l);
        out.push('\n');
    }
    out
}

async fn collect_changes_fast(
    project: &Path,
) -> Result<Option<(String, Vec<ChangedFileView>, bool)>, String> {
    let (ok, porcelain, err) = run_git(
        project,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "--branch",
            "-uall",
        ],
    )
    .await?;
    if !ok {
        if !is_git_repo(project).await {
            return Ok(None);
        }
        return Err(format!("Could not inspect git status: {}", err.trim()));
    }

    let mut branch = "HEAD".to_string();
    let mut parsed_entries = Vec::new();
    let mut more_omitted = false;
    for line in porcelain.lines() {
        if line.starts_with("## ") {
            branch = parse_branch_from_porcelain_header(line);
            continue;
        }
        if line.len() < 4 {
            continue;
        }
        if parsed_entries.len() >= MAX_FILES {
            more_omitted = true;
            break;
        }
        let code = &line[..2];
        let raw_path = line[3..].trim();
        // Handle rename lines ("old -> new") by choosing destination path.
        let path_str = raw_path
            .rsplit_once(" -> ")
            .map(|(_, new)| new)
            .unwrap_or(raw_path)
            .trim_matches('"');
        let Some(rel_path) = safe_rel_path(path_str) else {
            continue;
        };
        let path_arg = rel_path.to_string_lossy().into_owned();
        let untracked = code == "??";
        parsed_entries.push(ParsedStatusEntry {
            path_arg,
            rel_path,
            status: code.trim().to_string(),
            untracked,
        });
    }

    let tracked_paths: Vec<&str> = parsed_entries
        .iter()
        .filter(|e| !e.untracked)
        .map(|e| e.path_arg.as_str())
        .collect();

    let mut diffs_by_path: HashMap<String, String> = HashMap::new();
    if !tracked_paths.is_empty() {
        let mut head_args = vec!["-c", "core.quotePath=false", "diff", "HEAD", "--"];
        head_args.extend(tracked_paths.iter().copied());
        let (head_ok, head_out, _) = run_git(project, &head_args).await?;
        if head_ok && !head_out.is_empty() {
            diffs_by_path.extend(split_batched_git_diff(&head_out));
        }

        let missing: Vec<&str> = tracked_paths
            .iter()
            .copied()
            .filter(|p| diffs_by_path.get(*p).is_none_or(|d| d.trim().is_empty()))
            .collect();
        if !missing.is_empty() {
            let mut wt_args = vec!["-c", "core.quotePath=false", "diff", "--"];
            wt_args.extend(missing.iter().copied());
            if let Ok((true, wt_out, _)) = run_git(project, &wt_args).await
                && !wt_out.is_empty()
            {
                for (k, v) in split_batched_git_diff(&wt_out) {
                    if !v.trim().is_empty() {
                        diffs_by_path.insert(k, v);
                    }
                }
            }
            if !head_ok {
                let still_missing: Vec<&str> = missing
                    .iter()
                    .copied()
                    .filter(|p| diffs_by_path.get(*p).is_none_or(|d| d.trim().is_empty()))
                    .collect();
                if !still_missing.is_empty() {
                    let mut cached_args =
                        vec!["-c", "core.quotePath=false", "diff", "--cached", "--"];
                    cached_args.extend(still_missing.iter().copied());
                    if let Ok((true, cached_out, _)) = run_git(project, &cached_args).await
                        && !cached_out.is_empty()
                    {
                        diffs_by_path.extend(split_batched_git_diff(&cached_out));
                    }
                }
            }
        }
    }

    let untracked_futs: Vec<_> = parsed_entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.untracked)
        .map(|(idx, e)| {
            let abs = project.join(&e.rel_path);
            let path_arg = e.path_arg.clone();
            async move { (idx, read_untracked_preview(&abs, &path_arg).await) }
        })
        .collect();
    let untracked_previews: HashMap<usize, String> = futures_util::future::join_all(untracked_futs)
        .await
        .into_iter()
        .collect();

    let mut files = Vec::with_capacity(parsed_entries.len());
    for (idx, entry) in parsed_entries.into_iter().enumerate() {
        let raw_diff = if entry.untracked {
            untracked_previews.get(&idx).cloned().unwrap_or_default()
        } else {
            diffs_by_path.remove(&entry.path_arg).unwrap_or_default()
        };

        let (redacted, _) = redact_string(&raw_diff);
        let (diff, truncated) = bounded_utf8(&redacted, MAX_FILE_DIFF_BYTES);
        let (added, removed) = count_diff_lines(&diff);
        let hunks = parse_diff_hunks(&raw_diff);

        files.push(ChangedFileView {
            path: entry.path_arg,
            status: entry.status,
            untracked: entry.untracked,
            added,
            removed,
            diff,
            truncated,
            hunks,
        });
    }

    Ok(Some((branch, files, more_omitted)))
}

async fn collect_changed_files(project: &Path) -> Result<(Vec<ChangedFileView>, bool), String> {
    match collect_changes_fast(project).await? {
        Some((_, files, more_omitted)) => Ok((files, more_omitted)),
        None => Ok((Vec::new(), false)),
    }
}

async fn current_branch(project: &Path) -> String {
    match run_git(project, &["rev-parse", "--abbrev-ref", "HEAD"]).await {
        Ok((true, out, _)) if !out.trim().is_empty() => out.trim().to_string(),
        _ => "HEAD".to_string(),
    }
}

pub(crate) async fn get_changes(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let project = state.current_project();
    let checkpoints = state
        .checkpoints
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();

    match collect_changes_fast(&project).await {
        Ok(None) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "is_git_repo": false,
                "branch": serde_json::Value::Null,
                "project": project.to_string_lossy(),
                "files": [],
                "more_omitted": false,
                "checkpoints": checkpoints,
            }),
        ),
        Ok(Some((branch, files, more_omitted))) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "is_git_repo": true,
                "branch": branch,
                "project": project.to_string_lossy(),
                "files": files,
                "more_omitted": more_omitted,
                "checkpoints": checkpoints,
            }),
        ),
        Err(msg) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "changes_failed", "message": redact_string(&msg).0 }),
        ),
    }
}

pub(crate) async fn create_checkpoint(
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
    let label = if body.is_empty() {
        None
    } else {
        let Ok(text) = std::str::from_utf8(&body) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
            );
        };
        let Ok(val) = recode_line::parse_unique_json(text) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Malformed JSON request." }),
            );
        };
        let Ok(req) = serde_json::from_value::<CheckpointRequest>(val) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Invalid checkpoint payload." }),
            );
        };
        req.label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            .map(|s| s.chars().take(64).collect::<String>())
    };

    let project = state.current_project();
    if !is_git_repo(&project).await {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "not_git_repo", "message": "Checkpoints require a Git workspace." }),
        );
    }

    let changed_count = collect_changed_files(&project)
        .await
        .map(|(f, _)| f.len())
        .unwrap_or(0);

    // `git stash create` writes a dangling snapshot commit of tracked changes without modifying working tree.
    let stash_out = run_git(&project, &["stash", "create"]).await;
    let git_ref = match stash_out {
        Ok((true, sha, _)) if !sha.trim().is_empty() => sha.trim().to_string(),
        _ => match run_git(&project, &["rev-parse", "HEAD"]).await {
            Ok((true, sha, _)) if !sha.trim().is_empty() => sha.trim().to_string(),
            _ => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "checkpoint_failed", "message": "Repository needs at least one commit before taking checkpoints." }),
                );
            }
        },
    };

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    if let Ok(mut guard) = state.checkpoints.lock() {
        let next_num = guard.len() + 1;
        let entry = CheckpointEntry {
            id: format!("cp-{next_num}-{now_secs}"),
            label: label.unwrap_or_else(|| format!("Checkpoint #{next_num}")),
            created_unix: now_secs,
            git_ref,
            changed_count,
        };
        guard.insert(0, entry);
        guard.truncate(MAX_CHECKPOINTS);
    }

    get_changes(State(state), headers).await
}

pub(crate) async fn revert_file(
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
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
        );
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Malformed JSON request." }),
        );
    };
    let Ok(req) = serde_json::from_value::<RevertFileRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing file path." }),
        );
    };
    let Some(rel_path) = safe_rel_path(&req.path) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Unsafe or invalid relative path." }),
        );
    };

    let project = state.current_project();
    if !is_git_repo(&project).await {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "not_git_repo", "message": "Reverting files requires a Git workspace." }),
        );
    }

    if req.untracked {
        let abs = project.join(&rel_path);
        let Ok(canon_root) = std::fs::canonicalize(&project) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "revert_failed", "message": "Workspace root cannot be resolved." }),
            );
        };
        let Ok(meta) = std::fs::symlink_metadata(&abs) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "revert_failed", "message": "Untracked file does not exist." }),
            );
        };
        if meta.file_type().is_symlink() {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Refusing to remove symlink." }),
            );
        }
        let Ok(canon_file) = std::fs::canonicalize(&abs) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "revert_failed", "message": "Could not resolve file path." }),
            );
        };
        if !canon_file.starts_with(&canon_root) {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "File escapes workspace root." }),
            );
        }
        if let Err(err) = tokio::fs::remove_file(&canon_file).await {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "revert_failed", "message": format!("Could not remove file: {err}") }),
            );
        }
    } else {
        let path_str = rel_path.to_string_lossy().into_owned();
        match run_git(&project, &["checkout", "HEAD", "--", &path_str]).await {
            Ok((true, _, _)) => {}
            Ok((false, _, err)) => {
                // Fallback to index checkout if HEAD fails
                if !matches!(
                    run_git(&project, &["checkout", "--", &path_str]).await,
                    Ok((true, _, _))
                ) {
                    return json_response(
                        &state,
                        StatusCode::BAD_REQUEST,
                        json!({ "error": "revert_failed", "message": redact_string(err.trim()).0 }),
                    );
                }
            }
            Err(msg) => {
                return json_response(
                    &state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "revert_failed", "message": redact_string(&msg).0 }),
                );
            }
        }
    }

    get_changes(State(state), headers).await
}

fn build_single_hunk_patch(raw_diff: &str, hunk_index: usize) -> Option<String> {
    let mut header_lines = Vec::new();
    let mut hunks: Vec<Vec<&str>> = Vec::new();
    let mut current: Option<Vec<&str>> = None;

    for line in raw_diff.lines() {
        if line.starts_with("@@") {
            if let Some(prev) = current.replace(vec![line]) {
                hunks.push(prev);
            }
        } else if let Some(ref mut cur) = current {
            cur.push(line);
        } else {
            header_lines.push(line);
        }
    }
    if let Some(last) = current {
        hunks.push(last);
    }

    let chosen = hunks.get(hunk_index)?;
    let mut patch = String::new();
    for l in header_lines {
        patch.push_str(l);
        patch.push('\n');
    }
    for l in chosen {
        patch.push_str(l);
        patch.push('\n');
    }
    Some(patch)
}

pub(crate) async fn revert_hunk(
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
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
        );
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Malformed JSON request." }),
        );
    };
    let Ok(req) = serde_json::from_value::<RevertHunkRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing path or hunk_index." }),
        );
    };
    let Some(rel_path) = safe_rel_path(&req.path) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Unsafe or invalid relative path." }),
        );
    };

    let project = state.current_project();
    if !is_git_repo(&project).await {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "not_git_repo", "message": "Reverting hunks requires a Git workspace." }),
        );
    }

    let path_str = rel_path.to_string_lossy().into_owned();
    let raw_diff = match run_git(&project, &["diff", "HEAD", "--", &path_str]).await {
        Ok((true, d, _)) if !d.trim().is_empty() => d,
        _ => match run_git(&project, &["diff", "--", &path_str]).await {
            Ok((true, d, _)) if !d.trim().is_empty() => d,
            _ => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "no_diff", "message": "No tracked diff hunks found for file." }),
                );
            }
        },
    };

    let Some(patch) = build_single_hunk_patch(&raw_diff, req.hunk_index) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_hunk", "message": "Requested diff hunk index was not found." }),
        );
    };

    let mut cmd = Command::new("git");
    cmd.args(["apply", "--reverse", "--recount", "-"])
        .current_dir(&project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Ok(mut child) = cmd.spawn() else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "revert_hunk_failed", "message": "Could not launch git apply." }),
        );
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(patch.as_bytes()).await;
    }
    match tokio::time::timeout(GIT_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(out)) if out.status.success() => get_changes(State(state), headers).await,
        Ok(Ok(out)) => {
            let err = String::from_utf8_lossy(&out.stderr);
            json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "revert_hunk_failed", "message": redact_string(err.trim()).0 }),
            )
        }
        _ => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "revert_hunk_failed", "message": "git apply timed out or failed." }),
        ),
    }
}

pub(crate) async fn rewind_checkpoint(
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
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
        );
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Malformed JSON request." }),
        );
    };
    let Ok(req) = serde_json::from_value::<RewindRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing checkpoint_id." }),
        );
    };

    let target_ref = state.checkpoints.lock().ok().and_then(|guard| {
        guard
            .iter()
            .find(|c| c.id == req.checkpoint_id.trim())
            .map(|c| c.git_ref.clone())
    });

    let Some(git_ref) = target_ref else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "checkpoint_not_found", "message": "Checkpoint not found." }),
        );
    };

    if git_ref.len() < 7 || git_ref.len() > 64 || !git_ref.chars().all(|c| c.is_ascii_hexdigit()) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid checkpoint git reference." }),
        );
    }

    let project = state.current_project();
    if !is_git_repo(&project).await {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "not_git_repo", "message": "Rewind requires a Git workspace." }),
        );
    }

    match run_git(&project, &["checkout", &git_ref, "--", "."]).await {
        Ok((true, _, _)) => get_changes(State(state), headers).await,
        Ok((false, _, err)) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "rewind_failed", "message": redact_string(err.trim()).0 }),
        ),
        Err(msg) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "rewind_failed", "message": redact_string(&msg).0 }),
        ),
    }
}

pub(crate) async fn commit_changes(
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
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
        );
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Malformed JSON request." }),
        );
    };
    let Ok(req) = serde_json::from_value::<CommitRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing commit message." }),
        );
    };
    let msg = req.message.trim();
    if msg.is_empty() || msg.len() > 200 || msg.chars().any(char::is_control) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Commit message must be 1..=200 clean characters." }),
        );
    }

    let project = state.current_project();
    if !is_git_repo(&project).await {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "not_git_repo", "message": "Git commit requires a Git workspace." }),
        );
    }

    if let Ok((false, _, err)) = run_git(&project, &["add", "-A"]).await {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "commit_failed", "message": redact_string(err.trim()).0 }),
        );
    }

    match run_git(&project, &["commit", "-m", msg]).await {
        Ok((true, _, _)) => {
            let commit_sha = match run_git(&project, &["rev-parse", "--short", "HEAD"]).await {
                Ok((true, s, _)) => s.trim().to_string(),
                _ => String::new(),
            };
            let branch = current_branch(&project).await;
            let checkpoints = state
                .checkpoints
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let (files, more_omitted) = collect_changed_files(&project).await.unwrap_or_default();
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "is_git_repo": true,
                    "branch": branch,
                    "committed": true,
                    "commit_sha": commit_sha,
                    "project": project.to_string_lossy(),
                    "files": files,
                    "more_omitted": more_omitted,
                    "checkpoints": checkpoints,
                }),
            )
        }
        Ok((false, out, err)) => {
            let detail = if err.trim().is_empty() {
                out.trim()
            } else {
                err.trim()
            };
            json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "commit_failed", "message": redact_string(detail).0 }),
            )
        }
        Err(e) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "commit_failed", "message": redact_string(&e).0 }),
        ),
    }
}

pub(crate) async fn push_changes(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    if !is_git_repo(&project).await {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "not_git_repo", "message": "Git push requires a Git workspace." }),
        );
    }

    let mut cmd = Command::new("git");
    cmd.args(["push"])
        .current_dir(&project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Ok(child) = cmd.spawn() else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "ok": false, "message": "Could not launch git push." }),
        );
    };
    match tokio::time::timeout(Duration::from_secs(20), child.wait_with_output()).await {
        Ok(Ok(out)) => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let cleaned = redact_string(combined.trim()).0;
            if out.status.success() {
                json_response(
                    &state,
                    StatusCode::OK,
                    json!({ "ok": true, "output": cleaned }),
                )
            } else {
                json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "ok": false, "message": cleaned }),
                )
            }
        }
        _ => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "message": "git push timed out after 20s." }),
        ),
    }
}

#[derive(Debug, Default, Deserialize)]
struct ReviewChangesRequest {
    #[serde(default)]
    path: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
struct DiffReviewFinding {
    id: String,
    severity: &'static str,
    path: String,
    line: usize,
    title: String,
    detail: String,
    fix_prompt: String,
}

fn parse_hunk_new_start(header: &str) -> usize {
    let Some(plus_idx) = header.find('+') else {
        return 1;
    };
    let rest = &header[plus_idx + 1..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<usize>().unwrap_or(1)
}

fn analyze_diff_findings(
    files: &[ChangedFileView],
    target_filter: Option<&str>,
) -> Vec<DiffReviewFinding> {
    let mut findings = Vec::new();
    let mut next_id = 1usize;

    for file in files {
        if let Some(filter) = target_filter
            && file.path != filter
        {
            continue;
        }
        let is_test = file.path.contains("test") || file.path.ends_with(".test.mjs");

        if file.removed > 40 && file.added == 0 {
            findings.push(DiffReviewFinding {
                id: format!("rev-{next_id}"),
                severity: "risk",
                path: file.path.clone(),
                line: 1,
                title: "Large deletion without replacement".to_string(),
                detail: format!(
                    "Removed {} lines from {}. Verify no callers or tests break.",
                    file.removed, file.path
                ),
                fix_prompt: format!(
                    "Review the large deletion in @{} and verify nothing required was dropped.",
                    file.path
                ),
            });
            next_id += 1;
        }

        for hunk in &file.hunks {
            let mut cur_line = parse_hunk_new_start(&hunk.header);
            for raw_line in &hunk.lines {
                if let Some(added) = raw_line.strip_prefix('+') {
                    let trimmed = added.trim();
                    let lower = trimmed.to_ascii_lowercase();

                    if !is_test
                        && (trimmed.contains("eval(")
                            || trimmed.contains("innerHTML")
                            || lower.contains("api_key = \"")
                            || lower.contains("sk-ant-")
                            || lower.contains("sk-or-"))
                    {
                        findings.push(DiffReviewFinding {
                            id: format!("rev-{next_id}"),
                            severity: "bug",
                            path: file.path.clone(),
                            line: cur_line,
                            title: "Unsafe sink or hardcoded secret".to_string(),
                            detail: format!(
                                "Added line `{}` violates CSP / secret safety.",
                                redact_string(trimmed).0
                            ),
                            fix_prompt: format!(
                                "Fix the unsafe sink or credential pattern in @{}:{} ({}).",
                                file.path, cur_line, trimmed
                            ),
                        });
                        next_id += 1;
                    } else if !is_test
                        && (trimmed.contains(".unwrap()")
                            || trimmed.contains(".expect(")
                            || trimmed.contains("unsafe {")
                            || trimmed.contains("process::exit("))
                    {
                        findings.push(DiffReviewFinding {
                            id: format!("rev-{next_id}"),
                            severity: "risk",
                            path: file.path.clone(),
                            line: cur_line,
                            title: "Unchecked panic or unsafe boundary".to_string(),
                            detail: format!("Avoid `.unwrap()`, `.expect()`, or `unsafe` in non-test code at {}:{cur_line}.", file.path),
                            fix_prompt: format!("Replace the panic-prone or unsafe expression in @{}:{} with explicit error handling.", file.path, cur_line),
                        });
                        next_id += 1;
                    } else if trimmed.contains("TODO")
                        || trimmed.contains("FIXME")
                        || trimmed.contains("console.log(")
                        || trimmed.contains("dbg!(")
                    {
                        findings.push(DiffReviewFinding {
                            id: format!("rev-{next_id}"),
                            severity: "suggestion",
                            path: file.path.clone(),
                            line: cur_line,
                            title: "Leftover debug trace or TODO".to_string(),
                            detail: format!(
                                "Clean up `{}` before committing {}.",
                                redact_string(trimmed).0,
                                file.path
                            ),
                            fix_prompt: format!(
                                "Clean up the debug statement or TODO at @{}:{}.",
                                file.path, cur_line
                            ),
                        });
                        next_id += 1;
                    }

                    cur_line += 1;
                } else if !raw_line.starts_with('-') {
                    cur_line += 1;
                }

                if findings.len() >= 24 {
                    return findings;
                }
            }
        }
    }
    findings
}

pub(crate) async fn review_changes(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let req = if body.is_empty() {
        ReviewChangesRequest::default()
    } else {
        serde_json::from_slice::<ReviewChangesRequest>(&body).unwrap_or_default()
    };
    let target_filter = req
        .path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let project = state.current_project();
    if !is_git_repo(&project).await {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "reviewer": "Oracle Diff Reviewer",
                "files_reviewed": 0,
                "findings": [],
                "summary": "Not a Git repository yet — initialize Git or switch to Browser OS to review workspace diffs.",
            }),
        );
    }

    let (files, _) = collect_changed_files(&project).await.unwrap_or_default();
    let reviewed_count = files
        .iter()
        .filter(|f| target_filter.as_deref().is_none_or(|p| f.path == p))
        .count();
    let findings = analyze_diff_findings(&files, target_filter.as_deref());
    let summary = if reviewed_count == 0 {
        "Working tree is clean — no changed files to review.".to_string()
    } else if findings.is_empty() {
        format!(
            "Reviewed {reviewed_count} changed file(s) — zero bugs, safety risks, or leftover debug traces detected."
        )
    } else {
        format!(
            "Reviewed {reviewed_count} changed file(s) and flagged {} potential issue(s).",
            findings.len()
        )
    };

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "reviewer": "Oracle Diff Reviewer",
            "files_reviewed": reviewed_count,
            "summary": summary,
            "findings": findings,
        }),
    )
}

#[derive(Debug, Deserialize)]
pub(crate) struct CreatePrRequest {
    title: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct CiLogsRequest {
    #[serde(default)]
    run_id: Option<String>,
}

async fn current_branch_name(project: &Path) -> String {
    let Ok(out) = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(project)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
    else {
        return String::new();
    };
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub(crate) async fn get_pr_status(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let is_git = is_git_repo(&project).await;
    let gh_available = which::which("gh").is_ok();
    if !is_git || !gh_available {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "is_git_repo": is_git,
                "gh_available": gh_available,
                "branch": "",
                "has_pr": false,
                "pr": serde_json::Value::Null,
            }),
        );
    }
    let branch = current_branch_name(&project).await;
    let mut cmd = Command::new("gh");
    cmd.args([
        "pr",
        "view",
        "--json",
        "number,title,url,state,headRefName,baseRefName,statusCheckRollup,reviewDecision",
    ])
    .current_dir(&project)
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(6), cmd.output()).await
    else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "is_git_repo": true,
                "gh_available": true,
                "branch": branch,
                "has_pr": false,
                "pr": serde_json::Value::Null,
            }),
        );
    };
    if !out.status.success() {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "is_git_repo": true,
                "gh_available": true,
                "branch": branch,
                "has_pr": false,
                "pr": serde_json::Value::Null,
            }),
        );
    }
    let Ok(raw) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "is_git_repo": true,
                "gh_available": true,
                "branch": branch,
                "has_pr": false,
                "pr": serde_json::Value::Null,
            }),
        );
    };
    let checks: Vec<serde_json::Value> = raw
        .get("statusCheckRollup")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|c| {
                    let name = c
                        .get("name")
                        .or_else(|| c.get("context"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("check");
                    let state_str = c
                        .get("status")
                        .or_else(|| c.get("state"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let conclusion = c.get("conclusion").and_then(|v| v.as_str()).unwrap_or("");
                    let link = c
                        .get("detailsUrl")
                        .or_else(|| c.get("targetUrl"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    json!({
                        "name": name,
                        "state": state_str,
                        "conclusion": conclusion,
                        "link": link,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "is_git_repo": true,
            "gh_available": true,
            "branch": branch,
            "has_pr": true,
            "pr": {
                "number": raw.get("number").cloned().unwrap_or(json!(0)),
                "title": raw.get("title").cloned().unwrap_or(json!("")),
                "url": raw.get("url").cloned().unwrap_or(json!("")),
                "state": raw.get("state").cloned().unwrap_or(json!("OPEN")),
                "head": raw.get("headRefName").cloned().unwrap_or(json!("")),
                "base": raw.get("baseRefName").cloned().unwrap_or(json!("main")),
                "review": raw.get("reviewDecision"),
                "checks": checks,
            },
        }),
    )
}

pub(crate) async fn create_pr(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > 32 * 1024 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "PR body too large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<CreatePrRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON PR request" }),
        );
    };
    let title = req.title.trim().to_string();
    if title.is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "PR title is required" }),
        );
    }
    let project = state.current_project();
    let branch = current_branch_name(&project).await;
    if matches!(branch.as_str(), "main" | "master") {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Create a feature branch before opening a PR from main/master" }),
        );
    }
    if which::which("gh").is_err() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "GitHub CLI (`gh`) is not installed" }),
        );
    }
    let body_text = req
        .body
        .unwrap_or_else(|| "Automated pull request from Recodeing.".to_string());
    let mut cmd = Command::new("gh");
    cmd.args(["pr", "create", "--title", &title, "--body", &body_text]);
    if req.draft {
        cmd.arg("--draft");
    }
    cmd.current_dir(&project)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match tokio::time::timeout(std::time::Duration::from_secs(15), cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => {
            let url = String::from_utf8_lossy(&out.stdout).trim().to_string();
            json_response(
                &state,
                StatusCode::OK,
                json!({ "ok": true, "url": url, "message": "Pull request created." }),
            )
        }
        Ok(Ok(out)) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": String::from_utf8_lossy(&out.stderr).trim().to_string() }),
        ),
        _ => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "gh pr create timed out or failed" }),
        ),
    }
}

/// A GitHub Actions run id: digits only, at most the length of a `u64`.
fn is_run_id(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= 20 && raw.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) async fn get_ci_logs(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let req = if body.is_empty() {
        CiLogsRequest::default()
    } else {
        serde_json::from_slice::<CiLogsRequest>(&body).unwrap_or_default()
    };
    let project = state.current_project();
    if !is_git_repo(&project).await || which::which("gh").is_err() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Requires a Git repo and GitHub CLI (`gh`)." }),
        );
    }
    let branch = current_branch_name(&project).await;
    let mut run_id = req
        .run_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    // The id becomes a `gh` argument, so anything but digits (a flag, for example) is refused.
    if run_id.as_deref().is_some_and(|id| !is_run_id(id)) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "run_id must be a numeric GitHub Actions run id." }),
        );
    }
    let mut run_name = String::from("CI run");

    if run_id.is_none() {
        let mut list_cmd = Command::new("gh");
        list_cmd
            .args([
                "run",
                "list",
                "--branch",
                &branch,
                "--limit",
                "5",
                "--json",
                "databaseId,conclusion,name",
            ])
            .current_dir(&project)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Ok(Ok(out)) =
            tokio::time::timeout(std::time::Duration::from_secs(6), list_cmd.output()).await
            && out.status.success()
            && let Ok(arr) = serde_json::from_slice::<Vec<serde_json::Value>>(&out.stdout)
        {
            let target = arr
                .iter()
                .find(|r| r.get("conclusion").and_then(|v| v.as_str()) == Some("failure"))
                .or_else(|| arr.first());
            if let Some(item) = target {
                if let Some(id_num) = item.get("databaseId").and_then(|v| v.as_u64()) {
                    run_id = Some(id_num.to_string());
                }
                if let Some(n) = item.get("name").and_then(|v| v.as_str()) {
                    run_name = n.to_string();
                }
            }
        }
    }

    let Some(id_str) = run_id else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "run_id": serde_json::Value::Null, "name": "", "log": "No recent workflow runs found for this branch." }),
        );
    };

    let mut view_cmd = Command::new("gh");
    view_cmd
        .args(["run", "view", &id_str, "--log-failed"])
        .current_dir(&project)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let log =
        match tokio::time::timeout(std::time::Duration::from_secs(10), view_cmd.output()).await {
            Ok(Ok(out)) => {
                let text = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                let lines: Vec<&str> = text.lines().collect();
                let tail = if lines.len() > 150 {
                    lines[lines.len() - 150..].join("\n")
                } else {
                    lines.join("\n")
                };
                recode_tape::redact::redact_string(tail.trim()).0
            }
            _ => "Timed out fetching CI logs.".to_string(),
        };

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "run_id": id_str,
            "name": run_name,
            "log": log,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_ids_are_digits_only_so_they_cannot_be_read_as_gh_flags() {
        assert!(is_run_id("46513398808"));
        assert!(!is_run_id(""));
        assert!(!is_run_id("--web"));
        assert!(!is_run_id("-R owner/repo"));
        assert!(!is_run_id("123 --web"));
        assert!(!is_run_id("123456789012345678901"));
    }

    fn run_git_sync(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn collect_changes_fast_handles_batched_modified_staged_deleted_and_untracked_files() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();

        // Non-git dir returns Ok(None) cleanly
        assert!(collect_changes_fast(repo).await.unwrap().is_none());

        run_git_sync(repo, &["init", "-b", "main"]);
        std::fs::create_dir_all(repo.join("src")).unwrap();
        for i in 1..=6 {
            std::fs::write(repo.join(format!("src/mod_{i}.py")), format!("v = {i}\n")).unwrap();
        }
        std::fs::write(repo.join("keep_deleted.txt"), "bye\n").unwrap();
        run_git_sync(repo, &["add", "."]);
        run_git_sync(repo, &["commit", "-m", "init"]);

        // 5 modified files (including staged + unstaged), 1 deleted, 1 untracked, 1 newly staged
        for i in 1..=5 {
            std::fs::write(
                repo.join(format!("src/mod_{i}.py")),
                format!("v = {i}\nnext_v = {}\n", i + 1),
            )
            .unwrap();
        }
        run_git_sync(repo, &["add", "src/mod_1.py"]);
        std::fs::remove_file(repo.join("keep_deleted.txt")).unwrap();
        std::fs::write(repo.join("untracked_note.md"), "# note\nline2\n").unwrap();
        std::fs::write(repo.join("staged_new.py"), "x = 42\n").unwrap();
        run_git_sync(repo, &["add", "staged_new.py"]);

        let (branch, files, more_omitted) = collect_changes_fast(repo).await.unwrap().unwrap();
        assert_eq!(branch, "main");
        assert!(!more_omitted);
        assert_eq!(files.len(), 8);

        let by_path: HashMap<&str, &ChangedFileView> =
            files.iter().map(|f| (f.path.as_str(), f)).collect();
        for i in 1..=5 {
            let p = format!("src/mod_{i}.py");
            let v = by_path[p.as_str()];
            assert!(!v.untracked);
            assert_eq!(v.added, 1);
            assert!(!v.hunks.is_empty());
        }
        assert_eq!(by_path["keep_deleted.txt"].removed, 1);
        assert_eq!(by_path["staged_new.py"].added, 1);
        let untracked = by_path["untracked_note.md"];
        assert!(untracked.untracked);
        assert_eq!(untracked.added, 2);
    }
}
