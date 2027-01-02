//! The state that every request handler shares.

use crate::project_switch::RoutingSelectionState;
use crate::{
    DashboardConfig, automations_api, bots_api, changes_api, chatgpt_api, claude_agent_api,
    cli_api, cloud_auth, debugger_api, field_api, gemini_agent_api, permissions_api, router_api,
    sandbox_api, session, swarm_runtime, trace_vault_api, uphill_run, wallpaper_api, worktree_api,
};
use recode_core::home_folder::Wide;
use recode_ext::own_servers::{self, Record, Server, ServersError};
use recode_tools::HeldFolder;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use tokio::process::Command;
use tokio::sync::Notify;

pub(crate) struct ThemeSelection {
    pub(crate) theme_id: String,
    pub(crate) font_override: Option<String>,
}

pub(crate) struct Shared {
    pub(crate) host: String,
    pub(crate) origin: String,
    pub(crate) cloud_access: cloud_auth::CloudAccess,
    pub(crate) token: String,
    pub(crate) protocol: String,
    pub(crate) config: DashboardConfig,
    pub(crate) active_client: AtomicBool,
    pub(crate) session_done: Notify,
    pub(crate) live_manager: Option<Arc<session::LiveSessionManager>>,
    pub(crate) theme_state: std::sync::Mutex<ThemeSelection>,
    pub(crate) routing_state: std::sync::Mutex<RoutingSelectionState>,
    pub(crate) effort: std::sync::Mutex<String>,
    pub(crate) last_route: std::sync::Mutex<Option<router_api::RouteDecisionView>>,
    pub(crate) files_gate: changes_api::FilesGate,
    pub(crate) debugger: debugger_api::Debugger,
    pub(crate) permission_state: std::sync::Mutex<permissions_api::PermissionState>,
    pub(crate) cli_manager: Arc<cli_api::CliManager>,
    pub(crate) field_manager: Arc<field_api::FieldManager>,
    pub(crate) project_dir: std::sync::RwLock<PathBuf>,
    pub(crate) sandbox_manager: Arc<sandbox_api::SandboxManager>,
    pub(crate) worktree_manager: Arc<worktree_api::WorktreeManager>,
    pub(crate) labs: crate::labs::Kept,
    pub(crate) provider_detector: Arc<crate::provider_detect::Detector>,
    pub(crate) swarm_manager: Arc<swarm_runtime::SwarmManager>,
    pub(crate) automation_manager: Arc<automations_api::AutomationManager>,
    pub(crate) wallpaper_manager: Arc<wallpaper_api::WallpaperManager>,
    pub(crate) dirs_override: Option<recode_core::paths::Dirs>,
    /// The person's home folder in a test.
    pub(crate) home_override: Option<PathBuf>,
    pub(crate) chatgpt: Arc<chatgpt_api::ChatGptManager>,
    pub(crate) claude_agent: Arc<claude_agent_api::ClaudeAgentManager>,
    pub(crate) gemini_agent: Arc<gemini_agent_api::GeminiAgentManager>,
    /// Finds the Codex program. No test looks for the person's own.
    pub(crate) codex: fn() -> Option<PathBuf>,
    /// When the models of the connected accounts were asked for.
    pub(crate) model_lists: crate::model_lists_api::ModelLists,
    pub(crate) trace_vault: Arc<trace_vault_api::TraceVaultManager>,
    pub(crate) agent_run_semaphore: Arc<tokio::sync::Semaphore>,
    pub(crate) http_client: reqwest::Client,
    /// Present in live sessions unless disabled with `RECODE_BOTS=0`.
    pub(crate) bots: Option<Arc<bots_api::BotsRuntime>>,
    /// The Climb panel's `uphill` run, one at a time.
    pub(crate) uphill_runs: uphill_run::UphillRuns,
}

pub(crate) fn default_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub(crate) fn default_agent_run_semaphore() -> Arc<tokio::sync::Semaphore> {
    let limit = std::env::var("RECODE_MAX_CONCURRENT_AGENTS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(4)
        .clamp(1, 32);
    Arc::new(tokio::sync::Semaphore::new(limit))
}

impl Shared {
    pub(crate) fn resolve_dirs(&self) -> Option<recode_core::paths::Dirs> {
        self.dirs_override
            .clone()
            .or_else(|| recode_core::paths::Dirs::from_env().ok())
    }

    /// The person's home folder, when it is known.
    pub(crate) fn home_folder(&self) -> Option<PathBuf> {
        let of_process = || std::env::var_os("HOME").map(PathBuf::from);
        let home = self.home_override.clone().or_else(of_process);
        home.filter(|home| home.is_absolute())
    }

    /// Set when the open project is the person's home folder, or holds it. Nothing looks through such a folder: it takes
    /// long, and macOS asks the person about Photos, Contacts and other folders in it.
    pub(crate) fn wide(&self) -> Option<Wide> {
        self.wide_at(&self.current_project())
    }

    /// The same for `folder`.
    pub(crate) fn wide_at(&self, folder: &Path) -> Option<Wide> {
        recode_ext::home_folder::wide(folder, self.home_folder().as_deref())
    }

    /// Notes that a server of this dashboard listens on `port`, for as long as the record is kept: commands in
    /// the sandbox must not reach it, whatever they may do on the network. Without a data folder there is
    /// nowhere to note it, and then no command starts with the network on.
    pub(crate) fn note_server(&self, port: u16) -> Result<Option<Record>, ServersError> {
        let Some(dirs) = self.resolve_dirs() else {
            return Ok(None);
        };
        own_servers::record(&dirs.own_servers_dir(), &Server::Port(port)).map(Some)
    }

    /// Where folders are made for what a program outside the sandbox runs or reads. No command can change what is in one.
    pub(crate) fn work_dir(&self) -> std::io::Result<PathBuf> {
        let dirs = self.resolve_dirs();
        let unknown = || std::io::Error::other("Recodeing's folder is not known: HOME is not set");
        dirs.map(|dirs| dirs.work_dir()).ok_or_else(unknown)
    }

    /// A new one of those. It is removed with its handle.
    pub(crate) fn work_folder(&self, prefix: &str) -> std::io::Result<tempfile::TempDir> {
        recode_gate::work_folder(&self.work_dir()?, prefix)
    }

    pub(crate) fn current_project(&self) -> PathBuf {
        self.project_dir
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| self.config.project.clone())
    }

    /// The program of the agent, for a start in `folder` while that is held. An agent works in the folder that it is
    /// started in, so one behind a link would change what the link leads to.
    pub(crate) fn agent_in(&self, folder: &Path) -> std::io::Result<(Command, HeldFolder)> {
        let held = HeldFolder::open(folder).map_err(std::io::Error::other)?;
        let mut agent = Command::new(&self.config.executable);
        agent.current_dir(&held);
        Ok((agent, held))
    }
}
