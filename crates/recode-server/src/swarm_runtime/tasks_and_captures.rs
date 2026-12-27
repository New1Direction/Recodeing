//! A swarm's task groups and its capture timeline.

use super::board::{bounded_str, random_hex};
use super::disk::save_swarm_to_disk;
use super::{MAX_CAPTURES, SwarmCapture, SwarmManager, SwarmRecord, TaskGroup, TaskItem, now_ms};
use crate::Shared;
use recode_tape::redact::redact_string;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl SwarmManager {
    pub(super) fn action_update_tasks(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let data_dir = state.resolve_dirs().map(|d| d.data);
        let (seq, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;

            change_tasks(rec, payload)?;

            rec.updated_at_ms = now_ms();
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (rec.next_seq, rec.clone())
        };

        self.emit(swarm_id, seq);
        Ok(json!({ "ok": true, "swarm": record_clone }))
    }

    pub(super) async fn action_add_capture(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let from_field = payload
            .get("from_field")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let caption = payload
            .get("caption")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(if from_field {
                "Field Browser visual capture"
            } else {
                "Captured visual verification frame"
            });
        let run_label = payload
            .get("run_label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Run");

        let project = state.current_project();
        let data_dir = state.resolve_dirs().map(|d| d.data);
        let cap_id = format!("cap-{}", random_hex(4));

        let canonical = if from_field {
            save_field_screenshot(state, data_dir.as_deref(), swarm_id, &cap_id).await?
        } else {
            project_picture(payload, &project, data_dir.as_deref())?
        };

        let (seq, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;
            let label = if run_label == "Run" {
                format!("Run {}", rec.captures.len() + 1)
            } else {
                bounded_str(&redact_string(run_label).0, 48)
            };
            rec.captures.push(SwarmCapture {
                id: cap_id,
                caption: bounded_str(&redact_string(caption).0, 180),
                run_label: label,
                path: canonical.display().to_string(),
                created_at_ms: now_ms(),
            });
            if rec.captures.len() > MAX_CAPTURES {
                let excess = rec.captures.len() - MAX_CAPTURES;
                rec.captures.drain(0..excess);
            }
            rec.updated_at_ms = now_ms();
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (rec.next_seq, rec.clone())
        };

        self.emit(swarm_id, seq);
        Ok(json!({ "ok": true, "swarm": record_clone }))
    }
}

/// Replaces the groups, adds or changes one task, or sets one task's status, by what `payload` names.
fn change_tasks(rec: &mut SwarmRecord, payload: &Value) -> Result<(), String> {
    if let Some(groups_val) = payload.get("groups") {
        let parsed: Vec<TaskGroup> = serde_json::from_value(groups_val.clone())
            .map_err(|e| format!("Invalid `groups`: {e}"))?;
        rec.groups = parsed
            .into_iter()
            .take(16)
            .map(|mut g| {
                g.title = bounded_str(&redact_string(&g.title).0, 120);
                g.items.truncate(48);
                for item in &mut g.items {
                    item.title = bounded_str(&redact_string(&item.title).0, 180);
                    item.status = match item.status.as_str() {
                        "done" | "in_progress" | "blocked" => item.status.clone(),
                        _ => "pending".to_string(),
                    };
                }
                g
            })
            .collect();
    } else if let Some(task_title) = payload
        .get("task_title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        put_task(rec, payload, task_title)?;
    } else if let Some(task_id) = payload
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let status = payload
            .get("status")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("done");
        let clean_status = match status {
            "done" | "in_progress" | "blocked" => status.to_string(),
            _ => "pending".to_string(),
        };
        for g in &mut rec.groups {
            if let Some(item) = g.items.iter_mut().find(|i| i.id == task_id) {
                item.status = clean_status.clone();
            }
        }
    } else {
        return Err("`groups`, `task_title`, or `task_id` is required.".to_string());
    }
    Ok(())
}

