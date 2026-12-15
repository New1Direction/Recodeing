//! Rebot Home ("What Needs Me?") unified aggregator, auto-bot provisioning, and voice/quick-command endpoints.

use crate::bots_api::{blocking, guard, parse, read_allowed};
use crate::bots_cloud_api::{detect_orbd_home, satellites_api};
use crate::{Shared, json_response};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_bots::commands;
use recode_bots::model::{Bot, NewBot};
use recode_bots::store::{bots, boxes, inbox, portals, releases, tasks};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// Return the first configured Bot or silently provision a default project Rebot so Portals,
/// Boxes, and Rebot quick-commands work in 1 tap with zero manual bot setup.
pub(crate) fn ensure_default_bot_sync(
    conn: &mut Connection,
    project_path: &str,
    default_provider: Option<String>,
    default_model: Option<String>,
) -> recode_bots::Result<Bot> {
    if let Some(existing) = bots::list(conn)?.into_iter().next() {
        return Ok(existing);
    }
    let name = std::path::Path::new(project_path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Rebot")
        .to_owned();
    let mut new = NewBot {
        name,
        responsibility: "Project Rebot: coordinate tasks, live portals, and always-on boxes."
            .into(),
        project_path: project_path.to_owned(),
        ..NewBot::default()
    };
    new.model.provider = default_provider;
    new.model.model = default_model;
    commands::create_bot(conn, &new)
}

pub(crate) fn active_routing_for(state: &Shared) -> (String, Option<String>, Option<String>) {
    active_routing(state)
}

fn active_routing(state: &Shared) -> (String, Option<String>, Option<String>) {
    let project_path = state.current_project().display().to_string();
    let (provider, model) = state
        .routing_state
        .lock()
        .map(|r| (r.provider.clone(), r.model.clone()))
        .unwrap_or((None, None));
    (project_path, provider, model)
}

/// `POST /api/bots/cloud/ensure-bot` — returns an existing Bot or creates the default project Rebot.
pub(crate) async fn ensure_default_bot(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let _: Value = guard!(parse(&state, &headers, &body));
    let (project_path, provider, model) = active_routing(&state);
    blocking(&state, move |conn| {
        let bot = ensure_default_bot_sync(conn, &project_path, provider, model)?;
        Ok(json!({ "bot": bot }))
    })
    .await
}

fn build_briefing(
    needs_count: usize,
    staged_count: usize,
    working_count: usize,
    portals_count: usize,
    boxes_running: usize,
    satellites_online: usize,
) -> String {
    let mut parts = Vec::new();
    if needs_count > 0 {
        parts.push(format!(
            "{needs_count} {} waiting on your answer",
            if needs_count == 1 {
                "item is"
            } else {
                "items are"
            }
        ));
    }
    if staged_count > 0 {
        parts.push(format!(
            "{staged_count} staged {} ready to promote",
            if staged_count == 1 {
                "preview is"
            } else {
                "previews are"
            }
        ));
    }
    if working_count > 0 {
        parts.push(format!(
            "{working_count} {} actively working",
            if working_count == 1 {
                "task is"
            } else {
                "tasks are"
            }
        ));
    }
    if portals_count > 0 {
        parts.push(format!(
            "{portals_count} live {}",
            if portals_count == 1 {
                "portal"
            } else {
                "portals"
            }
        ));
    }
    if boxes_running > 0 {
        parts.push(format!(
            "{boxes_running} always-on {} live",
            if boxes_running == 1 { "Box" } else { "Boxes" }
        ));
    }
    if satellites_online > 0 {
        parts.push(format!(
            "{satellites_online} {} online",
            if satellites_online == 1 {
                "satellite"
            } else {
                "satellites"
            }
        ));
    }
    if parts.is_empty() {
        "All quiet — nothing is waiting on you right now.".into()
    } else {
        format!("{}.", parts.join(", "))
    }
}

pub(crate) async fn cloud_home(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    guard!(read_allowed(&state, &headers));
    let orbd_home = detect_orbd_home();
    let project_path = state.current_project().display().to_string();
    blocking(&state, move |conn| {
        let all_bots = bots::list(conn)?;
        let names: HashMap<String, String> = all_bots
            .iter()
            .map(|b| (b.id.clone(), b.name.clone()))
            .collect();
        let open_inbox = inbox::list(conn, None, true)?;
        let needs_you: Vec<Value> = open_inbox
            .iter()
            .map(|item| {
                json!({
                    "id": item.id,
                    "bot_id": item.bot_id,
                    "bot_name": names.get(&item.bot_id).cloned().unwrap_or_else(|| item.bot_id.clone()),
                    "task_id": item.task_id,
                    "kind": item.kind,
                    "title": item.title,
                    "body": item.why,
                    "recommendation": item.recommendation,
                    "created_at_ms": item.created_at_ms,
                })
            })
            .collect();

        let mut working = Vec::new();
        let mut staged_releases = Vec::new();
        for bot in &all_bots {
            if let Ok(bot_tasks) = tasks::list(conn, &bot.id) {
                for task in bot_tasks {
                    let s = task.state.as_str();
                    if matches!(
                        s,
                        "queued" | "provisioning" | "running" | "verifying" | "reviewing" | "publishing"
                    ) {
                        working.push(json!({
                            "id": task.id,
                            "bot_id": bot.id,
                            "bot_name": bot.name,
                            "title": task.title,
                            "state": s,
                            "updated_at_ms": task.updated_at_ms,
                        }));
                    }
                }
            }
            if let Ok(bot_rels) = releases::list(conn, &bot.id) {
                for rel in bot_rels.into_iter().take(5) {
                    if matches!(
                        rel.state.as_str(),
                        "awaiting_promote" | "staging" | "promoting" | "checking_health" | "live" | "failed"
                    ) {
                        staged_releases.push(json!({
                            "id": rel.id,
                            "bot_id": bot.id,
                            "bot_name": bot.name,
                            "task_id": rel.task_id,
                            "state": rel.state.as_str(),
                            "delivery_mode": rel.delivery_mode.as_str(),
                            "staged_url": rel.staged_url,
                            "production_url": rel.production_url,
                            "failure": rel.failure,
                            "updated_at_ms": rel.updated_at_ms,
                        }));
                    }
                }
            }
        }

        let active_portals: Vec<Value> = portals::list_active(conn)?
            .into_iter()
            .map(|p| {
                let url = format!("/portal/{}/", p.id);
                json!({
                    "id": p.id,
                    "bot_id": p.bot_id,
                    "bot_name": names.get(&p.bot_id).cloned().unwrap_or_else(|| p.bot_id.clone()),
                    "name": p.name,
                    "target_host": p.target_host,
                    "target_port": p.target_port,
                    "state": p.state,
                    "url": url,
                })
            })
            .collect();

        let all_boxes: Vec<Value> = boxes::list_all(conn)?
            .into_iter()
            .map(|b| {
                let url = format!("/box/{}/", b.slug);
                json!({
                    "id": b.id,
                    "slug": b.slug,
                    "bot_id": b.bot_id,
                    "bot_name": names.get(&b.bot_id).cloned().unwrap_or_else(|| b.bot_id.clone()),
                    "name": b.name,
                    "runtime": b.runtime,
                    "workdir": b.workdir,
                    "command": b.command,
                    "port": b.port,
                    "health_path": b.health_path,
                    "state": b.state,
                    "last_health_ok": b.last_health_ok,
                    "last_error": b.last_error,
                    "url": url,
                })
            })
            .collect();

        let satellites = satellites_api::list_satellites_sync(orbd_home.as_deref());
        let staged_count = staged_releases
            .iter()
            .filter(|r| r["state"] == "awaiting_promote")
            .count();
        let boxes_running = all_boxes.iter().filter(|b| b["state"] == "running").count();
        let satellites_online = satellites
            .iter()
            .filter(|s| s["online"].as_bool() == Some(true))
            .count();
        let summary = build_briefing(
            needs_you.len(),
            staged_count,
            working.len(),
            active_portals.len(),
            boxes_running,
            satellites_online,
        );

        let default_bot_id = all_bots.first().map(|b| b.id.clone());
        let project_name = std::path::Path::new(&project_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Workspace")
            .to_owned();

        Ok(json!({
            "summary": summary,
            "project_name": project_name,
            "default_bot_id": default_bot_id,
            "counts": {
                "bots": all_bots.len(),
                "needs_you": needs_you.len(),
                "staged_promote": staged_count,
                "working": working.len(),
                "portals": active_portals.len(),
                "boxes_running": boxes_running,
                "satellites_online": satellites_online,
            },
            "needs_you": needs_you,
            "working": working,
            "releases": staged_releases,
            "portals": active_portals,
            "boxes": all_boxes,
            "satellites": satellites,
        }))
    })
    .await
}

#[derive(Deserialize)]
struct PuckCommandBody {
    text: String,
    #[serde(default)]
    bot_id: Option<String>,
}

/// Instant Rebot quick-command router: answers "what needs me?" / status locally from SQLite in
/// <5ms, or routes actionable voice/text instructions directly to the target Bot (auto-creating
/// a default project Rebot transparently when none exists yet).
pub(crate) async fn puck_command(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let req: PuckCommandBody = guard!(parse(&state, &headers, &body));
    let trimmed = req.text.trim().to_owned();
    if trimmed.is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "text cannot be empty" }),
        );
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_status_query = lower.contains("what needs me")
        || lower.contains("what's running")
        || lower.contains("whats running")
        || lower == "status"
        || lower == "briefing";
    let orbd_home = detect_orbd_home();
    if is_status_query {
        return blocking(&state, move |conn| {
            let all_bots = bots::list(conn)?;
            let needs = inbox::list(conn, None, true)?.len();
            let mut working = 0usize;
            let mut staged = 0usize;
            for b in &all_bots {
                if let Ok(ts) = tasks::list(conn, &b.id) {
                    working += ts
                        .iter()
                        .filter(|t| {
                            matches!(
                                t.state.as_str(),
                                "queued" | "provisioning" | "running" | "verifying" | "reviewing"
                            )
                        })
                        .count();
                }
                if let Ok(rs) = releases::list(conn, &b.id) {
                    staged += rs
                        .iter()
                        .filter(|r| r.state.as_str() == "awaiting_promote")
                        .count();
                }
            }
            let active_portals = usize::try_from(portals::count_active(conn)?).unwrap_or(0);
            let boxes_running = usize::try_from(boxes::count_running(conn)?).unwrap_or(0);
            let sats = satellites_api::list_satellites_sync(orbd_home.as_deref())
                .iter()
                .filter(|s| s["online"].as_bool() == Some(true))
                .count();
            let reply = build_briefing(needs, staged, working, active_portals, boxes_running, sats);
            Ok(json!({ "handled_locally": true, "reply": reply }))
        })
        .await;
    }

    let (project_path, provider, model) = active_routing(&state);
    blocking(&state, move |conn| {
        let target_bot = if let Some(id) = req.bot_id.as_deref().filter(|s| !s.is_empty()) {
            bots::get(conn, id)?
        } else {
            ensure_default_bot_sync(conn, &project_path, provider, model)?
        };
        let seq = commands::send_message(conn, &target_bot.id, &trimmed)?;
        Ok(json!({
            "handled_locally": false,
            "bot_id": target_bot.id,
            "bot_name": target_bot.name,
            "seq": seq,
            "reply": format!("Rebot ({}) is on it: {}", target_bot.name, trimmed),
        }))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::build_briefing;

    #[test]
    fn builds_concise_spoken_briefings() {
        assert!(build_briefing(0, 0, 0, 0, 0, 0).contains("All quiet"));
        let msg = build_briefing(2, 1, 3, 1, 2, 1);
        assert!(msg.contains("2 items are waiting"));
        assert!(msg.contains("1 staged preview is ready to promote"));
        assert!(msg.contains("3 tasks are actively working"));
        assert!(msg.contains("1 live portal"));
        assert!(msg.contains("2 always-on Boxes live"));
        assert!(msg.contains("1 satellite online"));
    }
}
