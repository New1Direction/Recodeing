//! Read-only Oracle & Librarian subagents, Toolbox script runner, and auto-discovered
//! `AGENTS.md` / scoped glob rules / skills inventory endpoints.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{body::Bytes, extract::State, http::{HeaderMap, StatusCode}, response::Response};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_SCAN_FILES: usize = 400;
const MAX_FILE_READ_BYTES: usize = 128 * 1024;
const MAX_SCRIPT_OUTPUT_BYTES: usize = 16 * 1024;
const DESCRIBE_TIMEOUT: Duration = Duration::from_millis(1500);
const RUN_TIMEOUT: Duration = Duration::from_secs(10);

const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "dist-web",
    ".next",
    ".venv",
    ".cache",
    "__pycache__",
];

#[derive(Debug, Deserialize)]
struct OracleRequest {
    question: String,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LibrarianRequest {
    query: String,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RunToolRequest {
    name: String,
    #[serde(default)]
    args: Value,
}

#[derive(Debug, Deserialize)]
struct CreateStarterRequest {
    kind: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct InstructionEntry {
    pub path: String,
    pub kind: String,
    pub globs: Vec<String>,
    pub description: String,
    pub preview: String,
    pub active: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SkillEntry {
    pub name: String,
    pub description: String,
    pub path: String,
    pub source: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ToolboxToolEntry {
    pub name: String,
    pub file: String,
    pub description: String,
    pub parameters: Value,
    pub executable: bool,
}

#[derive(Clone, Debug, Serialize)]
struct OracleFinding {
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    detail: String,
}

#[derive(Clone, Debug, Serialize)]
struct LibrarianMatch {
    path: String,
    line: usize,
    snippet: String,
    score: usize,
}

#[derive(Clone, Debug, Serialize)]
struct LibrarianManifest {
    path: String,
    preview: String,
}

fn bounded_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &input[..end])
}

fn read_text_bounded(path: &Path, max_bytes: usize) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(meta.len().min(max_bytes as u64) as usize);
    file.take(max_bytes as u64).read_to_end(&mut buf).ok()?;
    if buf.iter().take(1024).any(|&b| b == 0) {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn collect_workspace_files(root: &Path, scope_prefix: Option<&str>) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if out.len() >= MAX_SCAN_FILES {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        children.sort();
        for child in children {
            if out.len() >= MAX_SCAN_FILES {
                break;
            }
            let Ok(meta) = fs::symlink_metadata(&child) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let Some(name) = child.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if meta.is_dir() {
                if !SKIP_DIRS.contains(&name) {
                    stack.push(child);
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            if let Ok(rel) = child.strip_prefix(root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if let Some(prefix) = scope_prefix
                    && !rel_str.starts_with(prefix)
                {
                    continue;
                }
                out.push((rel_str, child));
            }
        }
    }
    out
}

fn tokenize_query(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut tokens = Vec::new();
    for part in raw.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
        let lower = part.trim().to_ascii_lowercase();
        if lower.len() >= 2 && seen.insert(lower.clone()) {
            tokens.push(lower);
        }
        if tokens.len() >= 10 {
            break;
        }
    }
    tokens
}

fn parse_frontmatter(text: &str) -> (Option<String>, Option<String>, Vec<String>, String) {
    let normalized = text.replace("\r\n", "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return (None, None, Vec::new(), normalized);
    };
    let Some(end_idx) = rest.find("\n---\n") else {
        return (None, None, Vec::new(), normalized);
    };
    let yaml = &rest[..end_idx];
    let body = rest[end_idx + 5..].to_string();

    let mut name = None;
    let mut description = None;
    let mut globs = Vec::new();
    let mut reading_globs = false;

    for raw_line in yaml.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if reading_globs && trimmed.starts_with('-') {
            let item = trimmed
                .trim_start_matches('-')
                .trim()
                .trim_matches(|c| c == '"' || c == '\'');
            if !item.is_empty() {
                globs.push(item.to_string());
            }
            continue;
        }
        reading_globs = false;
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "name" => {
                    let clean = val.trim_matches(|c| c == '"' || c == '\'');
                    if !clean.is_empty() {
                        name = Some(clean.to_string());
                    }
                }
                "description" => {
                    let clean = val.trim_matches(|c| c == '"' || c == '\'');
                    if !clean.is_empty() {
                        description = Some(clean.to_string());
                    }
                }
                "globs" | "paths" => {
                    if val.starts_with('[') && val.ends_with(']') {
                        for part in val[1..val.len() - 1].split(',') {
                            let item = part.trim().trim_matches(|c| c == '"' || c == '\'');
                            if !item.is_empty() {
                                globs.push(item.to_string());
                            }
                        }
                    } else if !val.is_empty() {
                        let clean = val.trim_matches(|c| c == '"' || c == '\'');
                        if !clean.is_empty() {
                            globs.push(clean.to_string());
                        }
                    } else {
                        reading_globs = true;
                    }
                }
                _ => {}
            }
        }
    }

    (name, description, globs, body)
}

fn first_summary_line(body: &str) -> String {
    for line in body.lines() {
        let clean = line.trim().trim_start_matches('#').trim();
        if !clean.is_empty() {
            return bounded_utf8(&redact_string(clean).0, 140);
        }
    }
    String::new()
}

fn collect_markdown_rules(root: &Path, rel_dir: &str, out: &mut Vec<InstructionEntry>) {
    let dir = root.join(rel_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.extension().and_then(|s| s.to_str()) != Some("md") {
            continue;
        }
        let Some(text) = read_text_bounded(&path, 64 * 1024) else {
            continue;
        };
        let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let (_, desc, globs, body) = parse_frontmatter(&text);
        let preview = first_summary_line(&body);
        out.push(InstructionEntry {
            path: format!("{rel_dir}/{file_name}"),
            kind: if globs.is_empty() {
                "rule".to_string()
            } else {
                "scoped-rule".to_string()
            },
            globs,
            description: desc
                .map(|d| redact_string(&d).0)
                .unwrap_or_else(|| preview.clone()),
            preview,
            active: true,
        });
    }
}

fn discover_instructions(root: &Path) -> Vec<InstructionEntry> {
    let mut out = Vec::new();
    let agents_path = root.join("AGENTS.md");
    if let Some(text) = read_text_bounded(&agents_path, 64 * 1024) {
        let (_, desc, globs, body) = parse_frontmatter(&text);
        let preview = first_summary_line(&body);
        out.push(InstructionEntry {
            path: "AGENTS.md".to_string(),
            kind: "project".to_string(),
            globs,
            description: desc
                .map(|d| redact_string(&d).0)
                .unwrap_or_else(|| "Primary workspace instructions".to_string()),
            preview,
            active: true,
        });
    } else if let Some(text) = read_text_bounded(&root.join("CLAUDE.md"), 64 * 1024) {
        let (_, desc, globs, body) = parse_frontmatter(&text);
        let preview = first_summary_line(&body);
        out.push(InstructionEntry {
            path: "CLAUDE.md".to_string(),
            kind: "project-fallback".to_string(),
            globs,
            description: desc
                .map(|d| redact_string(&d).0)
                .unwrap_or_else(|| "Workspace instructions fallback".to_string()),
            preview,
            active: true,
        });
    }

    if let Some(text) = read_text_bounded(&root.join(".recode/rules.md"), 64 * 1024) {
        let (_, desc, globs, body) = parse_frontmatter(&text);
        let preview = first_summary_line(&body);
        out.push(InstructionEntry {
            path: ".recode/rules.md".to_string(),
            kind: "learned".to_string(),
            globs,
            description: desc
                .map(|d| redact_string(&d).0)
                .unwrap_or_else(|| "Learned project rules".to_string()),
            preview,
            active: true,
        });
    }

    collect_markdown_rules(root, ".recode/rules", &mut out);
    collect_markdown_rules(root, ".agents/rules", &mut out);
    out
}

fn discover_skills_in(root: &Path, base_rel: &str, source: &str, out: &mut Vec<SkillEntry>) {
    let dir = root.join(base_rel);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    dirs.sort();
    for entry in dirs {
        let Ok(meta) = fs::symlink_metadata(&entry) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            continue;
        }
        let skill_md = entry.join("SKILL.md");
        let Some(text) = read_text_bounded(&skill_md, 64 * 1024) else {
            continue;
        };
        let folder = entry
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("skill")
            .to_string();
        let (fm_name, fm_desc, _, body) = parse_frontmatter(&text);
        out.push(SkillEntry {
            name: redact_string(&fm_name.unwrap_or(folder.clone())).0,
            description: fm_desc
                .map(|d| redact_string(&d).0)
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| first_summary_line(&body)),
            path: format!("{base_rel}/{folder}/SKILL.md"),
            source: source.to_string(),
        });
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.file_type().is_symlink() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

async fn probe_toolbox_script(path: &Path) -> Option<ToolboxToolEntry> {
    let file_name = path.file_name()?.to_str()?.to_string();
    let executable = is_executable_file(path);
    let fallback_name = file_name
        .split('.')
        .next()
        .unwrap_or(&file_name)
        .to_string();
    let mut name = fallback_name;
    let mut description = "Custom workspace toolbox script".to_string();
    let mut parameters = json!({});

    if executable {
        let mut cmd = Command::new(path);
        cmd.arg("--describe")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Ok(Ok(out)) = tokio::time::timeout(DESCRIBE_TIMEOUT, cmd.output()).await
            && out.status.success()
        {
            let slice = &out.stdout[..out.stdout.len().min(MAX_SCRIPT_OUTPUT_BYTES)];
            if let Ok(val) = serde_json::from_slice::<Value>(slice) {
                if let Some(n) = val.get("name").and_then(Value::as_str)
                    && !n.trim().is_empty()
                {
                    name = redact_string(n.trim()).0;
                }
                if let Some(d) = val.get("description").and_then(Value::as_str)
                    && !d.trim().is_empty()
                {
                    description = redact_string(d.trim()).0;
                }
                if let Some(p) = val.get("parameters") {
                    parameters = p.clone();
                }
            }
        }
    }

    Some(ToolboxToolEntry {
        name,
        file: format!(".recode/toolbox/{file_name}"),
        description,
        parameters,
        executable,
    })
}

async fn collect_toolbox_inventory(root: &Path) -> (Vec<InstructionEntry>, Vec<SkillEntry>, Vec<ToolboxToolEntry>) {
    let root_clone = root.to_path_buf();
    let (instructions, skills) = tokio::task::spawn_blocking(move || {
        let instructions = discover_instructions(&root_clone);
        let mut skills = Vec::new();
        discover_skills_in(&root_clone, ".agents/skills", "agents", &mut skills);
        discover_skills_in(&root_clone, ".claude/skills", "claude", &mut skills);
        discover_skills_in(&root_clone, ".recode/skills", "recode", &mut skills);
        (instructions, skills)
    })
    .await
    .unwrap_or_default();

    let mut tools = Vec::new();
    let toolbox_dir = root.join(".recode/toolbox");
    if let Ok(entries) = fs::read_dir(&toolbox_dir) {
        let mut files: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        files.sort();
        for path in files.into_iter().take(24) {
            if let Some(entry) = probe_toolbox_script(&path).await {
                tools.push(entry);
            }
        }
    }

    (instructions, skills, tools)
}

fn valid_single_script_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let trimmed = trimmed.strip_prefix(".recode/toolbox/").unwrap_or(trimmed);
    if trimmed.is_empty() || trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
        return None;
    }
    let p = Path::new(trimmed);
    let mut comps = p.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Some(trimmed.to_string()),
        _ => None,
    }
}

