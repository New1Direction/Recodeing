//! REST API for Bitter-Lesson deterministic memory projection & search.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_core::Coded;
use recode_store::{ReelPage, ReelQuery, Store, Take};
use recode_tape::memory::{
    TakeProjectionInput, project_take_to_memory, recent_index_snippet, resolve_memory_dir,
    search_memory,
};
use serde::Deserialize;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_SEARCH_BODY: usize = 4096;

#[derive(Debug, Deserialize)]
struct MemorySearchRequest {
    query: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    regex: bool,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    15
}

pub(crate) fn resolve_mem_dir(state: &Shared) -> Option<PathBuf> {
    if state.dirs_override.is_some() {
        return state.resolve_dirs().map(|d| d.data.join("memory"));
    }
    state.resolve_dirs().map(|d| resolve_memory_dir(&d.data))
}

fn resolve_db_path(state: &Shared) -> Option<PathBuf> {
    state
        .config
        .db_path
        .clone()
        .or_else(|| state.resolve_dirs().map(|d| d.db_file()))
}

fn count_md_files(dir: &Path) -> (usize, u64) {
    let mut files = 0usize;
    let mut bytes = 0u64;
    let Ok(entries) = fs::read_dir(dir) else {
        return (0, 0);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let (cf, cb) = count_md_files(&path);
            files += cf;
            bytes += cb;
        } else if path.extension().and_then(|e| e.to_str()) == Some("md")
            && let Ok(meta) = entry.metadata()
        {
            files += 1;
            bytes += meta.len();
        }
    }
    (files, bytes)
}

pub(crate) async fn get_memory_status(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(mem_dir) = resolve_mem_dir(&state) else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "No data directory available for memory" }),
        );
    };
    let project = state.current_project().to_string_lossy().into_owned();
    let res = tokio::task::spawn_blocking(move || {
        let (indexed_files, total_bytes) = count_md_files(&mem_dir);
        let snippet = recent_index_snippet(&mem_dir, &project, 12).unwrap_or_default();
        let project_index_lines = snippet.lines().count();
        json!({
            "ok": true,
            "memory_dir": mem_dir.to_string_lossy(),
            "indexed_files": indexed_files,
            "total_bytes": total_bytes,
            "project_index_lines": project_index_lines,
        })
    })
    .await;

    match res {
        Ok(val) => json_response(&state, StatusCode::OK, val),
        Err(err) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": format!("Memory status failed: {err}") }),
        ),
    }
}

/// Why a chat could not be written to memory.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct MemoryUnwritten(String);

impl Coded for MemoryUnwritten {
    fn code(&self) -> &'static str {
        "memory_unwritten"
    }
}

/// Writes what was said in `take` to memory. A chat without a message has no file.
pub(crate) fn write_to_memory(
    store: &Store,
    mem_dir: &Path,
    take: &Take,
) -> Result<bool, MemoryUnwritten> {
    let Ok(stored) = store.messages(&take.id) else {
        return Ok(false);
    };
    if stored.is_empty() {
        return Ok(false);
    }
    let messages: Vec<_> = stored.iter().map(|one| (one.seq, &one.message)).collect();
    let model = take.model.to_string();
    let input = TakeProjectionInput {
        take_id: take.id.as_str(),
        title: take.title.as_deref(),
        project_root: &take.project_root,
        model: &model,
        created_ms: take.created_ms,
        updated_ms: take.updated_ms,
        messages: &messages,
    };
    project_take_to_memory(mem_dir, &input).map_err(MemoryUnwritten)?;
    Ok(true)
}

pub(crate) async fn backfill_memory(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(mem_dir) = resolve_mem_dir(&state) else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "No data directory available for memory" }),
        );
    };
    let Some(db_path) = resolve_db_path(&state) else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "projected_takes": 0, "memory_dir": mem_dir.to_string_lossy() }),
        );
    };
    if !db_path.exists() {
        return json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "projected_takes": 0, "memory_dir": mem_dir.to_string_lossy() }),
        );
    }

    let res = tokio::task::spawn_blocking(move || -> Result<(usize, PathBuf), String> {
        let store = Store::open(&db_path).map_err(|err| format!("Failed opening DB: {err}"))?;
        let entries = store
            .reel(&ReelQuery::default(), &ReelPage::first(500))
            .map_err(|err| format!("Failed listing takes: {err}"))?;
        let mut projected = 0usize;
        for entry in entries {
            let written = write_to_memory(&store, &mem_dir, &entry.take);
            projected += usize::from(written.map_err(|error| error.to_string())?);
        }
        Ok((projected, mem_dir))
    })
    .await;

    match res {
        Ok(Ok((projected_takes, mem_dir))) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "projected_takes": projected_takes,
                "memory_dir": mem_dir.to_string_lossy(),
            }),
        ),
        Ok(Err(err)) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": err }),
        ),
        Err(err) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": format!("Backfill failed: {err}") }),
        ),
    }
}

