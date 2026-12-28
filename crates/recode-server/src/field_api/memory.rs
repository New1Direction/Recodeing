//! What Field remembers of a project, in `.recode/field/memory.md`.

use super::{field_dir, folder_error};
use crate::{Shared, api_authenticated, project_fs, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_MEMORY_BYTES: usize = 64 * 1024;
const MEMORY: &str = ".recode/field/memory.md";

fn memory_path(state: &Shared) -> Result<PathBuf, String> {
    field_dir(state).map(|dir| dir.join("memory.md"))
}

/// The memory, which is empty when there is no such file. No link is followed.
fn read_memory(project: &Path, path: &Path) -> Result<String, String> {
    if path
        .symlink_metadata()
        .is_err_and(|why| why.kind() == ErrorKind::NotFound)
    {
        return Ok(String::new());
    }
    let bytes = recode_tools::read_bytes(project, path, usize::MAX);
    let text = bytes.and_then(|bytes| String::from_utf8(bytes).map_err(|why| why.to_string()));
    text.map_err(|why| format!("{MEMORY} cannot be read: {why}"))
}

pub(crate) async fn get_memory(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = match memory_path(&state) {
        Ok(path) => path,
        Err(err) => return folder_error(err),
    };
    let content = match read_memory(&state.current_project(), &path) {
        Ok(content) => content,
        Err(err) => return folder_error(err),
    };
    Json(json!({
        "path": path.display().to_string(),
        "content": content
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct SaveMemoryRequest {
    content: String,
    #[serde(default)]
    append: bool,
}

pub(crate) async fn save_memory(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<SaveMemoryRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = match memory_path(&state) {
        Ok(path) => path,
        Err(err) => return folder_error(err),
    };
    let project = state.current_project();
    let next_content = if body.append {
        let existing = match read_memory(&project, &path) {
            Ok(existing) => existing,
            Err(err) => return folder_error(err),
        };
        if existing.trim().is_empty() {
            body.content
        } else {
            format!("{}\n{}", existing.trim_end(), body.content)
        }
    } else {
        body.content
    };
    if next_content.len() > MAX_MEMORY_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Memory file exceeds 64 KiB limit." })),
        )
            .into_response();
    }
    let bytes = next_content.as_bytes();
    if let Err(err) = project_fs::write_project_file(&project, Path::new(MEMORY), bytes) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed writing memory.md: {err}") })),
        )
            .into_response();
    }
    Json(json!({
        "path": path.display().to_string(),
        "content": next_content
    }))
    .into_response()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    /// What the server answers when the page saves this, or asks for the memory without it.
    async fn memory(
        base: &str,
        token: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, String) {
        let place = format!("{base}/api/field/memory");
        let client = reqwest::Client::new();
        let request = match body {
            Some(body) => client.post(place).json(&body),
            None => client.get(place),
        };
        let request = request.header("Origin", base).bearer_auth(token);
        let answer = request.send().await.unwrap();
        (answer.status(), answer.text().await.unwrap())
    }

    #[tokio::test]
    async fn a_memory_longer_than_what_can_be_saved_is_shown_and_kept() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap();
        fs::create_dir_all(project.join(".recode/field")).unwrap();
        let long = "a".repeat(MAX_MEMORY_BYTES + 1);
        fs::write(project.join(MEMORY), &long).unwrap();
        let state = crate::tests::automation_state(&project, &project);
        let (base, token, _server) = crate::tests::spawn_test_server(state).await;

        let (_, shown) = memory(&base, &token, None).await;
        let more = json!({"content": "more", "append": true});
        let (added, _) = memory(&base, &token, Some(more)).await;

        assert!(shown.contains(&long), "{}", &shown[..shown.len().min(300)]);
        assert_eq!(added, StatusCode::BAD_REQUEST);
        assert_eq!(fs::read_to_string(project.join(MEMORY)).unwrap(), long);
    }

    /// A command of an agent can put a link there, and the person opens and saves the memory without looking.
    #[tokio::test]
    async fn the_memory_is_not_read_or_written_where_a_link_leads() {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        let (project, outside) = (top.join("project"), top.join("outside"));
        for folder in [&project, &outside] {
            fs::create_dir(folder).unwrap();
        }
        let theirs = outside.join("memory.md");
        fs::write(&theirs, "theirs").unwrap();
        let state = crate::tests::automation_state(&project, &top);
        let (base, token, _server) = crate::tests::spawn_test_server(state).await;
        let mine = |append: bool| Some(json!({"content": "mine", "append": append}));
        let (saved, _) = memory(&base, &token, mine(false)).await;
        assert_eq!(saved, StatusCode::OK);
        assert_eq!(fs::read_to_string(project.join(MEMORY)).unwrap(), "mine");
        let (_, shown) = memory(&base, &token, None).await;
        assert!(shown.contains(r#""content":"mine""#), "{shown}");

        for (place, target) in [
            (MEMORY, theirs.clone()),
            (MEMORY, outside.join("none")),
            (".recode/field", outside.clone()),
            (".recode", outside.clone()),
        ] {
            let place = project.join(place);
            fs::rename(&place, top.join("moved")).unwrap();
            symlink(&target, &place).unwrap();
            let (_, shown) = memory(&base, &token, None).await;
            assert!(
                !shown.contains("theirs"),
                "{place:?} to {target:?}: {shown}"
            );
            for append in [false, true] {
                let (status, _) = memory(&base, &token, mine(append)).await;
                assert!(!status.is_success(), "{place:?} to {target:?}: {status}");
            }
            fs::remove_file(&place).unwrap();
            fs::rename(top.join("moved"), &place).unwrap();
        }

        assert_eq!(fs::read_to_string(&theirs).unwrap(), "theirs");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    }
}
