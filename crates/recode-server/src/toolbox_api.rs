//! Read-only Oracle & Librarian subagents, Toolbox script runner, and auto-discovered
//! `AGENTS.md` / scoped glob rules / skills inventory endpoints.

use crate::{
    Shared, api_authenticated, json_response, status_response, toolbox_run, toolbox_trust,
};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_SCAN_FILES: usize = 400;
const MAX_FILE_READ_BYTES: usize = 128 * 1024;
const MAX_SCRIPT_OUTPUT_BYTES: usize = 16 * 1024;
/// A starter script: runnable by its owner, readable by others, as scripts usually are.
const STARTER_SCRIPT_MODE: u32 = 0o755;
const STARTER_FILE_MODE: u32 = 0o644;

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
    /// The person confirmed the script they were shown; see `toolbox_trust`.
    #[serde(default)]
    acknowledge_untrusted: bool,
    /// The `script_digest` of the script they were shown.
    #[serde(default)]
    script_digest: Option<String>,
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
    /// The person trusts the script's bytes as they are now, so Run runs it without asking.
    pub trusted: bool,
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

    let design_path = root.join("DESIGN.md");
    if let Some(text) = read_text_bounded(&design_path, 64 * 1024) {
        let (_, desc, globs, body) = parse_frontmatter(&text);
        let preview = first_summary_line(&body);
        out.push(InstructionEntry {
            path: "DESIGN.md".to_string(),
            kind: "design".to_string(),
            globs,
            description: desc
                .map(|d| redact_string(&d).0)
                .unwrap_or_else(|| "Design system & anti-slop guidelines".to_string()),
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

/// How much of a script is read to find its `# recode-tool:` line.
const TOOL_HEADER_BYTES: usize = 4096;

/// Read the optional `# recode-tool: {"name":..,"description":..,"parameters":..}` line from
/// the first bytes of a script.
fn read_tool_header(path: &Path) -> Option<Value> {
    let mut head = Vec::with_capacity(TOOL_HEADER_BYTES);
    File::open(path)
        .ok()?
        .take(TOOL_HEADER_BYTES as u64)
        .read_to_end(&mut head)
        .ok()?;
    String::from_utf8_lossy(&head)
        .lines()
        .find_map(|line| line.trim().strip_prefix("# recode-tool:"))
        .and_then(|json_text| serde_json::from_str::<Value>(json_text.trim()).ok())
        .filter(Value::is_object)
}

/// Describe a toolbox script for the listing **without running it**.
///
/// Listing must never execute anything: the scripts come with the project, and a cloned
/// repository would otherwise run code as soon as the Toolbox view opened. The description is
/// read from a `# recode-tool:` comment line instead. A script runs only on an explicit Run.
fn probe_toolbox_script(path: &Path) -> Option<ToolboxToolEntry> {
    let file_name = path.file_name()?.to_str()?.to_string();
    let executable = is_executable_file(path);
    let fallback_name = file_name
        .split('.')
        .next()
        .unwrap_or(&file_name)
        .to_string();
    let header = read_tool_header(path).unwrap_or_else(|| json!({}));
    let text = |key: &str| {
        header
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| redact_string(value).0)
    };

    Some(ToolboxToolEntry {
        name: text("name").unwrap_or(fallback_name),
        file: format!(".recode/toolbox/{file_name}"),
        description: text("description")
            .unwrap_or_else(|| "Custom workspace toolbox script".to_string()),
        parameters: header
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({})),
        executable,
        trusted: false,
    })
}

/// Whether the person trusts the toolbox script `file_name` as it is now. Unknown is `false`.
fn script_trusted(dirs: Option<&recode_core::paths::Dirs>, root: &Path, file_name: &str) -> bool {
    let (Some(dirs), Ok(script)) = (dirs, recode_ext::toolbox::read_script(root, file_name)) else {
        return false;
    };
    recode_mcp::trust::project_file_trusted(dirs, root, &script.relative, &script.contents)
        .unwrap_or(false)
}

async fn collect_toolbox_inventory(
    root: &Path,
    dirs: Option<recode_core::paths::Dirs>,
) -> (
    Vec<InstructionEntry>,
    Vec<SkillEntry>,
    Vec<ToolboxToolEntry>,
) {
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let instructions = discover_instructions(&root);
        let mut skills = Vec::new();
        discover_skills_in(&root, ".agents/skills", "agents", &mut skills);
        discover_skills_in(&root, ".claude/skills", "claude", &mut skills);
        discover_skills_in(&root, ".recode/skills", "recode", &mut skills);

        let mut tools = Vec::new();
        let toolbox_dir = root.join(recode_ext::toolbox::TOOLBOX_DIR);
        if let Ok(entries) = fs::read_dir(&toolbox_dir) {
            let mut files: Vec<PathBuf> =
                entries.filter_map(Result::ok).map(|e| e.path()).collect();
            files.sort();
            for path in files
                .into_iter()
                .take(recode_ext::toolbox::MAX_LISTED_SCRIPTS)
            {
                if let Some(mut entry) = probe_toolbox_script(&path) {
                    let name = path.file_name().and_then(|name| name.to_str());
                    entry.trusted = entry.executable
                        && name.is_some_and(|name| script_trusted(dirs.as_ref(), &root, name));
                    tools.push(entry);
                }
            }
        }
        (instructions, skills, tools)
    })
    .await
    .unwrap_or_default()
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
    let mut engine = "local".to_string();
    let mut active_model = redact_string(&model).0;
    let mut synthesis: Option<String> = None;

    if !findings.is_empty() {
        let context_block = findings
            .iter()
            .take(6)
            .map(|f| {
                format!(
                    "- {} ({}): {}",
                    f.path.as_deref().unwrap_or("workspace"),
                    f.title,
                    f.detail
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let llm_user = format!(
            "Question: {question}\n\nIndexed workspace context ({files_checked} files scanned):\n{context_block}\n\nGive a crisp architectural answer citing concrete files."
        );
        if let Some((llm_model, answer)) = try_llm_synthesis(
            "You are Recodeing's read-only Oracle architect. Answer strictly from the provided workspace snippets concisely.",
            &llm_user,
            Some(&model),
        )
        .await
        {
            engine = "llm".to_string();
            active_model = redact_string(&llm_model).0;
            synthesis = Some(bounded_utf8(&redact_string(&answer).0, 4096));
        }
    }

    let summary = synthesis.clone().unwrap_or_else(|| {
        format!(
            "Oracle inspected {files_checked} workspace files read-only for \"{clean_q}\" and surfaced {} high-signal location(s).",
            findings.len()
        )
    });

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "engine": engine,
            "model": active_model,
            "mode": "read-only",
            "files_checked": files_checked,
            "synthesis": synthesis,
            "summary": summary,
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
                "Cargo.toml"
                    | "package.json"
                    | "pyproject.toml"
                    | "README.md"
                    | "AGENTS.md"
                    | "CLAUDE.md"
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
            let path_score = tokens
                .iter()
                .filter(|t| rel_lower.contains(t.as_str()))
                .count()
                * 2;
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
    let mut engine = "local".to_string();
    let mut synthesis: Option<String> = None;
    if !matches.is_empty() || !manifests.is_empty() {
        let snippets = matches
            .iter()
            .take(8)
            .map(|m| format!("{}:{}: {}", m.path, m.line, m.snippet))
            .collect::<Vec<_>>()
            .join("\n");
        let llm_user = format!(
            "Librarian search query: {query}\n\nMatches:\n{snippets}\n\nSummarize how these symbols/modules fit together."
        );
        if let Some((_, answer)) = try_llm_synthesis(
            "You are Recodeing's read-only Librarian. Summarize the indexed code matches concisely.",
            &llm_user,
            None,
        )
        .await
        {
            engine = "llm".to_string();
            synthesis = Some(bounded_utf8(&redact_string(&answer).0, 3072));
        }
    }

    let summary = synthesis.clone().unwrap_or_else(|| {
        format!(
            "Librarian scanned {files_indexed} files for \"{clean_query}\": found {} matching line(s) across {} manifest/doc reference(s).",
            matches.len(),
            manifests.len()
        )
    });

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "engine": engine,
            "query": clean_query,
            "files_indexed": files_indexed,
            "manifests": manifests,
            "matches": matches,
            "synthesis": synthesis,
            "summary": summary,
        }),
    )
}

