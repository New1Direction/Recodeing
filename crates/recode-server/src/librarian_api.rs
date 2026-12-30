//! HTTP endpoints for the External-Repository Librarian (`/api/librarian/repos`,
//! `/api/librarian/external`). Shallow-clones upstream GitHub/GitLab/Codeberg repositories into an
//! isolated read-only temporary cache, indexes manifests + commit history + code matches, and
//! optionally synthesizes an architectural answer through [`crate::oracle_model`].

use crate::oracle_model::{self, Ask};
use crate::worktree_commit::look;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_gate::programs::{self, RunError};
use recode_tape::checkout::git_command;
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_FILES_SCAN: usize = 1200;
const MAX_FILE_BYTES: u64 = 128 * 1024;
const CLONE_TIMEOUT: Duration = Duration::from_secs(45);

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/librarian/repos", get(list_cached_repos))
        .route("/api/librarian/external", post(query_external_repo))
}

#[derive(Debug, Deserialize)]
struct ExternalQueryRequest {
    repo: String,
    query: String,
    #[serde(default)]
    rev: Option<String>,
    #[serde(default)]
    refresh: bool,
    #[serde(default)]
    synthesize: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
struct ExternalMatch {
    path: String,
    line: usize,
    snippet: String,
    score: usize,
}

#[derive(Clone, Debug, Serialize)]
struct CachedRepoItem {
    slug: String,
    repo: String,
    commit: String,
}

fn valid_part(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 100
        && part != "."
        && part != ".."
        && !part.starts_with('-')
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn resolve_repo_url(raw: &str) -> Result<(String, String, String), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.starts_with('-')
        || trimmed.chars().any(char::is_control)
    {
        return Err("Provide `owner/repo` or an `https://github.com/owner/repo` URL.".into());
    }
    if let Some(local_path) = trimmed.strip_prefix("file://") {
        let p = PathBuf::from(local_path);
        if !p.is_absolute() {
            return Err("`file://` path must be absolute.".into());
        }
        let canon = p
            .canonicalize()
            .map_err(|_| "Local repository directory does not exist.".to_string())?;
        if !canon.is_dir() {
            return Err("Local repository path is not a directory.".into());
        }
        let name = canon
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| valid_part(s))
            .unwrap_or("local");
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&canon, &mut hasher);
        let digest = format!("{:016x}", std::hash::Hasher::finish(&hasher));
        return Ok((
            format!("local:{name}"),
            canon.to_string_lossy().into_owned(),
            format!("local__{name}__{digest}"),
        ));
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let clean = rest.trim_end_matches('/').trim_end_matches(".git");
        let parts: Vec<&str> = clean.split('/').collect();
        if parts.len() < 3 {
            return Err("HTTPS repository URL must include host, owner, and repository.".into());
        }
        let host = parts[0].to_ascii_lowercase();
        if !matches!(
            host.as_str(),
            "github.com" | "gitlab.com" | "codeberg.org" | "bitbucket.org"
        ) {
            return Err(
                "Supported hosts: github.com, gitlab.com, codeberg.org, bitbucket.org.".into(),
            );
        }
        if !parts[1..].iter().all(|p| valid_part(p)) {
            return Err("Repository URL contains invalid characters.".into());
        }
        let owner_repo = parts[1..].join("/");
        return Ok((
            format!("{host}/{owner_repo}"),
            format!("https://{host}/{owner_repo}.git"),
            format!(
                "{}__{}",
                host.replace('.', "_"),
                owner_repo.replace('/', "__")
            ),
        ));
    }
    let clean = trimmed.trim_end_matches('/').trim_end_matches(".git");
    let mut split = clean.split('/');
    let (Some(owner), Some(repo), None) = (split.next(), split.next(), split.next()) else {
        return Err("Expected `owner/repo` shorthand or full HTTPS git URL.".into());
    };
    if !valid_part(owner) || !valid_part(repo) {
        return Err("`owner/repo` contains unsupported characters.".into());
    }
    Ok((
        format!("{owner}/{repo}"),
        format!("https://github.com/{owner}/{repo}.git"),
        format!("github_com__{owner}__{repo}"),
    ))
}

