//! Capability-gated JSON-RPC dispatcher for sandboxed plugins (`POST /api/plugins/{id}/rpc`).

use super::{emit_plugin_event, open_registry};
use crate::{Shared, worktree_api};
use recode_press::plugin::PluginError;
use recode_press::plugin_store::PluginStore;
use recode_store::monitor_snapshot;
use serde_json::{Map, Value, json};
use std::sync::Arc;

pub(super) async fn dispatch_rpc(
    state: Arc<Shared>,
    plugin_id: String,
    method: String,
    params: Value,
) -> Result<Value, PluginError> {
    if method == "sessions.spawn" {
        let st_check = Arc::clone(&state);
        let pid_check = plugin_id.clone();
        tokio::task::spawn_blocking(move || {
            let reg = open_registry(&st_check)?;
            reg.require_capability(&pid_check, "sessions:spawn")?;
            Ok::<(), PluginError>(())
        })
        .await
        .map_err(|e| PluginError::Store(e.to_string()))??;

        let prompt = req_str(&params, "prompt")?.to_owned();
        if prompt.len() > 16 * 1024 {
            return Err(PluginError::Limit(
                "sessions.spawn prompt exceeds 16 KiB".to_owned(),
            ));
        }
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned);
        // Fail closed: plugins may only spawn isolated worktree threads and never supply
        // unsandboxed verify_command strings.
        let thread = worktree_api::spawn_plugin_thread(&state, prompt, title).await?;
        emit_plugin_event(&plugin_id, "session.spawned", json!({ "id": thread.id }));
        return Ok(json!({ "thread": thread }));
    }

    tokio::task::spawn_blocking(move || dispatch_sync_rpc(&state, &plugin_id, &method, &params))
        .await
        .map_err(|e| PluginError::Store(e.to_string()))?
}

fn dispatch_sync_rpc(
    state: &Shared,
    plugin_id: &str,
    method: &str,
    params: &Value,
) -> Result<Value, PluginError> {
    let reg = open_registry(state)?;
    match method {
        "storage.kv.get" => {
            reg.require_capability(plugin_id, "storage")?;
            let key = req_str(params, "key")?;
            let store = PluginStore::open(&reg, plugin_id)?;
            Ok(json!({ "key": key, "value": store.kv_get(key)? }))
        }
        "storage.kv.set" => {
            reg.require_capability(plugin_id, "storage")?;
            let key = req_str(params, "key")?;
            let val = params.get("value").cloned().unwrap_or(Value::Null);
            let store = PluginStore::open(&reg, plugin_id)?;
            store.kv_set(key, &val)?;
            emit_plugin_event(plugin_id, "kv.set", json!({ "key": key }));
            Ok(json!({ "key": key, "saved": true }))
        }
        "storage.kv.delete" => {
            reg.require_capability(plugin_id, "storage")?;
            let key = req_str(params, "key")?;
            let store = PluginStore::open(&reg, plugin_id)?;
            let deleted = store.kv_delete(key)?;
            if deleted {
                emit_plugin_event(plugin_id, "kv.delete", json!({ "key": key }));
            }
            Ok(json!({ "key": key, "deleted": deleted }))
        }
        "storage.kv.list" => {
            reg.require_capability(plugin_id, "storage")?;
            let store = PluginStore::open(&reg, plugin_id)?;
            let items: Vec<Value> = store
                .kv_list()?
                .into_iter()
                .map(|(k, v, updated_ms)| json!({ "key": k, "value": v, "updated_ms": updated_ms }))
                .collect();
            Ok(json!({ "items": items }))
        }
        "storage.doc.list" => {
            reg.require_capability(plugin_id, "storage")?;
            let collection = req_str(params, "collection")?;
            let limit = params
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(100);
            let store = PluginStore::open(&reg, plugin_id)?;
            Ok(json!({ "docs": store.doc_list(collection, limit)? }))
        }
        "storage.doc.get" => {
            reg.require_capability(plugin_id, "storage")?;
            let collection = req_str(params, "collection")?;
            let doc_id = req_str(params, "id")?;
            let store = PluginStore::open(&reg, plugin_id)?;
            Ok(json!({ "doc": store.doc_get(collection, doc_id)? }))
        }
        "storage.doc.upsert" => {
            reg.require_capability(plugin_id, "storage")?;
            let collection = req_str(params, "collection")?;
            let doc_id = params.get("id").and_then(Value::as_str);
            let data = params.get("data").cloned().unwrap_or_else(|| json!({}));
            let store = PluginStore::open(&reg, plugin_id)?;
            let doc = store.doc_upsert(collection, doc_id, &data)?;
            emit_plugin_event(
                plugin_id,
                "doc.upsert",
                json!({ "collection": collection, "id": doc.id }),
            );
            Ok(json!({ "doc": doc }))
        }
        "storage.doc.delete" => {
            reg.require_capability(plugin_id, "storage")?;
            let collection = req_str(params, "collection")?;
            let doc_id = req_str(params, "id")?;
            let store = PluginStore::open(&reg, plugin_id)?;
            let deleted = store.doc_delete(collection, doc_id)?;
            if deleted {
                emit_plugin_event(
                    plugin_id,
                    "doc.delete",
                    json!({ "collection": collection, "id": doc_id }),
                );
            }
            Ok(json!({ "collection": collection, "id": doc_id, "deleted": deleted }))
        }
        "reads.snapshot" => {
            let scope = req_str(params, "scope")?;
            let cap = format!("reads:{scope}");
            reg.require_capability(plugin_id, &cap)?;
            read_scoped_snapshot(state, scope)
        }
        "sessions.list" => {
            reg.require_capability(plugin_id, "sessions:read")?;
            let project = state.current_project();
            let threads = state.worktree_manager.snapshot();
            Ok(json!({
                "project": project.display().to_string(),
                "worktree_count": threads.len(),
                "worktrees": threads,
            }))
        }
        _ => Err(PluginError::InvalidManifest(format!(
            "unknown RPC method `{method}`"
        ))),
    }
}

