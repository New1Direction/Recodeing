//! Authenticated workspace file explorer and inline editor endpoints (`GET /api/files`, `POST /api/files/read|write|delete`).

use crate::home_reach::{Act, HomeReach};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_core::home_folder::Wide;
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::json;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::fs;

const MAX_BODY_BYTES: usize = 320 * 1024;
const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_LIST_FILES: usize = 400;
const MAX_WALK_DEPTH: usize = 8;
const MAX_SEARCH_MATCHES: usize = 80;

const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist-web",
    ".next",
    "dist",
    ".venv",
    "__pycache__",
];

#[derive(Debug, Deserialize)]
struct PathRequest {
    path: String,
}

#[derive(Debug, Deserialize)]
struct WriteFileRequest {
    path: String,
    content: String,
}

#[derive(Debug, Deserialize)]
struct RenameFileRequest {
    from: String,
    to: String,
}

#[derive(Debug, Deserialize)]
struct SearchFilesRequest {
    query: String,
    #[serde(default)]
    case_sensitive: bool,
}

fn safe_rel_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_start_matches("./");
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

fn bad_request(state: &Shared, error: &str, message: &str) -> Response {
    json_response(
        state,
        StatusCode::BAD_REQUEST,
        json!({ "error": error, "message": message }),
    )
}

/// The refusal of a file that the page may not `act` on, when the project is the person's home folder.
fn out_of_reach(state: &Shared, file: &Path, act: Act) -> Option<Response> {
    match HomeReach::of(state) {
        Ok(reach) => {
            let refusal = reach?.refusal(file, act)?;
            Some(bad_request(state, "guarded_file", refusal))
        }
        Err(error) => Some(bad_request(state, "guarded_file", &error.to_string())),
    }
}

/// The files of a project that a list or a search is about, in order.
struct Listed {
    files: Vec<(String, u64)>,
    /// What the person should know when these are not all.
    note: Option<String>,
}

/// `wide`: the project is the person's home folder or holds it, so only the files directly in it are listed.
fn listed(project: &Path, wide: Option<Wide>) -> Listed {
    let mut files = Vec::new();
    let from = if wide.is_some() { MAX_WALK_DEPTH } else { 0 };
    collect_files_recursive(project, project, from, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let first = (files.len() >= MAX_LIST_FILES)
        .then(|| format!("Only the first {MAX_LIST_FILES} files are looked at here."));
    let note = match wide {
        Some(Wide::Home) => Some(
            "Only the files directly in your home folder are looked at here. Open a folder in it to see more."
                .to_owned(),
        ),
        Some(Wide::HoldsHome) => Some(
            "Only the files directly in this folder are looked at here: your home folder is in it. Open a folder in it to see more."
                .to_owned(),
        ),
        None => first,
    };
    Listed { files, note }
}

fn collect_files_recursive(root: &Path, dir: &Path, depth: usize, out: &mut Vec<(String, u64)>) {
    if depth > MAX_WALK_DEPTH || out.len() >= MAX_LIST_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<std::fs::DirEntry> = entries.flatten().collect();
    items.sort_by_key(|a| a.file_name());
    for entry in items {
        if out.len() >= MAX_LIST_FILES {
            break;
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
            if SKIP_DIRS.contains(&name_str.as_ref()) {
                continue;
            }
            collect_files_recursive(root, &entry.path(), depth + 1, out);
        } else if ft.is_file()
            && let Ok(rel) = entry.path().strip_prefix(root)
        {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            out.push((rel_str, size));
        }
    }
}

pub(crate) async fn list_files(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let project = state.current_project();
    let project_name = project
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "workspace".to_string());

    let wide = state.wide();
    let Ok(Listed { files, note }) =
        tokio::task::spawn_blocking(move || listed(&project, wide)).await
    else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "list_failed", "message": "The files could not be listed." }),
        );
    };

    let payload_files: Vec<serde_json::Value> = files
        .into_iter()
        .map(|(path, size)| json!({ "path": path, "size": size }))
        .collect();

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "root": state.current_project().to_string_lossy(),
            "project_name": project_name,
            "files": payload_files,
            "note": note,
        }),
    )
}

