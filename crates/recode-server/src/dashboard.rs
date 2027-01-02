//! The dashboard: binding its listener, serving until it is asked to end (Ctrl-C, `SIGTERM`, a closed terminal) and
//! stopping what it started. From then on it takes no connection, so the next dashboard can have its port.
//!
//! # Limits
//!
//! - An answer that takes longer than [`closing::LAST_ANSWERS`] after all that is cut off.
//! - A dashboard that is killed stops nothing. The agent of the main chat ends by itself then, and a thread's goes on
//!   until it is done.

use crate::closing;
use crate::model_lists_api::{self, ModelLists};
use crate::project_switch::RoutingSelectionState;
use crate::routes::router;
use crate::shared::{ThemeSelection, default_agent_run_semaphore, default_http_client};
use crate::{
    DashboardConfig, DashboardError, Shared, automations_api, bots_api, changes_api, chatgpt_api,
    claude_agent_api, cli_api, cloud_auth, debugger_api, field_api, gemini_agent_api, labs,
    permissions_api, provider_detect, sandbox_api, session, swarm_runtime, trace_vault_api,
    uphill_run, wallpaper_api, worktree_api,
};
use recode_gate::end_signals::EndSignals;
use std::future::IntoFuture as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use tokio::net::TcpListener;
use tokio::sync::Notify;

/// A bound dashboard, before its serving loop begins.
pub struct Dashboard {
    listener: TcpListener,
    state: Arc<Shared>,
    token: String,
    /// Keeps commands from the listener while it is open.
    record: Option<recode_ext::own_servers::Record>,
}

impl Dashboard {
    /// Bind loopback (or env-configured cloud options) and create a session secret.
    pub async fn bind(config: DashboardConfig) -> Result<Self, DashboardError> {
        Self::bind_with_cloud(config, cloud_auth::CloudBindOptions::from_env()).await
    }