/// Changes the task with this title or the `task_id` of `payload`, or adds it.
fn put_task(rec: &mut SwarmRecord, payload: &Value, task_title: &str) -> Result<(), String> {
    let group_title = payload
        .get("group")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Tasks");
    let owner = payload
        .get("owner")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let status = payload
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("pending");
    let clean_status = match status {
        "done" | "in_progress" | "blocked" => status.to_string(),
        _ => "pending".to_string(),
    };
    let target_group = if let Some(g) = rec
        .groups
        .iter_mut()
        .find(|g| g.title.eq_ignore_ascii_case(group_title) || g.id == group_title)
    {
        g
    } else {
        rec.groups.push(TaskGroup {
            id: format!("grp-{}", rec.groups.len() + 1),
            title: bounded_str(&redact_string(group_title).0, 120),
            items: Vec::new(),
        });
        rec.groups
            .last_mut()
            .ok_or_else(|| "Unable to create task group.".to_string())?
    };
    let task_id = payload
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("t-{}", random_hex(3)));
    if let Some(existing) = target_group
        .items
        .iter_mut()
        .find(|i| i.id == task_id || i.title == task_title)
    {
        existing.title = bounded_str(&redact_string(task_title).0, 180);
        existing.status = clean_status;
        if owner.is_some() {
            existing.owner = owner;
        }
    } else {
        target_group.items.push(TaskItem {
            id: task_id,
            title: bounded_str(&redact_string(task_title).0, 180),
            status: clean_status,
            owner,
        });
    }
    Ok(())
}

async fn save_field_screenshot(
    state: &Shared,
    data_dir: Option<&Path>,
    swarm_id: &str,
    cap_id: &str,
) -> Result<PathBuf, String> {
    let Some(data_url) = state.field_manager.latest_screenshot_data_url().await else {
        return Err("Field Browser has no active screenshot yet. Open Browser first or provide an image path.".to_string());
    };
    let b64 = data_url
        .strip_prefix("data:image/jpeg;base64,")
        .or_else(|| data_url.strip_prefix("data:image/png;base64,"))
        .ok_or_else(|| "Unsupported screenshot format from Field Browser.".to_string())?;
    let ext = if data_url.starts_with("data:image/png") {
        "png"
    } else {
        "jpg"
    };
    let bytes = decode_base64_standard(b64)?;
    let dir = data_dir
        .ok_or_else(|| "Recodeing data directory unavailable for Field capture.".to_string())?
        .join("swarms")
        .join(swarm_id);
    fs::create_dir_all(&dir).map_err(|e| format!("Create capture directory: {e}"))?;
    let out_path = dir.join(format!("{cap_id}.{ext}"));
    crate::atomic_file::create(&out_path, &bytes)
        .map_err(|e| format!("Save Field capture: {e}"))?;
    Ok(fs::canonicalize(&out_path).unwrap_or(out_path))
}

/// The picture `payload` names, which has to be inside the project or the data folder.
fn project_picture(
    payload: &Value,
    project: &Path,
    data_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    let raw_path = payload
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "`path` (or `from_field: true`) is required for `capture`.".to_string())?;
    let candidate = Path::new(raw_path);
    let resolved = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        project.join(candidate)
    };
    let canonical = fs::canonicalize(&resolved)
        .map_err(|e| format!("Capture path not found ({}): {e}", resolved.display()))?;
    let canonical_proj = fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let allowed_in_proj = canonical.starts_with(&canonical_proj);
    let allowed_in_data = data_dir
        .and_then(|d| fs::canonicalize(d).ok())
        .is_some_and(|d| canonical.starts_with(d));
    if !allowed_in_proj && !allowed_in_data {
        return Err("Capture path must stay inside project or Recodeing data folder.".to_string());
    }
    let ext = canonical
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
        return Err("Capture file must be png, jpg, jpeg, webp, or gif.".to_string());
    }
    Ok(canonical)
}

pub(super) fn decode_base64_standard(input: &str) -> Result<Vec<u8>, String> {
    match crate::base64_text::decode(input) {
        Ok(bytes) if bytes.is_empty() => Err("the screenshot is empty".to_owned()),
        Ok(bytes) => Ok(bytes),
        Err(why) => Err(format!("invalid base64 screenshot: {why}")),
    }
}