pub(crate) async fn read_file(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return bad_request(&state, "bad_request", "Request body too large.");
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return bad_request(&state, "bad_request", "Request body must be UTF-8 JSON.");
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return bad_request(&state, "bad_request", "Malformed JSON request.");
    };
    let Ok(req) = serde_json::from_value::<PathRequest>(val) else {
        return bad_request(&state, "bad_request", "Missing file path.");
    };
    let Some(rel_path) = safe_rel_path(&req.path) else {
        return bad_request(&state, "bad_request", "Unsafe or invalid relative path.");
    };

    if let Some(refused) = out_of_reach(&state, &rel_path, Act::Read) {
        return refused;
    }

    let project = state.current_project();
    let abs = project.join(&rel_path);
    let Ok(canon_root) = std::fs::canonicalize(&project) else {
        return bad_request(&state, "not_found", "Workspace root unavailable.");
    };
    let Ok(meta) = std::fs::symlink_metadata(&abs) else {
        return bad_request(&state, "not_found", "File does not exist.");
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return bad_request(&state, "bad_request", "Refusing symlink or non-file path.");
    }
    if meta.len() > MAX_FILE_BYTES as u64 {
        return bad_request(
            &state,
            "too_large",
            "File exceeds 256 KB editor preview limit.",
        );
    }
    let Ok(canon_file) = std::fs::canonicalize(&abs) else {
        return bad_request(&state, "not_found", "Could not resolve file path.");
    };
    if !canon_file.starts_with(&canon_root) {
        return bad_request(&state, "bad_request", "File escapes workspace root.");
    }

    let Ok(bytes) = fs::read(&canon_file).await else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "read_failed", "message": "Could not read file." }),
        );
    };
    if bytes.contains(&0) {
        return bad_request(
            &state,
            "binary_file",
            "Binary files cannot be opened in the text editor.",
        );
    }
    let Ok(content) = String::from_utf8(bytes) else {
        return bad_request(&state, "encoding_error", "File is not valid UTF-8 text.");
    };

    let size = content.len();
    let lines = content.lines().count().max(1);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "path": rel_path.to_string_lossy().replace('\\', "/"),
            "content": content,
            "size": size,
            "lines": lines,
        }),
    )
}

/// True when the deepest ancestor of `path` that already exists resolves inside `canon_root`.
/// Directories created below that ancestor are new, real directories, so they stay inside too.
fn nearest_existing_ancestor_is_within(path: &Path, canon_root: &Path) -> bool {
    path.ancestors()
        .find_map(|ancestor| std::fs::canonicalize(ancestor).ok())
        .is_some_and(|canon| canon.starts_with(canon_root))
}

pub(crate) async fn write_file(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return bad_request(&state, "bad_request", "Request body too large.");
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return bad_request(&state, "bad_request", "Request body must be UTF-8 JSON.");
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return bad_request(&state, "bad_request", "Malformed JSON request.");
    };
    let Ok(req) = serde_json::from_value::<WriteFileRequest>(val) else {
        return bad_request(&state, "bad_request", "Missing path or content.");
    };
    if req.content.len() > MAX_FILE_BYTES {
        return bad_request(&state, "too_large", "File content exceeds 256 KB limit.");
    }
    let Some(rel_path) = safe_rel_path(&req.path) else {
        return bad_request(&state, "bad_request", "Unsafe or invalid relative path.");
    };

    if let Some(refused) = out_of_reach(&state, &rel_path, Act::Change) {
        return refused;
    }

    let project = state.current_project();
    let Ok(canon_root) = std::fs::canonicalize(&project) else {
        return bad_request(&state, "not_found", "Workspace root unavailable.");
    };
    let abs = project.join(&rel_path);
    if let Some(parent) = abs.parent() {
        // Check before creating anything: a symlinked directory inside the workspace must not
        // let `create_dir_all` make directories outside it.
        if !nearest_existing_ancestor_is_within(parent, &canon_root) {
            return bad_request(
                &state,
                "bad_request",
                "Target directory escapes workspace root.",
            );
        }
        if let Err(err) = fs::create_dir_all(parent).await {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "write_failed", "message": format!("Could not create parent directory: {err}") }),
            );
        }
        let Ok(canon_parent) = std::fs::canonicalize(parent) else {
            return bad_request(&state, "bad_request", "Could not resolve parent directory.");
        };
        if !canon_parent.starts_with(&canon_root) {
            return bad_request(
                &state,
                "bad_request",
                "Target directory escapes workspace root.",
            );
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(&abs) {
        if meta.file_type().is_symlink() || meta.is_dir() {
            return bad_request(
                &state,
                "bad_request",
                "Refusing to overwrite symlink or directory.",
            );
        }
        let Ok(canon_existing) = std::fs::canonicalize(&abs) else {
            return bad_request(&state, "bad_request", "Could not verify target file.");
        };
        if !canon_existing.starts_with(&canon_root) {
            return bad_request(&state, "bad_request", "Target file escapes workspace root.");
        }
    }

    if let Err(err) = fs::write(&abs, req.content.as_bytes()).await {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "write_failed", "message": format!("Could not write file: {err}") }),
        );
    }

    let size = req.content.len();
    let lines = req.content.lines().count().max(1);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "path": rel_path.to_string_lossy().replace('\\', "/"),
            "size": size,
            "lines": lines,
        }),
    )
}

