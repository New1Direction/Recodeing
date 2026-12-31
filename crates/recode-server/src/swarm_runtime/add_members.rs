//! Adding workers to a swarm.

use super::board::{
    append_board_post, avatar_seed_for, bounded_str, recompute_swarm_status, summarize_text,
    validate_member_name, validate_worker_name,
};
use super::disk::save_swarm_to_disk;
use super::model_choice::{current_routing_model, resolve_model_provider};
use super::worktrees::{create_worker_worktree, discard_worktree};
use super::{
    MAX_MEMBERS, MemberState, MemberTurn, PostKind, SwarmManager, SwarmMember, SwarmRecord,
    WorkspaceMode, now_ms,
};
use crate::Shared;
use crate::folder_copies;
use crate::worktree_commit::has_commit;
use recode_tape::redact::redact_string;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

impl SwarmManager {
    pub(super) async fn action_add(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let base_name = payload
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| "`name` is required for `add`.".to_string())?;
        let brief = payload
            .get("brief")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "`brief` is required for `add`.".to_string())?;
        let role = payload
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Worker");
        let caller = payload
            .get("author")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| validate_member_name(s))
            .unwrap_or("coordinator");
        let workspace =
            WorkspaceMode::from_str_opt(payload.get("workspace").and_then(Value::as_str));

        let specs = worker_specs(payload, base_name, brief)?;

        let (default_provider, default_model) = current_routing_model(state);
        let chosen_model = payload
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(default_model);
        let explicit_provider = payload.get("provider").and_then(Value::as_str);
        let chosen_provider =
            resolve_model_provider(state, explicit_provider, &chosen_model, default_provider);

        let data_dir = state.resolve_dirs().map(|d| d.data);
        let project = state.current_project();

        // Asked again below, when the worktrees are there: another `add` can have come first.
        if let Some(rec) = self.get_swarm(state, swarm_id) {
            refuse_full_or_taken(&rec, &specs)?;
        }
        let mut added_names = Vec::with_capacity(specs.len());
        let start = match workspace.is_isolated() {
            true => folder_copies::ready(state, &project).await,
            false => Ok(folder_copies::Start::default()),
        };
        let start = start.map_err(|why| {
            format!(
                "Nobody was added: {why}. One agent at a time should work in the project itself (the workspace `inherit`), because all of them change the same files there."
            )
        })?;
        let (prepared_worktrees, note) =
            prepare_worktrees(&project, data_dir.as_deref(), swarm_id, &specs, workspace).await?;
        let note = note.or(start.note);

        let last_seq = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;
            refuse_full_or_taken(rec, &specs)?;

            let fork_source = payload
                .get("fork")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let forked_transcript = forked_transcript(rec, fork_source.as_deref())?;
            let common = Enrollment {
                role,
                caller,
                provider: chosen_provider,
                model: chosen_model,
                fork_source,
                forked_transcript,
            };

            let now = now_ms();
            for ((worker_name, worker_brief), prepared) in specs.iter().zip(prepared_worktrees) {
                enroll(rec, &common, worker_name, worker_brief, prepared, now);
                added_names.push(worker_name.clone());
            }

            if let Some(note) = note {
                append_board_post(rec, "coordinator", note, PostKind::System, Some(vec![]));
            }
            rec.auto_wake_hops = 0;
            recompute_swarm_status(rec);
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            rec.next_seq
        };

        self.emit(swarm_id, last_seq);

        for name in &added_names {
            self.spawn_worker_turn(state, swarm_id, name);
        }

        let record = self.get_swarm(state, swarm_id);
        Ok(json!({
            "ok": true,
            "added": added_names,
            "swarm": record
        }))
    }
}

/// The name and the brief of each worker that one `add` asks for.
fn worker_specs(
    payload: &Value,
    base_name: &str,
    brief: &str,
) -> Result<Vec<(String, String)>, String> {
    let tasks_vec: Vec<String> = payload
        .get("tasks")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let n = payload
        .get("n")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .clamp(1, 8) as usize;

    let specs: Vec<(String, String)> = if !tasks_vec.is_empty() {
        if tasks_vec.len() > 8 {
            return Err("At most 8 sharded tasks can be added at once.".to_string());
        }
        tasks_vec
            .iter()
            .enumerate()
            .map(|(idx, slice)| {
                let worker_name = format!("{base_name}-{}", idx + 1);
                let full_brief = format!("{brief}\n\nYour assigned slice: {slice}");
                (worker_name, full_brief)
            })
            .collect()
    } else if n > 1 {
        (1..=n)
            .map(|idx| (format!("{base_name}-{idx}"), brief.to_string()))
            .collect()
    } else {
        vec![(base_name.to_string(), brief.to_string())]
    };

    for (worker_name, _) in &specs {
        validate_worker_name(worker_name).map_err(str::to_string)?;
    }
    Ok(specs)
}

/// A worker's name, the workspace it really got, and its worktree's path and branch.
type PreparedWorktree = (String, WorkspaceMode, Option<String>, Option<String>);