pub(crate) async fn run_oracle(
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
    let Ok(req) = serde_json::from_slice::<OracleRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected JSON with question." }),
        );
    };
    let question = req.question.trim().to_string();
    if question.is_empty() || question.len() > 8192 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Oracle question must be 1..8192 chars." }),
        );
    }

    let project = state.current_project();
    let routing_model = state
        .routing_state
        .lock()
        .ok()
        .and_then(|g| g.model.clone())
        .unwrap_or_else(|| "Reasoning Oracle".to_string());
    let model = req
        .model
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(routing_model);
    let context_note = req.context.unwrap_or_default();

    let q_for_scan = question.clone();
    let result = tokio::task::spawn_blocking(move || {
        let files = collect_workspace_files(&project, None);
        let tokens = tokenize_query(&format!("{q_for_scan} {context_note}"));
        let mut findings = Vec::new();
        let mut ranked: Vec<(usize, String, usize, String)> = Vec::new();

        for (rel, path) in &files {
            let Some(text) = read_text_bounded(path, MAX_FILE_READ_BYTES) else {
                continue;
            };
            let rel_lower = rel.to_ascii_lowercase();
            let path_bonus = tokens.iter().filter(|t| rel_lower.contains(t.as_str())).count() * 3;
            for (idx, line) in text.lines().enumerate() {
                let lower = line.to_ascii_lowercase();
                let line_hits = tokens.iter().filter(|t| lower.contains(t.as_str())).count();
                let score = path_bonus + line_hits * 2;
                if score > 0 && (line_hits > 0 || idx == 0) {
                    ranked.push((
                        score,
                        rel.clone(),
                        idx + 1,
                        bounded_utf8(&redact_string(line.trim()).0, 140),
                    ));
                    break;
                }
            }
        }

        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, path, line, snippet) in ranked.into_iter().take(6) {
            findings.push(OracleFinding {
                title: format!("Relevant context at line {line}"),
                path: Some(path),
                detail: snippet,
            });
        }

        if findings.is_empty() {
            findings.push(OracleFinding {
                title: "Read-only workspace scan complete".to_string(),
                path: None,
                detail: format!(
                    "Indexed {} files in the current workspace; narrow your question with a module or symbol name for deeper line anchors.",
                    files.len()
                ),
            });
        }

        (files.len(), findings)
    })
    .await;

    let Ok((files_checked, findings)) = result else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "oracle_failed", "message": "Oracle scan failed." }),
        );
    };

    let clean_q = bounded_utf8(&redact_string(&question).0, 180);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "model": redact_string(&model).0,
            "mode": "read-only",
            "files_checked": files_checked,
            "summary": format!(
                "Oracle inspected {files_checked} workspace files read-only for \"{clean_q}\" and surfaced {} high-signal location(s).",
                findings.len()
            ),
            "findings": findings,
        }),
    )
}