    /// Bind with explicit cloud access, persistent token file, and bots policy.
    pub async fn bind_with_cloud(
        config: DashboardConfig,
        cloud_opts: cloud_auth::CloudBindOptions,
    ) -> Result<Self, DashboardError> {
        let ep = cloud_auth::bind_endpoint(config.port, &cloud_opts).await?;
        let token = ep.token;
        let dirs_override = match &cloud_opts.recode_home {
            Some(root) => Some(
                recode_core::paths::Dirs::resolve(|name| {
                    (name == "RECODE_HOME").then(|| root.display().to_string())
                })
                .map_err(|error| DashboardError::Bots(error.to_string()))?,
            ),
            None => None,
        };
        let data_dir = match &dirs_override {
            Some(dirs) => Some(dirs.data.clone()),
            None => recode_core::paths::Dirs::from_env().ok().map(|d| d.data),
        };
        if let Some(data) = &data_dir {
            crate::folder_copies::begin(data);
        }
        let live_manager = (config.intro.mode == "live").then(|| {
            Arc::new(session::LiveSessionManager::new(
                config.intro.provider.clone(),
                config.intro.model.clone(),
                config.initial_subagent_provider.clone(),
                config.initial_subagent_model.clone(),
            ))
        });
        let initial_theme = config
            .initial_theme
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "prism".to_string());
        let initial_font = config
            .initial_font
            .clone()
            .and_then(|s| recode_core::theme::FontPreset::parse(&s))
            .map(|f| f.as_str().to_string());
        let routing_state = RoutingSelectionState::at_start(&config, dirs_override.as_ref());
        let initial_project = config.project.clone();
        let initial_perm = permissions_api::PermissionState::of_intro(&config.intro);
        let live_session = cloud_opts.force_bots || config.intro.mode == "live";
        let bots = bots_api::BotsRuntime::from_env(
            data_dir.clone(),
            config.executable.clone(),
            live_session,
        )
        .map_err(DashboardError::Bots)?;
        let provider_detector = Arc::new(provider_detect::Detector::default());
        let model_lists = ModelLists::for_mode(&config.intro.mode);
        let state = Arc::new(Shared {
            origin: ep.origin,
            host: ep.host,
            cloud_access: ep.access,
            protocol: format!("recode-v1.{token}"),
            token: token.clone(),
            labs: labs::Kept::new(data_dir, &config.executable, Arc::clone(&provider_detector)),
            provider_detector,
            config,
            active_client: AtomicBool::new(false),
            session_done: Notify::new(),
            live_manager,
            theme_state: std::sync::Mutex::new(ThemeSelection {
                theme_id: initial_theme,
                font_override: initial_font,
            }),
            routing_state: std::sync::Mutex::new(routing_state),
            effort: std::sync::Mutex::new("default".to_string()),
            last_route: std::sync::Mutex::new(None),
            files_gate: changes_api::FilesGate::default(),
            debugger: debugger_api::Debugger::default(),
            permission_state: std::sync::Mutex::new(initial_perm),
            cli_manager: Arc::new(cli_api::CliManager::default()),
            field_manager: Arc::new(field_api::FieldManager::default()),
            project_dir: std::sync::RwLock::new(initial_project),
            sandbox_manager: Arc::new(sandbox_api::SandboxManager::default()),
            worktree_manager: Arc::new(worktree_api::WorktreeManager::default()),
            swarm_manager: Arc::new(swarm_runtime::SwarmManager::default()),
            automation_manager: Arc::new(automations_api::AutomationManager::default()),
            wallpaper_manager: Arc::new(wallpaper_api::WallpaperManager::default()),
            uphill_runs: uphill_run::UphillRuns::default(),
            dirs_override,
            home_override: cloud_opts.home.clone(),
            chatgpt: Arc::new(chatgpt_api::ChatGptManager::default()),
            claude_agent: Arc::new(claude_agent_api::ClaudeAgentManager::default()),
            gemini_agent: Arc::new(gemini_agent_api::GeminiAgentManager::default()),
            codex: recode_llm::chatgpt::codex::find,
            model_lists,
            trace_vault: Arc::new(trace_vault_api::TraceVaultManager::default()),
            agent_run_semaphore: default_agent_run_semaphore(),
            http_client: default_http_client(),
            bots,
        });
        let address = ep.listener.local_addr();
        let port = address.map_err(DashboardError::Listener)?.port();
        let record = state.note_server(port)?;
        labs::open_saved_runs(&state);
        Ok(Self {
            listener: ep.listener,
            state,
            token,
            record,
        })
    }

    /// The private link. Uses the primary configured cloud origin when present.
    pub fn url(&self) -> String {
        format!(
            "{}/#{}",
            self.state.cloud_access.primary_origin(&self.state.origin),
            self.token
        )
    }

    /// Serve until interrupted.
    pub async fn serve(self) -> Result<(), DashboardError> {
        let _record = self.record;
        let state = self.state;
        let sched_state = state.clone();
        let scheduler_task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                automations_api::tick_due_automations(&sched_state).await;
                trace_vault_api::tick_due_export(&sched_state).await;
                drop(debugger_api::tidy_when_due(&sched_state));
            }
        });
        let bots_thread = match state.bots.as_ref() {
            Some(bots) => Some(bots.spawn_controller().map_err(DashboardError::Listener)?),
            None => None,
        };
        // The address is open: the models are asked for beside the first page.
        model_lists_api::ask_when_due(&state);
        let app = router(state.clone());
        let ends = EndSignals::listen().map_err(DashboardError::Listener)?;
        let (stop_taking, no_more) = tokio::sync::oneshot::channel::<()>();
        let serve = axum::serve(self.listener, app).with_graceful_shutdown(async move {
            let _ = no_more.await;
        });
        let mut serve = std::pin::pin!(serve.into_future());
        // It does not end before it is told to, unless something is wrong with the listener.
        let failed = tokio::select! {
            served = &mut serve => served.err(),
            () = closing::asked_to_end(&state, ends) => None,
        };
        scheduler_task.abort();
        if let Some(error) = failed {
            closing::close(&state, bots_thread).await;
            return Err(DashboardError::Listener(error));
        }
        let _ = stop_taking.send(());
        let (closed, is_closed) = tokio::sync::oneshot::channel::<()>();
        let close = async {
            closing::close(&state, bots_thread).await;
            let _ = closed.send(());
        };
        // A page that stays open holds its connection open, and nobody has to close it for the dashboard to end.
        let last_answers = async {
            tokio::select! {
                served = &mut serve => served.map_err(DashboardError::Listener),
                () = async {
                    let _ = is_closed.await;
                    tokio::time::sleep(closing::LAST_ANSWERS).await;
                } => Ok(()),
            }
        };
        tokio::join!(close, last_answers).1
    }

    /// Bound loopback address, useful to local hosts embedding this service.
    pub fn local_addr(&self) -> Result<SocketAddr, DashboardError> {
        self.listener.local_addr().map_err(DashboardError::Listener)
    }
}
