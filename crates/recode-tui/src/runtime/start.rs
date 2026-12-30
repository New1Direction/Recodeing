//! What the screen shows and listens to when it opens.

use super::helpers::{collect_workspace_files, say_what_a_crash_left};
use super::refresh_riffs;
use crate::TuiConfig;
use crate::bridge::{BridgeEnvelope, BridgeServer};
use crate::sanitize::display_path;
use crate::state::{AppState, StatusInfo};
use recode_agent::Agent;
use recode_core::checklist::Checklist;
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;

const SHOWN_FILES: usize = 200;

pub(super) async fn first_state(agent: &mut Agent, config: &TuiConfig, root: &Path) -> AppState {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut state = AppState::with_themes(
        StatusInfo {
            model: config.model.clone(),
            provider: config.provider.clone(),
            mode: "smart".into(),
            gate_mode: config.gate_mode.clone(),
            take_id: agent.current_take_id().as_str().to_owned(),
            context_used: None,
            context_window: None,
            total_input_tokens: 0,
            total_output_tokens: 0,
            running: false,
            show_thinking: config.show_thinking,
            spinner_tick: 0,
            project: Some(display_path(root, home.as_deref())),
            booth: config.booth.clone(),
            network: config.network.clone(),
            unplugged: config.unplugged,
        },
        config.startup_notices.clone(),
        config.theme.clone(),
        config.available_themes.clone(),
    );
    state.set_available_models(config.available_models.clone());
    state.models.hook = config.model_list.clone();
    state.has_dashboard = config.has_dashboard;
    state.current_effort = agent.current_effort();
    let is_wide = recode_ext::home_folder::wide(root, home.as_deref()).is_some();
    state.set_workspace_files(collect_workspace_files(root, SHOWN_FILES, is_wide));
    refresh_riffs(agent, &mut state).await;
    say_what_a_crash_left(agent, &mut state);
    if let Some(path) = &config.checklist_path {
        load_checklist(agent, &mut state, &root.join(path), |path, count| {
            format!("Loaded QA checklist: {path} ({count} items · Ctrl-B or Tab to focus)")
        });
    }
    state
}

/// Shows the checklist at `path`, and lets the agent change it. `said` is told where it is and how many items it has.
pub(super) fn load_checklist(
    agent: &mut Agent,
    state: &mut AppState,
    path: &Path,
    said: impl FnOnce(&str, usize) -> String,
) {
    let shown = path.display().to_string();
    match Checklist::load(path) {
        Ok(checklist) => {
            let count = checklist.items.len();
            agent.set_checklist_path(Some(path.to_path_buf()));
            state.set_checklist(Some(checklist));
            state.push_notice(&said(&shown, count), false);
        }
        Err(error) => {
            state.push_notice(&format!("Could not load checklist {shown}: {error}"), true);
        }
    }
}

/// Lets another program look at the screen and type, if the person asked for that. It can while the server is kept.
pub(super) fn open_bridge(
    config: &TuiConfig,
    state: &mut AppState,
) -> Option<(BridgeServer, mpsc::Receiver<BridgeEnvelope>)> {
    let socket = config.mcp_socket.as_ref()?;
    match BridgeServer::bind(socket.clone()) {
        Ok(bridge) => {
            let shown = socket.display();
            state.push_notice(
                &format!(
                    "MCP TUI bridge listening at {shown} — attach with: recode mcp serve --attach {shown}"
                ),
                false,
            );
            Some(bridge)
        }
        Err(error) => {
            state.push_notice(&format!("Could not start MCP TUI bridge: {error}"), true);
            None
        }
    }
}