pub(crate) async fn get_toolbox(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let (instructions, skills, tools) =
        collect_toolbox_inventory(&project, state.resolve_dirs()).await;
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
    // A project's script runs only when the person trusts its exact bytes.
    let project = state.current_project();
    let dirs = state.resolve_dirs();
    let checked_project = project.clone();
    let verdict = tokio::task::spawn_blocking(move || {
        let request = toolbox_trust::RunRequest {
            name: &req.name,
            acknowledge_untrusted: req.acknowledge_untrusted,
            script_digest: req.script_digest.as_deref(),
        };
        (
            toolbox_trust::check(dirs.as_ref(), &checked_project, &request),
            req.args,
        )
    })
    .await;
    let script = match verdict {
        Ok((toolbox_trust::Verdict::Run(script), args)) => (script, args),
        Ok((toolbox_trust::Verdict::Refused(status, body), _)) => {
            return json_response(&state, status, body);
        }
        Err(_) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "toolbox_check_failed", "message": "The trust check did not finish, so nothing ran." }),
            );
        }
    };
    let (script, args) = script;
    let payload = serde_json::to_vec(&args).unwrap_or_else(|_| b"{}".to_vec());
    let out = match toolbox_run::run(&project, &script, &payload).await {
        Ok(out) => out,
        Err(toolbox_run::RunError::Spawn) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "spawn_failed", "message": "Could not execute toolbox script." }),
            );
        }
        Err(toolbox_run::RunError::Timeout) => {
            return json_response(
                &state,
                StatusCode::REQUEST_TIMEOUT,
                json!({ "error": "timeout", "message": "Toolbox script timed out after 10s." }),
            );
        }
    };
    let script_name = script.name;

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
    let (relative, content, is_script): (&str, &str, bool) = match req.kind.trim() {
        "agents_md" => (
            "AGENTS.md",
            "# Workspace Instructions\n\n- Keep changes concise and well-tested.\n- Run the project test suite before finishing edits.\n",
            false,
        ),
        "design_md" => (
            "DESIGN.md",
            "# Design System & Quality Rules\n\n## Visual Hierarchy\n- Prefer intentional contrast, clean spacing rhythm (4/8/16/24px), and restrained surface elevation.\n- Avoid generic pill clutter, unrequested gradient bloat, and multi-color AI slop badges.\n\n## Verification\n- Audit every UI change at desktop (1280x800) and mobile (390x844) with zero overflow and zero console errors.\n",
            false,
        ),
        "glob_rule" => (
            ".recode/rules/code-safety.md",
            "---\ndescription: Keep diffs minimal and avoid leftover debug statements\nglobs:\n  - \"**/*.rs\"\n  - \"**/*.ts\"\n  - \"**/*.py\"\n---\n\nAlways inspect edited files for clean error handling before finishing.\n",
            false,
        ),
        "toolbox_script" => (
            ".recode/toolbox/project-info.sh",
            "#!/bin/sh\n# recode-tool: {\"name\":\"project-info\",\"description\":\"Summarize workspace file count and top files\"}\nif [ \"${1:-}\" = \"--describe\" ]; then\n  printf '{\"name\":\"project-info\",\"description\":\"Summarize workspace file count and top files\"}\\n'\n  exit 0\nfi\necho \"Workspace: $(pwd)\"\nls -la | head -n 12\n",
            true,
        ),
        _ => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Unsupported starter kind." }),
            );
        }
    };
    // An existing file is left alone, and nothing is written through a symlink that came with
    // the project. `wrote` is true only when this call created the file, so its bytes are ours.
    let mode = if is_script {
        STARTER_SCRIPT_MODE
    } else {
        STARTER_FILE_MODE
    };
    let created = crate::project_fs::create_new_project_file(
        &project,
        Path::new(relative),
        content.as_bytes(),
        mode,
    );
    let wrote = match created {
        Ok(wrote) => wrote,
        Err(message) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "write_failed", "message": message }),
            );
        }
    };
    let dirs = state.resolve_dirs();
    // The starter script is Recodeing's own text, written because the person asked for it, so
    // its exact bytes are trusted. A file that was already there is not.
    let trust_notice = (wrote && is_script)
        .then(|| starter_trust(dirs.as_ref(), &project, relative, content.as_bytes()))
        .flatten();
    let created_path = relative;

    let (instructions, skills, tools) = collect_toolbox_inventory(&project, dirs).await;
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "created": created_path,
            "notice": trust_notice,
            "instructions": instructions,
            "skills": skills,
            "tools": tools,
        }),
    )
}