/// A worktree for each worker that is to have one. When one cannot get it, nobody is added: that worker would change the
/// person's own files. Only a project without a commit has no worktrees to give, which a note says.
async fn prepare_worktrees(
    project: &Path,
    data_dir: Option<&Path>,
    swarm_id: &str,
    specs: &[(String, String)],
    workspace: WorkspaceMode,
) -> Result<(Vec<PreparedWorktree>, Option<String>), String> {
    let refused = |name: &str, why: &str| {
        format!(
            "Nobody was added: @{name} would have changed your own files, because it could not get a worktree: {why}"
        )
    };
    let without = |given: WorkspaceMode| {
        let names = specs.iter().map(|(name, _)| name.clone());
        names.map(|name| (name, given, None, None)).collect()
    };
    if !workspace.is_isolated() {
        return Ok((without(workspace), None));
    }
    let first = &specs[0].0;
    if !has_commit(project)
        .await
        .map_err(|why| refused(first, &why))?
    {
        let note = "The repository of this project has no commit yet to make copies from, so the workers share your project folder.";
        return Ok((without(WorkspaceMode::Inherit), Some(note.to_string())));
    }
    let data_dir = data_dir.ok_or_else(|| refused(first, "there is no data folder"))?;
    let mut prepared: Vec<PreparedWorktree> = Vec::with_capacity(specs.len());
    for (name, _) in specs {
        match create_worker_worktree(project, data_dir, swarm_id, name).await {
            Ok((folder, branch)) => {
                let folder = folder.display().to_string();
                prepared.push((name.clone(), workspace, Some(folder), Some(branch)));
            }
            Err(why) => {
                for (_, _, folder, branch) in &prepared {
                    if let (Some(folder), Some(branch)) = (folder, branch) {
                        discard_worktree(project, Path::new(folder), branch).await;
                    }
                }
                return Err(refused(name, &why));
            }
        }
    }
    Ok((prepared, None))
}

fn refuse_full_or_taken(rec: &SwarmRecord, specs: &[(String, String)]) -> Result<(), String> {
    let active_count = rec
        .members
        .iter()
        .filter(|m| m.state != MemberState::Killed)
        .count();
    if active_count + specs.len() > MAX_MEMBERS {
        return Err(format!(
            "Swarm already has {active_count} members (max {MAX_MEMBERS})."
        ));
    }
    for (worker_name, _) in specs {
        if rec
            .members
            .iter()
            .any(|m| m.name == *worker_name && m.state != MemberState::Killed)
        {
            return Err(format!("Member `@{worker_name}` already exists."));
        }
    }
    Ok(())
}

fn forked_transcript(
    rec: &SwarmRecord,
    fork_source: Option<&str>,
) -> Result<Vec<MemberTurn>, String> {
    if let Some(src_name) = fork_source {
        let src = rec
            .members
            .iter()
            .find(|m| m.name == src_name)
            .ok_or_else(|| format!("Fork source `@{src_name}` not found in roster."))?;
        let start = src.transcript.len().saturating_sub(12);
        Ok(src.transcript[start..].to_vec())
    } else {
        Ok(Vec::new())
    }
}

/// What the workers of one `add` have in common.
struct Enrollment<'a> {
    role: &'a str,
    caller: &'a str,
    provider: Option<String>,
    model: String,
    fork_source: Option<String>,
    forked_transcript: Vec<MemberTurn>,
}

/// Puts a worker on the roster and its brief on the board.
fn enroll(
    rec: &mut SwarmRecord,
    common: &Enrollment<'_>,
    worker_name: &str,
    worker_brief: &str,
    (_, eff_ws, wt_path, branch): PreparedWorktree,
    now: u64,
) {
    let clean_brief = bounded_str(&redact_string(worker_brief).0, 8192);
    rec.members.retain(|m| m.name != *worker_name);
    rec.members.push(SwarmMember {
        name: worker_name.to_string(),
        role: bounded_str(&redact_string(common.role).0, 48),
        avatar_seed: avatar_seed_for(worker_name),
        provider: common.provider.clone(),
        model: common.model.clone(),
        workspace: eff_ws,
        worktree_path: wt_path,
        branch,
        state: MemberState::Working,
        brief: clean_brief.clone(),
        current_activity: "Queued brief…".to_string(),
        live_stream: String::new(),
        last_summary: summarize_text(&clean_brief),
        access_note: None,
        post_count: 0,
        created_at_ms: now,
        updated_at_ms: now,
        transcript: common.forked_transcript.clone(),
    });

    let fork_note = common
        .fork_source
        .as_deref()
        .map(|src| format!(" (forked from @{src})"))
        .unwrap_or_default();
    let brief_post_body = if clean_brief.contains(&format!("@{worker_name}")) {
        format!("{clean_brief}{fork_note}")
    } else {
        format!("@{worker_name} {clean_brief}{fork_note}")
    };
    append_board_post(
        rec,
        common.caller,
        brief_post_body,
        PostKind::Brief,
        Some(vec![worker_name.to_string()]),
    );
    rec.unread_cursors.insert(worker_name.to_string(), 0);
}
