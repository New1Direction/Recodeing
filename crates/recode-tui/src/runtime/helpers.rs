//! Runtime helpers for live `/model` switching, workspace file indexing, inline shell, and
//! git rewind summaries in `recode-tui`.

use crate::bridge::{BridgeEnvelope, BridgeRequest, BridgeResponse};
use crate::headless::{
    SnapshotChecklist, SnapshotChecklistItem, apply_tui_action, build_snapshot, cell_in_snapshot,
    find_in_snapshot,
};
use crate::sanitize::redact_and_sanitize;
use crate::state::{AppState, UiAction};
use crate::{ModelSwitchHook, TuiTakeOption, TuiUntilSpec, WebTeleportHook};
use recode_agent::{Agent, KeepRolling};
use std::time::Duration;

pub(super) fn apply_model_switch(
    agent: &mut Agent,
    state: &mut AppState,
    switcher: &ModelSwitchHook,
    target: &str,
) {
    let current_provider = state.status.provider.clone();
    let Some(outcome) = switcher.switch(target, &current_provider, &state.available_models) else {
        state.push_notice(
            "Model switching is unavailable in this session configuration.",
            true,
        );
        return;
    };
    match outcome {
        Ok((provider, conn, model)) => {
            agent.switch_model(provider, &conn, &model);
            state.apply_switched_model(&conn, &model);
        }
        Err(reason) => {
            state.push_notice(&format!("Could not switch model: {reason}"), true);
        }
    }
}

pub(super) async fn open_resume_picker(agent: &Agent, state: &mut AppState) {
    match agent.list_project_takes(12).await {
        Ok(takes) => {
            let mapped: Vec<TuiTakeOption> = takes
                .into_iter()
                .map(|t| TuiTakeOption {
                    id: t.id,
                    title: t.title,
                    model: t.model,
                    message_count: t.message_count,
                })
                .collect();
            state.open_resume_picker(mapped);
        }
        Err(err) => {
            state.push_notice(&format!("Could not load saved conversations: {err}"), true);
        }
    }
}

/// Say at once, not with the next turn, what is not known of a turn that a crash cut off.
pub(super) fn say_what_a_crash_left(agent: &mut Agent, state: &mut AppState) {
    if let Some(notice) = agent.take_reopened_notice() {
        state.push_notice(&notice, true);
    }
}

pub(super) async fn resume_saved_take(agent: &mut Agent, state: &mut AppState, take_id: &str) {
    match agent.resume_saved_take(take_id).await {
        Ok((resolved_id, messages)) => {
            state.apply_resumed_take(resolved_id.as_str(), &messages);
            say_what_a_crash_left(agent, state);
        }
        Err(err) => {
            state.push_notice(&format!("Could not resume `{take_id}`: {err}"), true);
        }
    }
}

pub(super) fn apply_until_spec(
    agent: &mut Agent,
    state: &mut AppState,
    spec: Option<TuiUntilSpec>,
) {
    match &spec {
        Some(s) => {
            agent.set_lock_tests(s.lock_tests);
            agent.set_keep_rolling(Some(KeepRolling {
                command: s.command.clone(),
                limit: Duration::from_secs(s.minutes.saturating_mul(60)),
                lock_tests: s.lock_tests,
                sandboxed: s.sandboxed,
            }));
        }
        None => {
            agent.set_keep_rolling(None);
            agent.set_lock_tests(false);
        }
    }
    state.apply_until(spec);
}

pub(super) fn apply_web_teleport(state: &mut AppState, teleporter: &WebTeleportHook) {
    let Some(res) = teleporter.teleport(
        &state.status.take_id,
        &state.status.provider,
        &state.status.model,
    ) else {
        state.push_notice("Studio handoff is unavailable in this session.", true);
        return;
    };
    match res {
        Ok(msg) => {
            state.push_notice(&msg, false);
            state.should_quit = true;
        }
        Err(err) => {
            state.push_notice(&format!("Could not launch Studio: {err}"), true);
        }
    }
}

pub(super) fn apply_undo_action(
    workspace_root: &std::path::Path,
    state: &mut AppState,
    arg: Option<&str>,
) {
    if arg == Some("list") {
        let st = recode_agent::turn_undo::status(workspace_root, None);
        if st.undo_entries.is_empty() && st.redo_entries.is_empty() {
            state.push_notice(
                "No per-turn undo snapshots recorded in this project yet.",
                false,
            );
            return;
        }
        let mut lines = vec![format!(
            "Undo stack ({}) · Redo stack ({}):",
            st.undo_entries.len(),
            st.redo_entries.len()
        )];
        for entry in st.undo_entries.iter().rev().take(6) {
            lines.push(format!(
                "  {} — {} ({} file(s){})",
                entry.id,
                entry.label,
                entry.files.len(),
                if entry.touches_app_db {
                    " + App DB"
                } else {
                    ""
                }
            ));
        }
        state.push_notice(&lines.join("\n"), false);
        return;
    }
    match recode_agent::turn_undo::undo_latest(workspace_root, None, arg) {
        Ok(out) => {
            let preview: Vec<&str> = out
                .files_changed
                .iter()
                .map(String::as_str)
                .take(5)
                .collect();
            state.push_notice(
                &format!(
                    "↩ Undid {} ({} file(s) restored: {}). Run `/redo` to re-apply.",
                    out.id,
                    out.files_changed.len(),
                    preview.join(", ")
                ),
                false,
            );
        }
        Err(msg) => state.push_notice(&msg, true),
    }
}

pub(super) fn apply_redo_action(workspace_root: &std::path::Path, state: &mut AppState) {
    match recode_agent::turn_undo::redo_latest(workspace_root, None) {
        Ok(out) => {
            state.push_notice(
                &format!(
                    "↪ Redid {} ({} file(s) re-applied).",
                    out.id,
                    out.files_changed.len()
                ),
                false,
            );
        }
        Err(msg) => state.push_notice(&msg, true),
    }
}