/// Record trust in the starter script just written. `None` when that worked; otherwise the
/// sentence that says why it did not, so Run will ask first.
fn starter_trust(
    dirs: Option<&recode_core::paths::Dirs>,
    project: &Path,
    relative: &str,
    contents: &[u8],
) -> Option<String> {
    use recode_core::Coded;
    let code = match (dirs, project.canonicalize()) {
        (None, _) => "dirs_unavailable",
        (_, Err(_)) => "project_unresolved",
        (Some(dirs), Ok(project)) => {
            match recode_mcp::ProjectTrust::new(dirs.mcp_project_trust_file())
                .grant_file(&project, relative, contents)
            {
                Ok(()) => return None,
                Err(error) => error.code(),
            }
        }
    };
    Some(format!(
        "Created {relative}, but trust in it could not be recorded ({code}); Run will show it and ask first."
    ))
}

async fn try_llm_synthesis(
    system_prompt: &str,
    user_prompt: &str,
    requested_model: Option<&str>,
) -> Option<(String, String)> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .ok()?;

    if let Ok(key) = std::env::var("ANTHROPIC_API_KEY")
        && !key.trim().is_empty()
    {
        let model = requested_model
            .filter(|m| m.contains("claude"))
            .unwrap_or("claude-3-5-sonnet-latest");
        let resp = client
            .post("https://api.anthropic.com/v1/messages")
            .header("x-api-key", key.trim())
            .header("anthropic-version", "2023-06-01")
            .json(&json!({
                "model": model,
                "max_tokens": 600,
                "system": system_prompt,
                "messages": [{ "role": "user", "content": user_prompt }],
            }))
            .send()
            .await
            .ok()?;
        if resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
            && let Some(text) = val
                .get("content")
                .and_then(|c| c.as_array())
                .and_then(|arr| arr.first())
                .and_then(|b| b.get("text"))
                .and_then(|t| t.as_str())
        {
            return Some((model.to_string(), text.trim().to_string()));
        }
    }

    if let Ok(key) = std::env::var("OPENAI_API_KEY")
        && !key.trim().is_empty()
    {
        let model = requested_model
            .filter(|m| m.starts_with("gpt") || m.starts_with('o'))
            .unwrap_or("gpt-4o-mini");
        let resp = client
            .post("https://api.openai.com/v1/chat/completions")
            .bearer_auth(key.trim())
            .json(&json!({
                "model": model,
                "max_tokens": 600,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_prompt },
                ],
            }))
            .send()
            .await
            .ok()?;
        if resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
            && let Some(text) = val
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|arr| arr.first())
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"))
                .and_then(|t| t.as_str())
        {
            return Some((model.to_string(), text.trim().to_string()));
        }
    }

    if let Ok(key) = std::env::var("OPENROUTER_API_KEY")
        && !key.trim().is_empty()
    {
        let model = requested_model
            .filter(|m| m.contains('/'))
            .unwrap_or("anthropic/claude-3.5-sonnet");
        let resp = client
            .post("https://openrouter.ai/api/v1/chat/completions")
            .bearer_auth(key.trim())
            .json(&json!({
                "model": model,
                "max_tokens": 600,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_prompt },
                ],
            }))
            .send()
            .await
            .ok()?;
        if resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
            && let Some(text) = val
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|arr| arr.first())
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"))
                .and_then(|t| t.as_str())
        {
            return Some((model.to_string(), text.trim().to_string()));
        }
    }

    None
}