pub(crate) async fn run_librarian(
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
    let Ok(req) = serde_json::from_slice::<LibrarianRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected JSON with query." }),
        );
    };
    let query = req.query.trim().to_string();
    if query.is_empty() || query.len() > 2048 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Librarian query must be 1..2048 chars." }),
        );
    }
    let scope = req
        .scope
        .map(|s| s.trim().trim_start_matches('/').to_string())
        .filter(|s| !s.is_empty());

    let project = state.current_project();
    let q_for_scan = query.clone();
    let result = tokio::task::spawn_blocking(move || {
        let files = collect_workspace_files(&project, scope.as_deref());
        let tokens = tokenize_query(&q_for_scan);
        let mut manifests = Vec::new();
        let mut matches = Vec::new();

        for (rel, path) in &files {
            let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if matches!(
                file_name,
                "Cargo.toml" | "package.json" | "pyproject.toml" | "README.md" | "AGENTS.md" | "CLAUDE.md"
            ) && manifests.len() < 8
                && let Some(text) = read_text_bounded(path, 32 * 1024)
            {
                let preview = text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .take(6)
                    .collect::<Vec<_>>()
                    .join("\n");
                manifests.push(LibrarianManifest {
                    path: rel.clone(),
                    preview: bounded_utf8(&redact_string(&preview).0, 320),
                });
            }

            if tokens.is_empty() {
                continue;
            }
            let Some(text) = read_text_bounded(path, MAX_FILE_READ_BYTES) else {
                continue;
            };
            let rel_lower = rel.to_ascii_lowercase();
            let path_score = tokens.iter().filter(|t| rel_lower.contains(t.as_str())).count() * 2;
            let mut per_file = 0usize;
            for (idx, line) in text.lines().enumerate() {
                let lower = line.to_ascii_lowercase();
                let hits = tokens.iter().filter(|t| lower.contains(t.as_str())).count();
                if hits > 0 {
                    matches.push(LibrarianMatch {
                        path: rel.clone(),
                        line: idx + 1,
                        snippet: bounded_utf8(&redact_string(line.trim()).0, 160),
                        score: hits * 3 + path_score,
                    });
                    per_file += 1;
                    if per_file >= 3 {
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

        (files.len(), manifests, matches)
    })
    .await;

    let Ok((files_indexed, manifests, matches)) = result else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "librarian_failed", "message": "Librarian search failed." }),
        );
    };

    let clean_query = redact_string(&query).0;
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "query": clean_query,
            "files_indexed": files_indexed,
            "manifests": manifests,
            "matches": matches,
            "summary": format!(
                "Librarian scanned {files_indexed} files for \"{clean_query}\": found {} matching line(s) across {} manifest/doc reference(s).",
                matches.len(),
                manifests.len()
            ),
        }),
    )
}

