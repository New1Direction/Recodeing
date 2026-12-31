//! Fuzzy `@file` & `@symbol` Context Autocomplete Engine (`/api/context/suggest`).
//!
//! Uses `recode_ffi::fuzzy_rank_indices` over workspace paths and top-level symbol declarations
//! (`fn`, `struct`, `enum`, `trait`, `class`, `function`, `interface`, `type`, `def`) with token
//! budget estimates (`~N tok`), while strictly skipping `.git`, `target`, `node_modules`, and
//! secret files (`.env*`, `*.pem`, `*.key`).

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use recode_core::home_folder::Wide;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

const MAX_SCANNED_FILES: usize = 1_600;
const MAX_SYMBOL_SCAN_FILES: usize = 240;
const MAX_SYMBOL_FILE_BYTES: u64 = 192 * 1024;
const MAX_CANDIDATES: usize = 4_000;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new().route("/api/context/suggest", get(get_context_suggestions))
}

#[derive(Debug, Default, Deserialize)]
struct SuggestQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ContextCandidate {
    pub kind: &'static str,
    pub label: String,
    pub insert_text: String,
    pub path: String,
    pub line: Option<usize>,
    pub est_tokens: u64,
    #[serde(skip)]
    rank_key: String,
}

fn is_ignored_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".recode"
            | "target"
            | "node_modules"
            | "dist"
            | "build"
            | ".next"
            | ".turbo"
            | "__pycache__"
            | ".venv"
            | "venv"
            | "vendor"
    )
}

fn is_secret_or_binary_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == ".env" || lower.starts_with(".env.") {
        return true;
    }
    matches!(
        Path::new(&lower).extension().and_then(|e| e.to_str()),
        Some(
            "pem"
                | "key"
                | "p12"
                | "pfx"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "ico"
                | "mp4"
                | "webm"
                | "wasm"
                | "zip"
                | "gz"
                | "tar"
                | "pdf"
                | "db"
                | "sqlite"
                | "lock"
        )
    )
}

fn is_symbol_source_ext(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "swift")
    )
}

fn extract_symbol_name(trimmed: &str) -> Option<&str> {
    let prefixes = [
        "pub(crate) async fn ",
        "pub async fn ",
        "async fn ",
        "pub(crate) fn ",
        "pub fn ",
        "fn ",
        "pub(crate) struct ",
        "pub struct ",
        "struct ",
        "pub(crate) enum ",
        "pub enum ",
        "enum ",
        "pub trait ",
        "trait ",
        "export async function ",
        "export function ",
        "async function ",
        "function ",
        "export class ",
        "class ",
        "export interface ",
        "interface ",
        "export type ",
        "async def ",
        "def ",
        "func ",
    ];
    for prefix in prefixes {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let ident_end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            if ident_end >= 3 {
                return Some(&rest[..ident_end]);
            }
        }
    }
    None
}

/// The files that can be named. In a home folder (`wide`) nothing is looked through: only the folder that `query` names
/// is listed, and without one the project itself.
fn walk_workspace_candidates(
    root: &Path,
    wide: Option<Wide>,
    query: &str,
    include_symbols: bool,
) -> Vec<ContextCandidate> {
    let from = match wide.and(query.rsplit_once('/')) {
        Some((folder, _)) => match named_folder(root, folder) {
            Some(folder) => folder,
            None => return Vec::new(),
        },
        None => root.to_path_buf(),
    };
    let mut stack = vec![from];
    let mut files_seen = 0usize;
    let mut symbol_files = 0usize;
    let mut out = Vec::new();

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut sorted: Vec<_> = entries.filter_map(Result::ok).collect();
        sorted.sort_by_key(|e| e.file_name());
        for entry in sorted {
            if files_seen >= MAX_SCANNED_FILES || out.len() >= MAX_CANDIDATES {
                return out;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if ft.is_dir() {
                if wide.is_none() && !is_ignored_dir(&name_str) {
                    stack.push(entry.path());
                }
                continue;
            }
            if !ft.is_file() || is_secret_or_binary_name(&name_str) {
                continue;
            }
            let path = entry.path();
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if rel_str.is_empty() || rel_str.contains('\n') {
                continue;
            }
            let bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let est_tokens = (bytes / 4).max(1);
            files_seen += 1;

            out.push(ContextCandidate {
                kind: "file",
                label: rel_str.clone(),
                insert_text: format!("@{rel_str}"),
                path: rel_str.clone(),
                line: None,
                est_tokens,
                rank_key: rel_str.clone(),
            });

            if include_symbols
                && symbol_files < MAX_SYMBOL_SCAN_FILES
                && bytes <= MAX_SYMBOL_FILE_BYTES
                && is_symbol_source_ext(&path)
                && let Ok(content) = fs::read_to_string(&path)
            {
                symbol_files += 1;
                for (idx, line) in content.lines().enumerate() {
                    if out.len() >= MAX_CANDIDATES {
                        break;
                    }
                    let trimmed = line.trim_start();
                    if let Some(sym) = extract_symbol_name(trimmed) {
                        let line_no = idx + 1;
                        out.push(ContextCandidate {
                            kind: "symbol",
                            label: format!("{sym}  ({rel_str}:{line_no})"),
                            insert_text: format!("@{rel_str}:{line_no}"),
                            path: rel_str.clone(),
                            line: Some(line_no),
                            est_tokens: est_tokens.min(320),
                            rank_key: format!("{sym} {rel_str}"),
                        });
                    }
                }
            }
        }
    }
    out
}

