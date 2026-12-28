//! What the `swarm` tool and the page ask of a swarm: posting, switching a model, stopping and waiting.

use super::board::{
    append_board_post, bounded_str, has_done_marker, recompute_swarm_status, summarize_text,
    validate_member_name,
};
use super::disk::save_swarm_to_disk;
use super::model_choice::{current_routing_model, resolve_model_provider};
use super::worktrees::{refuse_to_lose, remove_worker_worktree};
use super::{MAX_AUTO_WAKE_HOPS, MemberState, PostKind, SwarmManager, SwarmStatus, now_ms};
use crate::Shared;
use crate::worktree_commit::Refused;
use recode_tape::redact::redact_string;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

impl SwarmManager {
    pub(crate) async fn handle_action(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, Refused> {
        let resolved_id = self
            .resolve_swarm_id(state, swarm_id)
            .ok_or_else(|| "Swarm not found.".to_string())?;
        let action = payload
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| "`action` is required.".to_string())?;

        let done = match action {
            "status" => {
                let record = self
                    .get_swarm(state, &resolved_id)
                    .ok_or_else(|| "Swarm not found.".to_string())?;
                Ok(json!({ "ok": true, "swarm": record }))
            }
            "models" => {
                let mut models: Vec<Value> = crate::providers_api::live_available_models(state)
                    .iter()
                    .map(|m| json!({ "provider": m.provider, "model": m.model, "label": m.label }))
                    .collect();
                if models.is_empty() {
                    let (p, m) = current_routing_model(state);
                    models.push(json!({ "provider": p, "model": m, "label": m }));
                }
                Ok(json!({ "ok": true, "models": models }))
            }
            "title" => {
                let title = payload
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "`title` cannot be empty.".to_string())?;
                let clean = bounded_str(&redact_string(title).0, 140);
                let data_dir = state.resolve_dirs().map(|d| d.data);
                let mut out_record = None;
                if let Ok(mut guard) = self.swarms.lock()
                    && let Some(rec) = guard.get_mut(&resolved_id)
                {
                    rec.title = clean.clone();
                    rec.updated_at_ms = now_ms();
                    if let Some(dir) = data_dir.as_deref() {
                        save_swarm_to_disk(dir, rec);
                    }
                    out_record = Some(rec.clone());
                }
                let rec = out_record.ok_or_else(|| "Swarm not found.".to_string())?;
                self.emit(&resolved_id, rec.next_seq);
                Ok(json!({ "ok": true, "title": clean, "swarm": rec }))
            }
            "add" => self.action_add(state, &resolved_id, payload).await,
            "post" => self.action_post(state, &resolved_id, payload).await,
            "model" => self.action_switch_model(state, &resolved_id, payload),
            "kill" => return self.action_kill_member(state, &resolved_id, payload).await,
            "tasks" => self.action_update_tasks(state, &resolved_id, payload),
            "capture" => self.action_add_capture(state, &resolved_id, payload).await,
            "stop" => self.action_stop_swarm(state, &resolved_id),
            "wait" => self.action_wait(state, &resolved_id, payload).await,
            _ => Err(format!("Unsupported swarm action `{action}`.")),
        };
        done.map_err(Refused::from)
    }

    async fn action_post(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let body = payload
            .get("body")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "`body` is required for `post`.".to_string())?;
        let author = payload
            .get("author")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| validate_member_name(s) || *s == "user")
            .unwrap_or("user");
        let requested_kind = payload.get("kind").and_then(Value::as_str);
        let kind = match requested_kind {
            Some("done") => PostKind::Done,
            Some("status") => PostKind::Status,
            Some("system") => PostKind::System,
            Some("brief") => PostKind::Brief,
            _ if has_done_marker(body) => PostKind::Done,
            _ => PostKind::Post,
        };

        let data_dir = state.resolve_dirs().map(|d| d.data);
        let (post, wake_targets, seq, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;

            if author == "user" || author == "coordinator" {
                rec.auto_wake_hops = 0;
            }
            let effective_author = Some(author)
                .filter(|a| *a != "user")
                .unwrap_or("coordinator");
            let post = append_board_post(rec, effective_author, body.to_string(), kind, None);

            if kind == PostKind::Done
                && let Some(member) = rec.members.iter_mut().find(|m| m.name == effective_author)
                && effective_author != "coordinator"
            {
                member.state = MemberState::Done;
                member.current_activity.clear();
                member.last_summary = summarize_text(&post.body);
            }

            let mut targets = Vec::new();
            let mentions_all = post.mentions.iter().any(|m| m == "all");
            for member in &mut rec.members {
                if member.name == effective_author || member.name == "coordinator" {
                    continue;
                }
                // A person who names a finished member wants more from it.
                let recalled = author == "user" && member.state == MemberState::Done;
                if (recalled || matches!(member.state, MemberState::Waiting | MemberState::Stopped))
                    && ((mentions_all && !recalled)
                        || post.mentions.iter().any(|m| m == &member.name))
                    && rec.auto_wake_hops < MAX_AUTO_WAKE_HOPS
                {
                    member.state = MemberState::Working;
                    member.current_activity = "Waking on @mention…".to_string();
                    targets.push(member.name.clone());
                }
            }
            if !targets.is_empty() {
                rec.auto_wake_hops = rec.auto_wake_hops.saturating_add(1);
            }
            recompute_swarm_status(rec);
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (post, targets, rec.next_seq, rec.clone())
        };

        self.emit(swarm_id, seq);
        for target in wake_targets {
            self.spawn_worker_turn(state, swarm_id, &target);
        }

        Ok(json!({ "ok": true, "post": post, "swarm": record_clone }))
    }

    fn action_switch_model(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let model = payload
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "`model` is required.".to_string())?;
        let target_name = payload
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("coordinator");
        let explicit_provider = resolve_model_provider(
            state,
            payload.get("provider").and_then(Value::as_str),
            model,
            None,
        );
        let resume = payload
            .get("resume")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let reason = payload
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");

        let data_dir = state.resolve_dirs().map(|d| d.data);
        let (seq, should_wake, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;
            let member = rec
                .members
                .iter_mut()
                .find(|m| m.name == target_name)
                .ok_or_else(|| format!("Member `@{target_name}` not found."))?;
            if member.state == MemberState::Working && target_name != "coordinator" {
                return Err(format!(
                    "Cannot switch model while `@{target_name}` is actively working."
                ));
            }
            if member.state == MemberState::Killed {
                return Err(format!("Member `@{target_name}` has been killed."));
            }
            member.model = bounded_str(&redact_string(model).0, 120);
            if let Some(p) = explicit_provider {
                member.provider = Some(p);
            }
            member.updated_at_ms = now_ms();
            let wake = resume && target_name != "coordinator";
            if wake {
                member.state = MemberState::Working;
                member.current_activity = format!("Resuming on {}…", member.model);
            }

            let note = if reason.is_empty() {
                format!("Switched @{target_name} model to `{model}`.")
            } else {
                format!("Switched @{target_name} model to `{model}` ({reason}).")
            };
            append_board_post(
                rec,
                "coordinator",
                note,
                PostKind::System,
                Some(vec![target_name.to_string()]),
            );
            recompute_swarm_status(rec);
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (rec.next_seq, wake, rec.clone())
        };

        self.emit(swarm_id, seq);
        if should_wake {
            self.spawn_worker_turn(state, swarm_id, target_name);
        }
        Ok(json!({ "ok": true, "swarm": record_clone }))
    }

    async fn action_kill_member(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, Refused> {
        let name = payload
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "`name` is required for `kill`.".to_string())?;
        if name == "coordinator" {
            return Err("Cannot kill coordinator; stop the swarm instead."
                .to_string()
                .into());
        }
        let project = state.current_project();
        let may_lose = payload.get("discard_work").and_then(Value::as_bool);
        if may_lose != Some(true)
            && let Some(record) = self.get_swarm(state, swarm_id)
        {
            let member = record.members.iter().find(|member| member.name == name);
            refuse_to_lose(&project, member.map_or(&[], std::slice::from_ref)).await?;
        }

        if let Ok(mut ctrls) = self.controls.lock()
            && let Some(ctrl) = ctrls.remove(&(swarm_id.to_string(), name.to_string()))
        {
            ctrl.stop();
        }

        let data_dir = state.resolve_dirs().map(|d| d.data);
        let (wt_to_remove, seq, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;
            let member = rec
                .members
                .iter_mut()
                .find(|m| m.name == name)
                .ok_or_else(|| format!("Member `@{name}` not found."))?;
            let wt = member.worktree_path.take().map(PathBuf::from);
            member.state = MemberState::Killed;
            member.current_activity.clear();
            member.updated_at_ms = now_ms();
            append_board_post(
                rec,
                "coordinator",
                format!("Ended @{name} and cleaned up its workspace."),
                PostKind::System,
                Some(vec![name.to_string()]),
            );
            recompute_swarm_status(rec);
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (wt, rec.next_seq, rec.clone())
        };

        if let Some(wt_path) = wt_to_remove {
            remove_worker_worktree(&project, &wt_path).await;
        }
        self.emit(swarm_id, seq);
        Ok(json!({ "ok": true, "swarm": record_clone }))
    }

    pub(super) fn action_stop_swarm(
        &self,
        state: &Shared,
        swarm_id: &str,
    ) -> Result<Value, String> {
        if let Ok(mut ctrls) = self.controls.lock() {
            let keys: Vec<(String, String)> = ctrls
                .keys()
                .filter(|(sid, _)| sid == swarm_id)
                .cloned()
                .collect();
            for key in keys {
                if let Some(ctrl) = ctrls.remove(&key) {
                    ctrl.stop();
                }
            }
        }
        let data_dir = state.resolve_dirs().map(|d| d.data);
        let (seq, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;
            for member in &mut rec.members {
                if member.state == MemberState::Working {
                    member.state = MemberState::Stopped;
                    member.current_activity.clear();
                }
            }
            rec.status = SwarmStatus::Stopped;
            rec.updated_at_ms = now_ms();
            append_board_post(
                rec,
                "coordinator",
                "Swarm paused by operator.".to_string(),
                PostKind::System,
                Some(vec![]),
            );
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (rec.next_seq, rec.clone())
        };
        self.emit(swarm_id, seq);
        Ok(json!({ "ok": true, "swarm": record_clone }))
    }

    async fn action_wait(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let timeout_secs = payload
            .get("timeout_secs")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 180);
        let after_seq = payload.get("after_seq").and_then(Value::as_u64);
        let mut rx = self.subscribe();

        let initial = self
            .get_swarm(state, swarm_id)
            .ok_or_else(|| "Swarm not found.".to_string())?;
        if let Some(since) = after_seq
            && initial.next_seq > since + 1
        {
            return Ok(json!({ "ok": true, "swarm": initial, "timed_out": false }));
        }
        if initial
            .members
            .iter()
            .filter(|m| m.name != "coordinator")
            .all(|m| m.state != MemberState::Working)
        {
            return Ok(json!({ "ok": true, "swarm": initial, "timed_out": false }));
        }

        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                let latest = self
                    .get_swarm(state, swarm_id)
                    .ok_or_else(|| "Swarm not found.".to_string())?;
                return Ok(json!({ "ok": true, "swarm": latest, "timed_out": true }));
            }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(notice)) if notice.swarm_id == swarm_id => {
                    let latest = self
                        .get_swarm(state, swarm_id)
                        .ok_or_else(|| "Swarm not found.".to_string())?;
                    let workers_settled = latest
                        .members
                        .iter()
                        .filter(|m| m.name != "coordinator")
                        .all(|m| m.state != MemberState::Working);
                    if workers_settled
                        || after_seq.is_some_and(|s| notice.seq > s + 1 || latest.next_seq > s + 1)
                    {
                        return Ok(json!({ "ok": true, "swarm": latest, "timed_out": false }));
                    }
                }
                Ok(Ok(_)) => continue,
                Ok(Err(_)) | Err(_) => {
                    let latest = self
                        .get_swarm(state, swarm_id)
                        .ok_or_else(|| "Swarm not found.".to_string())?;
                    return Ok(json!({ "ok": true, "swarm": latest, "timed_out": true }));
                }
            }
        }
    }
}