pub(crate) async fn get_toolbox(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let (instructions, skills, tools) = collect_toolbox_inventory(&project).await;
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "instructions": instructions,
            "skills": skills,
            "tools": tools,
        }),
    )
}

pub(crate) async fn run_toolbox_tool(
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
    let Ok(req) = serde_json::from_slice::<RunToolRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected JSON with tool name." }),
        );
    };
    let Some(script_name) = valid_single_script_name(&req.name) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_tool", "message": "Invalid toolbox script name." }),
        );
    };

    let project = state.current_project();
    let script_path = project.join(".recode/toolbox").join(&script_name);
    if !is_executable_file(&script_path) {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "tool_not_executable", "message": format!("Executable script not found: .recode/toolbox/{script_name}") }),
        );
    }

    let payload = serde_json::to_vec(&req.args).unwrap_or_else(|_| b"{}".to_vec());
    let mut cmd = Command::new(&script_path);
    cmd.current_dir(&project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Ok(mut child) = cmd.spawn() else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "spawn_failed", "message": "Could not execute toolbox script." }),
        );
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&payload).await;
    }

    let Ok(Ok(out)) = tokio::time::timeout(RUN_TIMEOUT, child.wait_with_output()).await else {
        return json_response(
            &state,
            StatusCode::REQUEST_TIMEOUT,
            json!({ "error": "timeout", "message": "Toolbox script timed out after 10s." }),
        );
    };

    let stdout = bounded_utf8(
        &redact_string(&String::from_utf8_lossy(&out.stdout)).0,
        MAX_SCRIPT_OUTPUT_BYTES,
    );
    let stderr = bounded_utf8(
        &redact_string(&String::from_utf8_lossy(&out.stderr)).0,
        MAX_SCRIPT_OUTPUT_BYTES,
    );

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": out.status.success(),
            "exit_code": out.status.code().unwrap_or(-1),
            "stdout": stdout,
            "stderr": stderr,
            "tool": script_name,
        }),
    )
}