pub(crate) async fn delete_file(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return bad_request(&state, "bad_request", "Request body too large.");
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return bad_request(&state, "bad_request", "Request body must be UTF-8 JSON.");
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return bad_request(&state, "bad_request", "Malformed JSON request.");
    };
    let Ok(req) = serde_json::from_value::<PathRequest>(val) else {
        return bad_request(&state, "bad_request", "Missing file path.");
    };
    let Some(rel_path) = safe_rel_path(&req.path) else {
        return bad_request(&state, "bad_request", "Unsafe or invalid relative path.");
    };

    if let Some(refused) = out_of_reach(&state, &rel_path, Act::Change) {
        return refused;
    }

    let project = state.current_project();
    let abs = project.join(&rel_path);
    let Ok(canon_root) = std::fs::canonicalize(&project) else {
        return bad_request(&state, "not_found", "Workspace root unavailable.");
    };
    let Ok(meta) = std::fs::symlink_metadata(&abs) else {
        return bad_request(&state, "not_found", "File does not exist.");
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return bad_request(
            &state,
            "bad_request",
            "Refusing to delete symlink or non-file.",
        );
    }
    let Ok(canon_file) = std::fs::canonicalize(&abs) else {
        return bad_request(&state, "not_found", "Could not resolve file path.");
    };
    if !canon_file.starts_with(&canon_root) {
        return bad_request(&state, "bad_request", "File escapes workspace root.");
    }
    if let Err(err) = fs::remove_file(&canon_file).await {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "delete_failed", "message": format!("Could not remove file: {err}") }),
        );
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "path": rel_path.to_string_lossy().replace('\\', "/"),
        }),
    )
}

pub(crate) async fn rename_file(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return bad_request(&state, "bad_request", "Request body too large.");
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return bad_request(&state, "bad_request", "Request body must be UTF-8 JSON.");
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return bad_request(&state, "bad_request", "Malformed JSON request.");
    };
    let Ok(req) = serde_json::from_value::<RenameFileRequest>(val) else {
        return bad_request(&state, "bad_request", "Missing source or destination path.");
    };
    let Some(from_rel) = safe_rel_path(&req.from) else {
        return bad_request(&state, "bad_request", "Unsafe or invalid source path.");
    };
    let Some(to_rel) = safe_rel_path(&req.to) else {
        return bad_request(&state, "bad_request", "Unsafe or invalid destination path.");
    };

    let from_norm = from_rel.to_string_lossy().replace('\\', "/");
    let to_norm = to_rel.to_string_lossy().replace('\\', "/");
    if from_norm == to_norm {
        return json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "from": from_norm, "to": to_norm }),
        );
    }

    for file in [&from_rel, &to_rel] {
        if let Some(refused) = out_of_reach(&state, file, Act::Change) {
            return refused;
        }
    }

    let project = state.current_project();
    let Ok(canon_root) = std::fs::canonicalize(&project) else {
        return bad_request(&state, "not_found", "Workspace root unavailable.");
    };
    let from_abs = project.join(&from_rel);
    let Ok(from_meta) = std::fs::symlink_metadata(&from_abs) else {
        return bad_request(&state, "not_found", "Source file does not exist.");
    };
    if from_meta.file_type().is_symlink() || !from_meta.is_file() {
        return bad_request(
            &state,
            "bad_request",
            "Refusing symlink or non-file source.",
        );
    }
    let Ok(canon_from) = std::fs::canonicalize(&from_abs) else {
        return bad_request(&state, "not_found", "Could not resolve source file.");
    };
    if !canon_from.starts_with(&canon_root) {
        return bad_request(&state, "bad_request", "Source file escapes workspace root.");
    }

    let to_abs = project.join(&to_rel);
    if std::fs::symlink_metadata(&to_abs).is_ok() {
        return bad_request(&state, "already_exists", "Destination path already exists.");
    }
    if let Some(parent) = to_abs.parent() {
        if let Err(err) = fs::create_dir_all(parent).await {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "rename_failed", "message": format!("Could not create destination directory: {err}") }),
            );
        }
        let Ok(canon_parent) = std::fs::canonicalize(parent) else {
            return bad_request(
                &state,
                "bad_request",
                "Could not resolve destination directory.",
            );
        };
        if !canon_parent.starts_with(&canon_root) {
            return bad_request(
                &state,
                "bad_request",
                "Destination directory escapes workspace root.",
            );
        }
    }

    if let Err(err) = fs::rename(&canon_from, &to_abs).await {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "rename_failed", "message": format!("Could not rename file: {err}") }),
        );
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "from": from_norm,
            "to": to_norm,
        }),
    )
}

