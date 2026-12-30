//! Runtime helpers for live `/model` switching, workspace file indexing and the inline shell in
//! `recode-tui`.

use crate::bridge::{BridgeEnvelope, BridgeRequest, BridgeResponse};
use crate::headless::{
    SnapshotChecklist, SnapshotChecklistItem, apply_tui_action, build_snapshot, cell_in_snapshot,
    find_in_snapshot,
};
use crate::sanitize::redact_and_sanitize;
use crate::state::{AppState, UiAction};
use crate::{ModelSwitchHook, TuiTakeOption, TuiUntilSpec, WebTeleportHook};
use recode_agent::programs::{self, RunError};
use recode_agent::{Agent, KeepRolling};
use recode_core::CancellationToken;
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
        Ok(new) => {
            agent.switch_model(new.provider, &new.connection, &new.model);
            state.apply_switched_model(&new.connection, &new.model);
            if let Some(why) = new.not_saved {
                state.push_notice(&why, true);
            }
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

/// How many folders are looked into for files to offer. A folder can hold very many without a file.
const MOST_FOLDERS: usize = 2_000;

/// Up to `limit` files to offer by name. Of a folder that takes in all that the person has (`is_wide`) only those
/// directly in it, because looking through it takes long, and macOS would ask for access to the photos and the desktop.
pub(super) fn collect_workspace_files(
    root: &std::path::Path,
    limit: usize,
    is_wide: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut folders = 0;
    while let Some(dir) = stack.pop().filter(|_| folders < MOST_FOLDERS) {
        folders += 1;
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
            // Asked of the entry first: a look at `Desktop` itself can be a question to the person.
            if is_wide && !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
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

/// How long a command that the person typed may take.
const SHELL_LIMIT: Duration = Duration::from_secs(15);
/// How much of what it printed is shown.
const SHELL_OUTPUT_SHOWN: usize = 6000;

/// What the command `cmd` printed, and whether it went well. It is stopped with everything it started when it takes
/// too long, and when the program is asked to end.
pub(super) async fn run_inline_shell(
    root: &std::path::Path,
    cmd: &str,
    stop: &CancellationToken,
) -> (String, bool) {
    let mut command = tokio::process::Command::new("sh");
    command.arg("-c").arg(cmd).current_dir(root);
    match programs::output_unless(&mut command, stop.cancelled(), SHELL_LIMIT).await {
        Ok(Some(output)) => (shown_output(&output), output.status.success()),
        Ok(None) => (format!("command stopped: `{cmd}`"), false),
        Err(RunError::Timeout { .. }) => (format!("command timed out after 15s: `{cmd}`"), false),
        Err(err) => (format!("failed to run `{cmd}`: {err}"), false),
    }
}

fn shown_output(output: &std::process::Output) -> String {
    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&stderr);
    }
    if combined.len() > SHELL_OUTPUT_SHOWN {
        combined.truncate(combined.floor_char_boundary(SHELL_OUTPUT_SHOWN));
        combined.push_str("\n...[truncated]");
    }
    combined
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

#[cfg(all(test, unix))]
#[path = "helpers_tests.rs"]
mod tests;

#[cfg(test)]
mod tests {
    use super::collect_workspace_files;

    #[test]
    fn of_a_home_folder_only_the_files_directly_in_it_are_offered() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Desktop/work")).unwrap();
        for file in ["notes.md", "Desktop/list.txt", "Desktop/work/plan.md"] {
            std::fs::write(dir.path().join(file), "x").unwrap();
        }
        let all = collect_workspace_files(dir.path(), 200, false);
        assert_eq!(
            all,
            ["Desktop/list.txt", "Desktop/work/plan.md", "notes.md"]
        );
        assert_eq!(collect_workspace_files(dir.path(), 200, true), ["notes.md"]);
    }
}