#[derive(Debug, Deserialize)]
struct ShellExecRequest {
    command: String,
    /// Set by the dashboard after the person confirms this one command. It is a consent prompt,
    /// not a security boundary: the page that sends the command also sends this flag.
    #[serde(default)]
    confirmed: bool,
}

fn is_destructive_shell(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    lower.contains("rm -rf /")
        || lower.contains("rm -fr /")
        || lower.contains("mkfs.")
        || lower.contains(":(){")
        || lower.contains("dd if=/dev/")
}

pub(crate) async fn exec_inline_shell(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > 16 * 1024 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Command body too large." }),
        );
    }
    let Ok(req) = serde_json::from_slice::<ShellExecRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected JSON with command." }),
        );
    };
    let command = req.command.trim().to_string();
    if command.is_empty() || command.len() > 8192 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Command must be 1..8192 chars." }),
        );
    }

    let gate_mode = state
        .permission_state
        .lock()
        .map(|g| g.gate_mode.clone())
        .unwrap_or_else(|_| "ask".to_string());
    // `!cmd` runs on the host, outside the command booth. Under Guarded (Ask) nothing runs
    // without a per-command confirmation, so the tier's name stays true for inline shell too.
    if gate_mode == "ask" && !req.confirmed {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({
                "error": "needs_confirmation",
                "message": "Guarded (Ask) asks before running a shell command on this machine. It runs outside the sandbox.",
                "command": command,
            }),
        );
    }
    if gate_mode == "ask" && is_destructive_shell(&command) {
        return json_response(
            &state,
            StatusCode::FORBIDDEN,
            json!({
                "error": "blocked_by_gate",
                "message": "Blocked destructive command under Guarded (Ask) permission tier."
            }),
        );
    }

    let project = state.current_project();
    let started = std::time::Instant::now();
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(&command).current_dir(&project);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(15), cmd.output()).await {
        Ok(Ok(out)) => {
            let stdout = bounded_utf8(
                &redact_string(&String::from_utf8_lossy(&out.stdout)).0,
                32 * 1024,
            );
            let stderr = bounded_utf8(
                &redact_string(&String::from_utf8_lossy(&out.stderr)).0,
                32 * 1024,
            );
            let exit_code = out
                .status
                .code()
                .unwrap_or(if out.status.success() { 0 } else { 1 });
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "ok": out.status.success(),
                    "command": bounded_utf8(&redact_string(&command).0, 512),
                    "exit_code": exit_code,
                    "stdout": stdout,
                    "stderr": stderr,
                    "duration_ms": started.elapsed().as_millis() as u64,
                }),
            )
        }
        Ok(Err(err)) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "exec_failed", "message": format!("Failed to spawn shell: {err}") }),
        ),
        Err(_) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": false,
                "command": bounded_utf8(&redact_string(&command).0, 512),
                "exit_code": 124,
                "stdout": "",
                "stderr": "Command timed out after 15s.",
                "duration_ms": started.elapsed().as_millis() as u64,
            }),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct AttachmentRequest {
    name: String,
    mime: String,
    data_base64: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

fn decode_base64(raw: &str) -> Result<Vec<u8>, &'static str> {
    let cleaned: Vec<u8> = raw.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !cleaned.len().is_multiple_of(4) {
        return Err("Invalid base64 length");
    }
    let val_of = |b: u8| -> Result<u8, &'static str> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("Invalid base64 character"),
        }
    };
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for chunk in cleaned.chunks_exact(4) {
        let a = val_of(chunk[0])?;
        let b = val_of(chunk[1])?;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        if c_pad && !d_pad {
            return Err("Invalid base64 padding");
        }
        let c = if c_pad { 0 } else { val_of(chunk[2])? };
        let d = if d_pad { 0 } else { val_of(chunk[3])? };
        out.push((a << 2) | (b >> 4));
        if !c_pad {
            out.push((b << 4) | (c >> 2));
        }
        if !d_pad {
            out.push((c << 6) | d);
        }
    }
    Ok(out)
}