pub(crate) async fn search_memory_endpoint(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_SEARCH_BODY {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Request body too large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<MemorySearchRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON memory search request" }),
        );
    };
    let Some(mem_dir) = resolve_mem_dir(&state) else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "No data directory available" }),
        );
    };
    let project = state.current_project().to_string_lossy().into_owned();
    let scope_all = req.scope.as_deref() == Some("all");
    let query = req.query;
    let is_regex = req.regex;
    let limit = req.limit.clamp(1, 50);

    let res = tokio::task::spawn_blocking(move || {
        search_memory(
            &mem_dir,
            &query,
            if scope_all {
                None
            } else {
                Some(project.as_str())
            },
            is_regex,
            limit,
        )
    })
    .await;

    match res {
        Ok(Ok(matches)) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "count": matches.len(),
                "matches": matches,
            }),
        ),
        Ok(Err(err)) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": err })),
        Err(err) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": format!("Memory search failed: {err}") }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use axum::http::StatusCode;
    use recode_core::{Block, Gain, Message, ModelRef};
    use recode_store::{NewTake, Store};
    use serde_json::{Value, json};
    use std::sync::Arc;

    #[tokio::test]
    async fn memory_api_backfills_status_and_searches_projected_logs() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = temp_dirs(temp.path());
        std::fs::create_dir_all(&dirs.data).unwrap();
        let db_path = dirs.db_file();
        let store = Store::open(&db_path).unwrap();

        let project_root = "/tmp/mem-proj";
        let model = ModelRef::parse("anthropic/claude-sonnet-5-5").unwrap();
        let new_take = NewTake::new(project_root, project_root, Gain::Warm, model);
        let take = store.create_take(&new_take).unwrap();
        store
            .append_message(&take.id, &Message::user("Investigate flaky Seatbelt test"))
            .unwrap();
        store
            .append_message(
                &take.id,
                &Message::assistant(vec![Block::text("Seatbelt denial fixed in booth.rs")]),
            )
            .unwrap();
        drop(store);

        let mut shared =
            Arc::try_unwrap(test_state("demo", Some(db_path))).unwrap_or_else(|_| panic!("unique"));
        shared.dirs_override = Some(dirs);
        shared.project_dir = std::sync::RwLock::new(std::path::PathBuf::from(project_root));
        let (base, token, server) = spawn_test_server(shared).await;
        let client = reqwest::Client::new();

        // Backfill DB -> Markdown memory
        let bf = client
            .post(format!("{base}/api/memory/backfill"))
            .bearer_auth(&token)
            .header("origin", &base)
            .send()
            .await
            .unwrap();
        assert_eq!(bf.status(), StatusCode::OK);
        let bf_json: Value = bf.json().await.unwrap();
        assert_eq!(bf_json["projected_takes"], 1);

        // Status reflects indexed files
        let st = client
            .get(format!("{base}/api/memory/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(st.status(), StatusCode::OK);
        let st_json: Value = st.json().await.unwrap();
        assert!(st_json["indexed_files"].as_u64().unwrap() >= 2);

        // Regex search finds booth.rs hit with take_id + seq pointer
        let sr = client
            .post(format!("{base}/api/memory/search"))
            .bearer_auth(&token)
            .header("origin", &base)
            .json(&json!({ "query": "booth\\.rs", "regex": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(sr.status(), StatusCode::OK);
        let sr_json: Value = sr.json().await.unwrap();
        assert_eq!(sr_json["count"], 1);
        assert_eq!(sr_json["matches"][0]["take_id"], take.id.to_string());
        assert_eq!(sr_json["matches"][0]["seq"], 2);

        server.abort();
    }
}
