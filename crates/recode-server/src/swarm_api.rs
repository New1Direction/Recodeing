//! HTTP endpoints for multi-agent Swarms (`/api/swarms`).

#[path = "jam/mod.rs"]
pub(crate) mod jam;

use crate::swarm_runtime::{SwarmRecord, compute_task_counts, now_ms};
use crate::{Shared, api_authenticated, apply_security_headers, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_CAPTURE_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Default, Deserialize)]
struct CreateSwarmRequest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    goal: Option<String>,
    #[serde(default)]
    demo: Option<bool>,
    #[serde(default)]
    coordinator_provider: Option<String>,
    #[serde(default)]
    coordinator_model: Option<String>,
}

fn swarm_with_metrics(state: &Shared, record: &SwarmRecord) -> Value {
    let (tasks_done, tasks_total) = compute_task_counts(&record.groups);
    let working_count = record
        .members
        .iter()
        .filter(|m| matches!(m.state, crate::swarm_runtime::MemberState::Working))
        .count();
    let duration_ms = now_ms().saturating_sub(record.created_at_ms);
    let live_models = crate::providers_api::live_available_models(state);
    let mut models: Vec<Value> = live_models
        .iter()
        .map(|m| json!({ "provider": m.provider, "model": m.model, "label": m.label }))
        .collect();
    if models.is_empty()
        && let Some(m) = record.members.first()
    {
        models.push(json!({
            "provider": m.provider,
            "model": m.model,
            "label": m.model,
        }));
    }
    json!({
        "swarm": record,
        "metrics": {
            "duration_ms": duration_ms,
            "tasks_done": tasks_done,
            "tasks_total": tasks_total,
            "working_count": working_count,
        },
        "available_models": models,
        "mode": state.config.intro.mode,
    })
}

pub(crate) async fn list_swarms(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    axum::extract::Query(filter): axum::extract::Query<crate::ProjectFilter>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let (active_id, swarms) = state
        .swarm_manager
        .list_summaries(&state, filter.current_project);
    let models: Vec<Value> = crate::providers_api::live_available_models(&state)
        .iter()
        .map(|m| json!({ "provider": m.provider, "model": m.model, "label": m.label }))
        .collect();
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "active_id": active_id,
            "swarms": swarms,
            "available_models": models,
            "mode": state.config.intro.mode,
            "project": state.current_project().display().to_string(),
        }),
    )
}

pub(crate) async fn create_swarm(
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
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "Request body too large." }),
        );
    }
    let req: CreateSwarmRequest = if body.is_empty() {
        CreateSwarmRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(err) => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": format!("Invalid JSON: {err}") }),
                );
            }
        }
    };
    let goal = req.goal.as_deref().unwrap_or("");
    let demo = req.demo.unwrap_or(false);
    match state.swarm_manager.create_swarm(
        &state,
        req.title.as_deref(),
        goal,
        demo,
        req.coordinator_provider.as_deref(),
        req.coordinator_model.as_deref(),
    ) {
        Ok(record) => json_response(&state, StatusCode::OK, swarm_with_metrics(&state, &record)),
        Err(err) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": err })),
    }
}

pub(crate) async fn get_swarm(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(resolved) = state.swarm_manager.resolve_swarm_id(&state, &id) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Swarm not found." }),
        );
    };
    let Some(record) = state.swarm_manager.get_swarm(&state, &resolved) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Swarm not found." }),
        );
    };
    json_response(&state, StatusCode::OK, swarm_with_metrics(&state, &record))
}

pub(crate) async fn swarm_action(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "Request body too large." }),
        );
    }
    let payload: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("Invalid JSON: {err}") }),
            );
        }
    };

    // If `id` is "active"/"current" and no swarm exists yet, auto-create on setup actions.
    let target_id = if let Some(found) = state.swarm_manager.resolve_swarm_id(&state, &id) {
        found
    } else if matches!(id.trim(), "active" | "current") {
        let init_title = payload.get("title").and_then(Value::as_str);
        let init_goal = payload
            .get("brief")
            .or_else(|| payload.get("goal"))
            .and_then(Value::as_str)
            .unwrap_or("Coordinator Swarm");
        match state
            .swarm_manager
            .create_swarm(&state, init_title, init_goal, false, None, None)
        {
            Ok(rec) => rec.id,
            Err(err) => {
                return json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": err }));
            }
        }
    } else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Swarm not found." }),
        );
    };

    if let Some(result) = jam::action(&state, &target_id, &payload).await {
        return match result {
            Ok(value) => json_response(&state, StatusCode::OK, value),
            Err(err) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": err })),
        };
    }

    match state
        .swarm_manager
        .handle_action(&state, &target_id, &payload)
        .await
    {
        Ok(mut val) => {
            if let Some(rec) = state.swarm_manager.get_swarm(&state, &target_id)
                && let Some(obj) = val.as_object_mut()
            {
                let metrics = swarm_with_metrics(&state, &rec);
                if let Some(m) = metrics.get("metrics") {
                    obj.insert("metrics".to_string(), m.clone());
                }
                if let Some(av) = metrics.get("available_models") {
                    obj.insert("available_models".to_string(), av.clone());
                }
            }
            json_response(&state, StatusCode::OK, val)
        }
        Err(refused) => json_response(&state, StatusCode::BAD_REQUEST, refused.view()),
    }
}

pub(crate) async fn get_member_diff(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, name)): AxumPath<(String, String)>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(resolved) = state.swarm_manager.resolve_swarm_id(&state, &id) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Swarm not found." }),
        );
    };
    match state
        .swarm_manager
        .member_diff(&state, &resolved, &name)
        .await
    {
        Ok(val) => json_response(&state, StatusCode::OK, val),
        Err(err) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": err })),
    }
}