fn sanitize_filename_stem(raw: &str) -> String {
    let base = Path::new(raw)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("screenshot");
    let mut clean: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(40)
        .collect();
    if clean.is_empty() {
        clean = "screenshot".to_string();
    }
    clean
}

pub(crate) async fn save_attachment(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > (25 * 1024 * 1024) / 10 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "too_large", "message": "Attachment exceeds 2.5 MB limit." }),
        );
    }
    let Ok(req) = serde_json::from_slice::<AttachmentRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid attachment JSON." }),
        );
    };
    let ext = match req.mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "unsupported_mime", "message": "Only PNG, JPEG, WebP, and GIF images are supported." }),
            );
        }
    };
    let b64_payload = req
        .data_base64
        .split_once(',')
        .map(|(_, rhs)| rhs)
        .unwrap_or(req.data_base64.as_str());
    let Ok(bytes) = decode_base64(b64_payload) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_base64", "message": "Could not decode image base64 data." }),
        );
    };

    let project = state.current_project();
    let attachments_dir = Path::new(".recode").join("attachments");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let stem = sanitize_filename_stem(&req.name);
    let fname = format!("{ts}-{stem}.{ext}");
    let target = match crate::project_fs::write_project_file(
        &project,
        &attachments_dir.join(&fname),
        &bytes,
    ) {
        Ok(target) => target,
        Err(message) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "write_failed", "message": message }),
            );
        }
    };
    let rel = format!(".recode/attachments/{fname}");
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "path": target.display().to_string(),
            "relative_path": rel,
            "bytes": bytes.len(),
            "mime": req.mime,
            "width": req.width,
            "height": req.height,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::discover_skills_in;
    use std::path::Path;

    #[test]
    fn bundled_engineering_skills_parse_cleanly() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let mut skills = Vec::new();
        discover_skills_in(root, ".agents/skills", "agents", &mut skills);
        let expected = [
            "first-principles",
            "api-design",
            "simplify",
            "swarm",
            "decisions",
            "catch-up",
            "pr-brief",
        ];
        for name in expected {
            assert!(
                skills.iter().any(|s| s.name == name),
                "missing bundled skill {name}"
            );
            let raw =
                std::fs::read_to_string(root.join(".agents/skills").join(name).join("SKILL.md"))
                    .expect("skill SKILL.md readable");
            let parsed = recode_ext::riffs::parse_selected(&raw)
                .unwrap_or_else(|e| panic!("skill {name} failed parse_selected: {e}"));
            assert_eq!(parsed.name, name);
        }
    }
}