fn cache_base() -> PathBuf {
    recode_tools::temporary_folder().join("recode-librarian")
}

async fn list_cached_repos(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let base = cache_base();
    let mut repos = Vec::new();
    if let Ok(entries) = fs::read_dir(&base) {
        for entry in entries.flatten().take(24) {
            let path = entry.path();
            // A link is no clone: a command made it.
            let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if !is_folder || !path.join(".git").exists() {
                continue;
            }
            let slug = entry.file_name().to_string_lossy().into_owned();
            let commit = git_short_line(&path, &["rev-parse", "--short", "HEAD"])
                .await
                .unwrap_or_else(|| "HEAD".into());
            let origin = git_short_line(&path, &["config", "--get", "remote.origin.url"])
                .await
                .unwrap_or_else(|| slug.clone());
            repos.push(CachedRepoItem {
                slug,
                repo: origin,
                commit,
            });
        }
    }
    json_response(&state, StatusCode::OK, json!({ "repos": repos }))
}

async fn query_external_repo(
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
    let Ok(req) = serde_json::from_slice::<ExternalQueryRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected JSON `{ repo, query }`." }),
        );
    };
    let (display, clone_url, slug) = match resolve_repo_url(&req.repo) {
        Ok(v) => v,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_repo", "message": msg }),
            );
        }
    };
    let query = req.query.trim().to_owned();
    if query.is_empty() || query.len() > 1024 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_query", "message": "Query must be 1..1024 characters." }),
        );
    }
    let rev = req
        .rev
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(r) = &rev
        && (r.starts_with('-')
            || r.contains("..")
            || !r
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/')))
    {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_rev", "message": "Invalid branch or tag name." }),
        );
    }

    let base = cache_base();
    let no_folder = |why: String| {
        json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "cache_error", "message": format!("Cache dir error: {why}") }),
        )
    };
    let dir_name = match &rev {
        Some(r) => format!("{slug}__{}", r.replace('/', "_")),
        None => slug,
    };
    let repo_dir = base.join(dir_name);
    if let Err(moved) = recode_tools::check_place(&repo_dir) {
        return no_folder(moved.to_string());
    }
    if let Err(e) = fs::create_dir_all(&base) {
        return no_folder(e.to_string());
    }
    if req.refresh && repo_dir.exists() {
        let _ = fs::remove_dir_all(&repo_dir);
    }
    if !repo_dir.join(".git").exists() {
        // Not `worktree_commit::git`: a server that does not answer is given up after a while, and Git asks nobody.
        let mut cmd = Command::from(git_command());
        if display.starts_with("local:") {
            cmd.args(["-c", "protocol.file.allow=always"]);
        } else {
            cmd.env("GIT_PROTOCOL_FROM_USER", "0");
        }
        cmd.args(["clone", "--depth", "1", "--single-branch"]);
        if let Some(r) = &rev {
            cmd.arg("--branch").arg(r);
        }
        cmd.arg("--")
            .arg(&clone_url)
            .arg(&repo_dir)
            .env("GIT_TERMINAL_PROMPT", "0");
        // Git takes away what it had cloned when it is asked to end, so the next question starts anew.
        match programs::output_within(&mut cmd, CLONE_TIMEOUT).await {
            Err(RunError::Timeout { .. }) => {
                return json_response(
                    &state,
                    StatusCode::GATEWAY_TIMEOUT,
                    json!({ "error": "clone_timeout", "message": "Cloning upstream repository timed out." }),
                );
            }
            Err(e) => {
                return json_response(
                    &state,
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": "clone_failed", "message": format!("git failed: {e}") }),
                );
            }
            Ok(out) if !out.status.success() => {
                let err_txt = String::from_utf8_lossy(&out.stderr);
                let last = err_txt
                    .lines()
                    .rfind(|l| !l.trim().is_empty())
                    .unwrap_or("clone failed")
                    .trim();
                return json_response(
                    &state,
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": "clone_failed", "message": format!("Could not clone {display}: {last}") }),
                );
            }
            Ok(_) => {}
        }
    }

    if let Err(moved) = recode_tools::check_in_place(&repo_dir) {
        return no_folder(moved.to_string());
    }
    let commit = git_short_line(&repo_dir, &["rev-parse", "--short", "HEAD"])
        .await
        .unwrap_or_else(|| "HEAD".into());
    let recent_commits = git_log_lines(&repo_dir).await;
    let scan_dir = repo_dir.clone();
    let scan_q = query.clone();
    let (files_indexed, matches) =
        tokio::task::spawn_blocking(move || scan_repo(&scan_dir, &scan_q))
            .await
            .unwrap_or((0, Vec::new()));

    let evidence = matches
        .iter()
        .take(10)
        .map(|m| format!("{}:{}: {}", m.path, m.line, m.snippet))
        .collect::<Vec<_>>()
        .join("\n");
    let mut engine = "local";
    let mut summary = format!(
        "Librarian inspected `{display}` @ `{commit}` ({files_indexed} files) and found {} matching snippet(s).",
        matches.len()
    );
    let want_llm = req.synthesize.unwrap_or(state.config.intro.mode != "demo");
    if want_llm && !evidence.is_empty() {
        let ask = Ask {
            title: "Librarian",
            system: "You are Recodeing's upstream Librarian subagent. Answer the user's question about the cloned external repository strictly from the cited snippets and commit history. Cite exact relative file paths and line numbers in `path:line` form.",
            user: format!(
                "Repository: {display} ({commit})\nRecent commits:\n{}\n\nQuestion: {query}\n\nMatching code:\n{evidence}",
                recent_commits.join("\n")
            ),
            model: None,
        };
        if let Ok(ans) = oracle_model::ask(&state, &headers, ask).await {
            engine = "llm";
            summary = redact_string(&ans.text).0;
        }
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "repo": display,
            "commit": commit,
            "engine": engine,
            "files_indexed": files_indexed,
            "recent_commits": recent_commits,
            "matches": matches,
            "summary": summary,
        }),
    )
}