#[derive(Debug, Default, Deserialize)]
struct MergeMemberRequest {
    #[serde(default)]
    check_cmd: Option<String>,
}

pub(crate) async fn merge_member(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, name)): AxumPath<(String, String)>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "Request body too large." }),
        );
    }
    let check_cmd = if body.is_empty() {
        None
    } else {
        match serde_json::from_slice::<MergeMemberRequest>(&body) {
            Ok(req) => req.check_cmd,
            Err(err) => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": format!("Invalid JSON body: {err}") }),
                );
            }
        }
    };
    let Some(resolved) = state.swarm_manager.resolve_swarm_id(&state, &id) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Swarm not found." }),
        );
    };
    match state
        .swarm_manager
        .merge_member(&state, &resolved, &name, check_cmd.as_deref())
        .await
    {
        Ok(val) => json_response(&state, StatusCode::OK, val),
        Err(refused) => json_response(&state, StatusCode::BAD_REQUEST, refused.view()),
    }
}

pub(crate) async fn get_capture(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, cap_id)): AxumPath<(String, String)>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(resolved) = state.swarm_manager.resolve_swarm_id(&state, &id) else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let Some(rec) = state.swarm_manager.get_swarm(&state, &resolved) else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let Some(cap) = rec.captures.iter().find(|c| c.id == cap_id) else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let path = Path::new(&cap.path);
    let Ok(meta) = fs::symlink_metadata(path) else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    if !meta.is_file() || meta.len() > MAX_CAPTURE_BYTES {
        return status_response(&state, StatusCode::BAD_REQUEST);
    }
    let Ok(bytes) = fs::read(path) else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let mime = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "application/octet-stream",
    };
    let mut response = (StatusCode::OK, [(header::CONTENT_TYPE, mime)], bytes).into_response();
    apply_security_headers(&mut response, &state);
    response
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct DeleteSwarmQuery {
    /// The person knows that uncommitted work of the members is lost.
    #[serde(default)]
    discard_work: bool,
}

pub(crate) async fn delete_swarm(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<DeleteSwarmQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let deleted = state
        .swarm_manager
        .delete_swarm(&state, &id, query.discard_work);
    match deleted.await {
        Ok(true) => json_response(&state, StatusCode::OK, json!({ "ok": true })),
        Ok(false) => json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Swarm not found." }),
        ),
        Err(refused) => json_response(&state, StatusCode::BAD_REQUEST, refused.view()),
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use reqwest::StatusCode;
    use serde_json::{Value, json};
    use std::sync::Arc;
    use tempfile::TempDir;

    async fn start_server() -> (String, String, TempDir, tokio::task::JoinHandle<()>) {
        let home = TempDir::new().unwrap();
        let mut state = Arc::try_unwrap(test_state("mock", None)).ok().unwrap();
        state.dirs_override = Some(temp_dirs(&home.path().join("recode-home")));
        let (base, token, handle) = spawn_test_server(state).await;
        (base, token, home, handle)
    }

    #[tokio::test]
    async fn swarm_routes_enforce_auth_and_support_full_lifecycle() {
        let (base, token, _home, handle) = start_server().await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        // Unauthenticated GET and POST are refused
        let unauth_get = client
            .get(format!("{base}/api/swarms"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_get.status(), StatusCode::FORBIDDEN);
        let unauth_post = client
            .post(format!("{base}/api/swarms"))
            .header("Origin", &base)
            .json(&json!({ "goal": "test" }))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_post.status(), StatusCode::FORBIDDEN);

        // Create demo swarm
        let created = client
            .post(format!("{base}/api/swarms"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "demo": true, "title": "Auth & Lifecycle Test" }))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::OK);
        let created_json: Value = created.json().await.unwrap();
        let swarm_id = created_json["swarm"]["id"].as_str().unwrap().to_string();
        assert_eq!(created_json["swarm"]["title"], "Auth & Lifecycle Test");
        assert_eq!(created_json["metrics"]["tasks_done"], 4);
        assert_eq!(created_json["metrics"]["tasks_total"], 6);

        // Add worker with fork from coordinator and wait for mock completion
        let added = client
            .post(format!("{base}/api/swarms/{swarm_id}/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({
                "action": "add",
                "name": "tester",
                "role": "Tester",
                "fork": "coordinator",
                "brief": "Verify endpoint tests cleanly."
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(added.status(), StatusCode::OK);

        let waited = client
            .post(format!("{base}/api/swarms/{swarm_id}/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "wait", "timeout_secs": 5 }))
            .send()
            .await
            .unwrap();
        assert_eq!(waited.status(), StatusCode::OK);
        let waited_json: Value = waited.json().await.unwrap();
        let tester = waited_json["swarm"]["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "tester")
            .unwrap();
        assert_eq!(tester["state"], "done");
        // 1 forked turn from coordinator + 1 completed worker turn
        assert!(tester["transcript"].as_array().unwrap().len() >= 2);

        // Post @mention & switch model & kill worker
        let model_sw = client
            .post(format!("{base}/api/swarms/{swarm_id}/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "model", "name": "tester", "model": "claude-sonnet-4-6" }))
            .send()
            .await
            .unwrap();
        assert_eq!(model_sw.status(), StatusCode::OK);

        let killed = client
            .post(format!("{base}/api/swarms/{swarm_id}/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "kill", "name": "tester" }))
            .send()
            .await
            .unwrap();
        assert_eq!(killed.status(), StatusCode::OK);

        // Delete swarm
        let deleted = client
            .delete(format!("{base}/api/swarms/{swarm_id}"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(deleted.status(), StatusCode::OK);

        handle.abort();
    }
}