fn read_scoped_snapshot(state: &Shared, scope: &str) -> Result<Value, PluginError> {
    match scope {
        "worktrees" => Ok(json!({
            "worktrees": state.worktree_manager.snapshot(),
        })),
        "agents" | "costs" | "tools" => {
            let dirs = state
                .resolve_dirs()
                .ok_or_else(|| PluginError::Store("data dir unavailable".to_owned()))?;
            let db = dirs.data.join("recode.db");
            let snap = monitor_snapshot(&db, 50).map_err(|e| PluginError::Store(e.to_string()))?;
            let mut out = Map::new();
            match (scope, snap) {
                ("agents", Some(s)) => {
                    out.insert("agents".to_owned(), serde_json::to_value(&s.agents)?);
                    out.insert("active_runs".to_owned(), json!(s.active_runs));
                }
                ("agents", None) => {
                    out.insert("agents".to_owned(), json!([]));
                    out.insert("active_runs".to_owned(), json!(0));
                }
                ("costs", Some(s)) => {
                    out.insert("cost".to_owned(), serde_json::to_value(&s.cost)?);
                }
                ("costs", None) => {
                    out.insert("cost".to_owned(), json!({}));
                }
                ("tools", Some(s)) => {
                    out.insert("recent".to_owned(), serde_json::to_value(&s.recent_tools)?);
                    out.insert(
                        "failing".to_owned(),
                        serde_json::to_value(&s.failure_hotspots)?,
                    );
                }
                ("tools", None) => {
                    out.insert("recent".to_owned(), json!([]));
                    out.insert("failing".to_owned(), json!([]));
                }
                _ => {}
            }
            Ok(Value::Object(out))
        }
        "inbox" => {
            let ready: Vec<_> = state
                .worktree_manager
                .snapshot()
                .into_iter()
                .filter(|t| matches!(t.status.as_str(), "verified_ready" | "needs_review"))
                .collect();
            Ok(json!({ "ready_worktrees": ready }))
        }
        "corrections" => {
            let dirs = state
                .resolve_dirs()
                .ok_or_else(|| PluginError::Store("data dir unavailable".to_owned()))?;
            let list = recode_ext::corrections::Corrections::of_project(
                &dirs.data,
                &state.current_project(),
            )
            .read()
            .unwrap_or_default();
            Ok(json!({ "corrections": list }))
        }
        _ => Err(PluginError::InvalidCapability(format!("reads:{scope}"))),
    }
}

fn req_str<'a>(params: &'a Value, field: &str) -> Result<&'a str, PluginError> {
    params
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PluginError::InvalidManifest(format!("missing string field `{field}`")))
}