async fn git_short_line(dir: &Path, args: &[&str]) -> Option<String> {
    let line = look(dir, args).await.ok()?;
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

async fn git_log_lines(dir: &Path) -> Vec<String> {
    let log = look(dir, &["log", "-n", "6", "--oneline"]).await;
    log.unwrap_or_default()
        .lines()
        .map(|l| redact_string(l.trim()).0)
        .filter(|l| !l.is_empty())
        .collect()
}

fn scan_repo(root: &Path, query: &str) -> (usize, Vec<ExternalMatch>) {
    let tokens: Vec<String> = query
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|t| t.len() >= 2)
        .take(12)
        .map(str::to_owned)
        .collect();
    let mut stack = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if ft.is_symlink()
                || matches!(
                    name_s.as_ref(),
                    ".git" | "node_modules" | "target" | "dist" | "vendor" | ".venv"
                )
            {
                continue;
            }
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                files.push(path);
                if files.len() >= MAX_FILES_SCAN {
                    break;
                }
            }
        }
        if files.len() >= MAX_FILES_SCAN {
            break;
        }
    }

    let mut matches = Vec::new();
    for path in &files {
        let Ok(meta) = fs::metadata(path) else {
            continue;
        };
        if meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let rel_low = rel.to_ascii_lowercase();
        let path_bonus = tokens
            .iter()
            .filter(|t| rel_low.contains(t.as_str()))
            .count()
            * 3;
        let mut hits_in_file = 0usize;
        for (idx, line) in text.lines().enumerate() {
            let low = line.to_ascii_lowercase();
            let hits = if tokens.is_empty() {
                usize::from(rel_low.ends_with("readme.md") && idx < 8)
            } else {
                tokens.iter().filter(|t| low.contains(t.as_str())).count()
            };
            if hits > 0 {
                let clean = redact_string(line.trim()).0;
                let snippet: String = clean.chars().take(160).collect();
                matches.push(ExternalMatch {
                    path: rel.clone(),
                    line: idx + 1,
                    snippet,
                    score: hits * 4 + path_bonus,
                });
                hits_in_file += 1;
                if hits_in_file >= 3 {
                    break;
                }
            }
        }
    }
    matches.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
    });
    matches.truncate(16);
    (files.len(), matches)
}