pub(crate) async fn create_starter(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Ok(req) = serde_json::from_slice::<CreateStarterRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected JSON with kind." }),
        );
    };

    let project = state.current_project();
    let created_path = match req.kind.trim() {
        "agents_md" => {
            let p = project.join("AGENTS.md");
            if !p.exists() {
                let content = "# Workspace Instructions\n\n- Keep changes concise and well-tested.\n- Run the project test suite before finishing edits.\n";
                if let Err(err) = fs::write(&p, content) {
                    return json_response(
                        &state,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "error": "write_failed", "message": format!("Could not write AGENTS.md: {err}") }),
                    );
                }
            }
            "AGENTS.md"
        }
        "glob_rule" => {
            let dir = project.join(".recode/rules");
            if let Err(err) = fs::create_dir_all(&dir) {
                return json_response(
                    &state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "write_failed", "message": format!("Could not create .recode/rules: {err}") }),
                );
            }
            let p = dir.join("code-safety.md");
            if !p.exists() {
                let content = "---\ndescription: Keep diffs minimal and avoid leftover debug statements\nglobs:\n  - \"**/*.rs\"\n  - \"**/*.ts\"\n  - \"**/*.py\"\n---\n\nAlways inspect edited files for clean error handling before finishing.\n";
                if let Err(err) = fs::write(&p, content) {
                    return json_response(
                        &state,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "error": "write_failed", "message": format!("Could not write glob rule: {err}") }),
                    );
                }
            }
            ".recode/rules/code-safety.md"
        }
        "toolbox_script" => {
            let dir = project.join(".recode/toolbox");
            if let Err(err) = fs::create_dir_all(&dir) {
                return json_response(
                    &state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "write_failed", "message": format!("Could not create .recode/toolbox: {err}") }),
                );
            }
            let p = dir.join("project-info.sh");
            if !p.exists() {
                let script = "#!/bin/sh\nif [ \"${1:-}\" = \"--describe\" ]; then\n  printf '{\"name\":\"project-info\",\"description\":\"Summarize workspace file count and top files\"}\\n'\n  exit 0\nfi\necho \"Workspace: $(pwd)\"\nls -la | head -n 12\n";
                if let Err(err) = fs::write(&p, script) {
                    return json_response(
                        &state,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "error": "write_failed", "message": format!("Could not write script: {err}") }),
                    );
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o755));
                }
            }
            ".recode/toolbox/project-info.sh"
        }
        _ => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Unsupported starter kind." }),
            );
        }
    };

    let (instructions, skills, tools) = collect_toolbox_inventory(&project).await;
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "created": created_path,
            "instructions": instructions,
            "skills": skills,
            "tools": tools,
        }),
    )
}