pub(crate) async fn search_files(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return bad_request(&state, "bad_request", "Request body too large.");
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return bad_request(&state, "bad_request", "Request body must be UTF-8 JSON.");
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return bad_request(&state, "bad_request", "Malformed JSON request.");
    };
    let Ok(req) = serde_json::from_value::<SearchFilesRequest>(val) else {
        return bad_request(&state, "bad_request", "Missing search query.");
    };
    let query = req.query.trim().to_string();
    if query.is_empty() || query.len() > 200 {
        return bad_request(
            &state,
            "bad_request",
            "Search query must be 1 to 200 characters.",
        );
    }

    let project = state.current_project();
    let case_sensitive = req.case_sensitive;
    let query_clone = query.clone();
    let wide = state.wide();
    let reach = match HomeReach::of(&state) {
        Ok(reach) => reach,
        Err(error) => return bad_request(&state, "guarded_file", &error.to_string()),
    };
    let searched = tokio::task::spawn_blocking(move || {
        let Listed { mut files, note } = listed(&project, wide);
        if let Some(reach) = &reach {
            files.retain(|(file, _)| reach.refusal(Path::new(file), Act::Read).is_none());
        }

        let needle = if case_sensitive {
            query_clone.clone()
        } else {
            query_clone.to_lowercase()
        };
        let mut hits = Vec::new();
        let mut cut_off = false;

        for (rel, size) in files {
            if size > MAX_FILE_BYTES as u64 {
                continue;
            }
            let Ok(raw) = std::fs::read(project.join(&rel)) else {
                continue;
            };
            if raw.contains(&0) {
                continue;
            }
            let Ok(txt) = String::from_utf8(raw) else {
                continue;
            };
            for (idx, line) in txt.lines().enumerate() {
                let hay = if case_sensitive {
                    std::borrow::Cow::Borrowed(line)
                } else {
                    std::borrow::Cow::Owned(line.to_lowercase())
                };
                if let Some(pos) = hay.find(&needle) {
                    let col = hay[..pos].chars().count() + 1;
                    let preview_raw: String = line.trim().chars().take(180).collect();
                    let (preview, _) = redact_string(&preview_raw);
                    hits.push(json!({
                        "path": rel,
                        "line": idx + 1,
                        "column": col,
                        "preview": preview,
                    }));
                    if hits.len() >= MAX_SEARCH_MATCHES {
                        cut_off = true;
                        break;
                    }
                }
            }
            if cut_off {
                break;
            }
        }
        (hits, cut_off, note)
    })
    .await;
    let Ok((matches, truncated, note)) = searched else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "search_failed", "message": "The files could not be searched." }),
        );
    };

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "query": query,
            "matches": matches,
            "truncated": truncated,
            "note": note,
        }),
    )
}

pub(crate) async fn get_graph(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    if state.wide().is_some() {
        return bad_request(
            &state,
            "home_folder",
            "This map is made from one project. Your home folder holds too much for it: open a folder in it.",
        );
    }
    let result = tokio::task::spawn_blocking(move || {
        recode_tools::build_code_graph(
            &project,
            &project,
            None,
            160,
            &recode_tools::ExecutionOptions::default(),
        )
    })
    .await
    .unwrap_or_else(|e| Err(format!("graph task panicked: {e}")));

    match result {
        Ok(graph) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "graph": graph }),
        ),
        Err(message) => bad_request(&state, "graph_failed", &message),
    }
}

#[cfg(test)]
mod tests {
    use super::nearest_existing_ancestor_is_within;

    #[cfg(unix)]
    #[test]
    fn a_symlinked_directory_cannot_place_new_directories_outside_the_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let canon_root = std::fs::canonicalize(&root).unwrap();

        assert!(nearest_existing_ancestor_is_within(
            &root.join("src").join("new").join("deeper"),
            &canon_root
        ));
        assert!(!nearest_existing_ancestor_is_within(
            &root.join("link").join("new").join("deeper"),
            &canon_root
        ));
        assert!(!outside.join("new").exists());
    }
}