/// `folder` in the project, when no part of it is a link.
fn named_folder(root: &Path, folder: &str) -> Option<PathBuf> {
    let mut at = root.to_path_buf();
    for part in Path::new(folder).components() {
        let Component::Normal(name) = part else {
            return None;
        };
        at.push(name);
        if !fs::symlink_metadata(&at).ok()?.is_dir() {
            return None;
        }
    }
    Some(at)
}

pub(crate) fn suggest_in_root(
    root: &Path,
    wide: Option<Wide>,
    raw_query: &str,
    limit: usize,
) -> Vec<ContextCandidate> {
    let clamped_limit = limit.clamp(1, 24);
    let query: String = raw_query
        .trim()
        .trim_start_matches('@')
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    let include_symbols = query.len() >= 2;
    let mut all = Vec::new();
    if root.join(".git").exists() {
        all.push(ContextCandidate {
            kind: "git",
            label: "diff  (working-tree git diff & changed files)".into(),
            insert_text: "@diff".into(),
            path: "@diff".into(),
            line: None,
            est_tokens: 180,
            rank_key: "diff changes working tree git".into(),
        });
        all.push(ContextCandidate {
            kind: "git",
            label: "git  (branch status & recent commits)".into(),
            insert_text: "@git".into(),
            path: "@git".into(),
            line: None,
            est_tokens: 90,
            rank_key: "git commits log branch status".into(),
        });
    }
    all.extend(walk_workspace_candidates(
        root,
        wide,
        &query,
        include_symbols,
    ));
    if all.is_empty() {
        return Vec::new();
    }
    if query.is_empty() {
        return all.into_iter().take(clamped_limit).collect();
    }

    let keys: Vec<&str> = all.iter().map(|c| c.rank_key.as_str()).collect();
    if let Ok(indices) = recode_ffi::fuzzy_rank_indices(&keys, &query, clamped_limit)
        && !indices.is_empty()
    {
        return indices
            .into_iter()
            .filter_map(|i| all.get(i).cloned())
            .collect();
    }

    let q_lower = query.to_ascii_lowercase();
    all.into_iter()
        .filter(|c| c.rank_key.to_ascii_lowercase().contains(&q_lower))
        .take(clamped_limit)
        .collect()
}

async fn get_context_suggestions(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(q): Query<SuggestQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let root = state.current_project();
    let limit = q.limit.unwrap_or(10);
    let query = q.q;
    let wide = state.wide();
    let items = tokio::task::spawn_blocking(move || suggest_in_root(&root, wide, &query, limit))
        .await
        .unwrap_or_default();
    json_response(&state, StatusCode::OK, json!({ "items": items }))
}

#[cfg(test)]
mod tests {
    use super::suggest_in_root;
    use std::fs;

    #[test]
    fn ranks_fuzzy_files_and_symbols_and_skips_env_secrets() {
        let tmp = tempfile::tempdir().ok();
        let Some(dir) = tmp else {
            return;
        };
        let src = dir.path().join("src");
        let _ = fs::create_dir_all(&src);
        let _ = fs::write(
            src.join("billing_engine.rs"),
            "pub fn compute_invoice_total() -> u64 { 42 }\n",
        );
        let _ = fs::write(dir.path().join(".env"), "SECRET_KEY=topsecret\n");

        let file_hits = suggest_in_root(dir.path(), None, "bilen", 8);
        assert!(file_hits.iter().any(|c| c.path == "src/billing_engine.rs"));

        let sym_hits = suggest_in_root(dir.path(), None, "compute_invoice", 8);
        assert!(
            sym_hits
                .iter()
                .any(|c| c.kind == "symbol" && c.insert_text == "@src/billing_engine.rs:1")
        );

        let env_hits = suggest_in_root(dir.path(), None, "env", 8);
        assert!(!env_hits.iter().any(|c| c.path.contains(".env")));
    }
}
