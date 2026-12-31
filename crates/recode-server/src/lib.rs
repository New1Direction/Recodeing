//! A loopback-only browser client for local `recode-line@v1` sessions. See `docs/DASHBOARD.md` for its limits.

mod appearance_assets;
mod arena_api;
mod atomic_file;
mod attachment_read;
mod automations_api;
mod base64_text;
mod booth_check;
mod bots_api;
mod bots_assets;
mod bots_cloud_api;
mod bots_config_api;
mod changes_api;
mod chat_visuals_assets;
mod chatgpt_api;
mod checks;
mod claude_agent_api;
mod cli_api;
mod closing;
pub mod cloud_auth;
mod computer_use_api;
mod coordinator_api;
mod corrections_api;
mod dashboard;
mod dashboard_config;
mod debugger_api;
mod default_model;
mod field_api;
mod files_api;
mod folder_copies;
mod folder_network;
mod gemini_agent_api;
mod history_api;
mod home_reach;
mod labs;
mod leash;
pub mod live_ui;
mod live_ui_css;
mod materials_api;
mod memory_api;
mod model_lists_api;
mod oracle_model;
mod page_files;
mod page_look;
mod page_script;
mod panels_api;
mod permissions_api;
mod plugins_api;
mod pressings_api;
mod preview_files;
mod preview_origin;
mod program_lines;
mod project_fs;
mod project_git;
mod project_settings;
mod project_switch;
pub mod provider_detect;
mod providers_api;
mod push_api;
pub(crate) mod rbac;
mod request_auth;
mod responses;
mod router_api;
mod routes;
mod run_access;
mod sandbox_api;
#[cfg(test)]
mod scheduler_tests;
mod session;
mod session_socket;
mod shared;
mod state_reply;
mod stop_reason;
mod stop_signal;
mod store_api;
mod swarm_api;
mod swarm_assets;
mod swarm_runtime;
#[cfg(test)]
mod tests;
#[cfg(all(test, unix))]
#[path = "../tests/theirs/mod.rs"]
mod theirs;
mod toolbox_api;
mod toolbox_files;
mod toolbox_run;
mod toolbox_trust;
mod trace_vault_api;
mod uphill_api;
mod uphill_run;
mod uphill_target;
mod voice_api;
#[cfg(feature = "labs")]
pub mod walkaway;
mod wallpaper_api;
mod workspace_api;
mod worktree_api;
mod worktree_commit;
mod worktree_list;

pub use closing::LONGEST_END;
pub(crate) use cloud_auth::secret_eq;
pub use dashboard::Dashboard;
pub use dashboard_config::{
    DashboardConfig, DashboardError, EditorSelection, ModelOption, SessionIntro,
};
pub(crate) use page_files::{CachedAsset, asset_cached};
pub(crate) use request_auth::{api_authenticated, host_matches, origin_matches};
pub(crate) use responses::{apply_security_headers, json_response, status_response};
pub(crate) use session_socket::{
    CUT_LINE, INPUT_TIMEOUT, MAX_INPUT_LINE, MAX_OUTPUT_LINE, SOCKET_TIMEOUT, display_field,
    fits_input_budget, notice, ready_now, valid_input, write_input,
};
pub(crate) use shared::Shared;

#[derive(serde::Deserialize)]
pub(crate) struct ProjectFilter {
    #[serde(default)]
    current_project: bool,
}