pub(super) fn collect_workspace_files(root: &std::path::Path, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<_> = entries.flatten().collect();
        children.sort_by_key(|e| e.file_name());
        for entry in children {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if matches!(
                name_str.as_ref(),
                ".git" | "target" | "node_modules" | ".next" | "dist"
            ) {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= limit {
                    out.sort();
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

pub(super) async fn run_inline_shell(root: &std::path::Path, cmd: &str) -> (String, bool) {
    let fut = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(root)
        .output();
    match tokio::time::timeout(std::time::Duration::from_secs(15), fut).await {
        Ok(Ok(output)) => {
            let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.trim().is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&stderr);
            }
            if combined.len() > 6000 {
                combined.truncate(6000);
                combined.push_str("\n...[truncated]");
            }
            (combined, output.status.success())
        }
        Ok(Err(err)) => (format!("failed to run `{cmd}`: {err}"), false),
        Err(_) => (format!("command timed out after 15s: `{cmd}`"), false),
    }
}

pub(super) async fn show_rewind_commits(root: &std::path::Path) -> String {
    match tokio::process::Command::new("git")
        .args(["log", "-n", "5", "--oneline"])
        .current_dir(root)
        .output()
        .await
    {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if text.is_empty() {
                "No git commits found yet to rewind to.".to_owned()
            } else {
                format!(
                    "Recent commits (create a safe rewind branch with `!git checkout -b rewind-<sha> <sha>`):\n{text}"
                )
            }
        }
        _ => "Git history unavailable in this directory.".to_owned(),
    }
}

pub(super) fn handle_bridge_envelope(
    env: BridgeEnvelope,
    state: &mut AppState,
    (w, h): (u16, u16),
) -> UiAction {
    match env.request {
        BridgeRequest::Snapshot => {
            let snap = build_snapshot(state, w, h);
            let _ = env.reply.send(BridgeResponse::ok(&snap));
            UiAction::None
        }
        BridgeRequest::Find { text } => {
            let hits = find_in_snapshot(state, w, h, &text);
            let _ = env.reply.send(BridgeResponse::ok(&hits));
            UiAction::None
        }
        BridgeRequest::Cell { x, y } => {
            let cell = cell_in_snapshot(state, w, h, x, y);
            let _ = env.reply.send(BridgeResponse::ok(&cell));
            UiAction::None
        }
        BridgeRequest::ChecklistRead => {
            let Some(cl) = &state.checklist else {
                let _ = env.reply.send(BridgeResponse::err(
                    "no checklist is loaded in this TUI session",
                ));
                return UiAction::None;
            };
            let snap_cl = SnapshotChecklist {
                title: cl.title.clone(),
                path: cl.source_path.as_ref().map(|p| p.display().to_string()),
                summary: cl.summary(),
                items: cl
                    .items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| SnapshotChecklistItem {
                        id: item.id.clone(),
                        section: item.section.clone(),
                        title: item.title.clone(),
                        status: item.status,
                        evidence: item.evidence.clone(),
                        selected: i == state.checklist_selected,
                    })
                    .collect(),
            };
            let _ = env.reply.send(BridgeResponse::ok(&snap_cl));
            UiAction::None
        }
        BridgeRequest::ChecklistUpdate {
            id,
            status,
            evidence,
        } => {
            let clean_ev = evidence
                .as_deref()
                .map(redact_and_sanitize)
                .filter(|s| !s.is_empty());
            let Some(cl) = &mut state.checklist else {
                let _ = env.reply.send(BridgeResponse::err(
                    "no checklist is loaded in this TUI session",
                ));
                return UiAction::None;
            };
            match cl.set_status(&id, status, clean_ev) {
                Ok(item) => {
                    if let Some(pos) = cl.items.iter().position(|it| it.id == item.id) {
                        state.checklist_selected = pos;
                    }
                    state.show_checklist = true;
                    if let Err(err) = cl.save() {
                        let _ = env.reply.send(BridgeResponse::err(format!(
                            "failed to save checklist: {err}"
                        )));
                        return UiAction::None;
                    }
                    let payload = serde_json::json!({
                        "item": item,
                        "summary": cl.summary(),
                    });
                    let _ = env.reply.send(BridgeResponse::ok(&payload));
                }
                Err(err) => {
                    let _ = env.reply.send(BridgeResponse::err(err));
                }
            }
            UiAction::None
        }
        BridgeRequest::Act { steps } => {
            let mut actions = Vec::new();
            let mut last_ui_action = UiAction::None;
            for step in steps {
                match apply_tui_action(state, w, h, step) {
                    Ok((mut notes, ui_act)) => {
                        actions.append(&mut notes);
                        if matches!(ui_act, UiAction::SaveChecklist)
                            && let Some(cl) = &state.checklist
                            && cl.source_path.is_some()
                            && let Err(err) = cl.save()
                        {
                            let _ = env.reply.send(BridgeResponse::err(format!(
                                "failed to save checklist: {err}"
                            )));
                            return UiAction::None;
                        }
                        if !matches!(ui_act, UiAction::None | UiAction::SaveChecklist) {
                            last_ui_action = ui_act;
                        }
                    }
                    Err(err) => {
                        let _ = env.reply.send(BridgeResponse::err(err));
                        return UiAction::None;
                    }
                }
            }
            let result = crate::headless::TuiActResult {
                actions,
                snapshot: build_snapshot(state, w, h),
            };
            let _ = env.reply.send(BridgeResponse::ok(&result));
            last_ui_action
        }
    }
}
