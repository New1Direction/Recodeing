//! Tests of the dashboard server as a whole, by subject, and what they share: a state to test with, its folders
//! and a server on a free port.

mod appearance;
mod climb;
mod commands;
mod field;
mod files;
mod home_folder;
mod models;
mod page_files;
mod parity;
mod permissions;
mod request_auth;
mod session_socket;
mod takes;
mod workspaces;

use crate::project_switch::RoutingSelectionState;
use crate::routes::router;
use crate::shared::{ThemeSelection, default_agent_run_semaphore, default_http_client};
use crate::{
    DashboardConfig, SessionIntro, Shared, automations_api, changes_api, chatgpt_api,
    claude_agent_api, cli_api, cloud_auth, debugger_api, field_api, gemini_agent_api,
    permissions_api, sandbox_api, session, swarm_runtime, trace_vault_api, uphill_run,
    wallpaper_api, worktree_api,
};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use tokio::net::TcpListener;
use tokio::sync::Notify;

pub(crate) fn test_state(mode: &str, db_path: Option<PathBuf>) -> Arc<Shared> {
    let live_manager = if mode == "live" {
        Some(Arc::new(session::LiveSessionManager::new(
            Some("anthropic".into()),
            Some("claude-sonnet-5-5".into()),
            None,
            None,
        )))
    } else {
        None
    };
    Arc::new(Shared {
        host: "127.0.0.1:1234".into(),
        origin: "http://127.0.0.1:1234".into(),
        cloud_access: cloud_auth::CloudAccess::for_tests_with_labs_on(),
        token: "secret".into(),
        protocol: "recode-v1.secret".into(),
        config: DashboardConfig {
            executable: PathBuf::new(),
            project: PathBuf::from("/tmp/project"),
            child_args: vec![],
            intro: SessionIntro {
                mode: mode.into(),
                provider: Some("anthropic".into()),
                model: Some("claude-sonnet-5-5".into()),
                gate: "ask".into(),
                booth: "required".into(),
                editor: None,
            },
            db_path,
            available_models: vec![],
            port: 0,
            exit_after_session: false,
            initial_theme: None,
            initial_font: None,
            initial_subagent_provider: None,
            initial_subagent_model: None,
            ui_dir: None,
            pressings_origin: None,
        },
        active_client: AtomicBool::new(false),
        session_done: Notify::new(),
        live_manager,
        theme_state: std::sync::Mutex::new(ThemeSelection {
            theme_id: "prism".into(),
            font_override: None,
        }),
        effort: std::sync::Mutex::new("default".into()),
        routing_state: std::sync::Mutex::new(RoutingSelectionState {
            provider: Some("anthropic".into()),
            model: Some("claude-sonnet-5-5".into()),
            ..Default::default()
        }),
        last_route: std::sync::Mutex::new(None),
        files_gate: changes_api::FilesGate::default(),
        debugger: debugger_api::Debugger::default(),
        permission_state: std::sync::Mutex::new(permissions_api::PermissionState::at_start(
            "ask", "required",
        )),
        cli_manager: Arc::new(cli_api::CliManager::default()),
        field_manager: Arc::new(field_api::FieldManager::default()),
        project_dir: std::sync::RwLock::new(PathBuf::from("/tmp/project")),
        sandbox_manager: Arc::new(sandbox_api::SandboxManager::default()),
        worktree_manager: Arc::new(worktree_api::WorktreeManager::default()),
        labs: crate::labs::Kept::new(None, std::path::Path::new("recode"), Arc::default()),
        provider_detector: Arc::default(),
        swarm_manager: Arc::new(swarm_runtime::SwarmManager::default()),
        automation_manager: Arc::new(automations_api::AutomationManager::default()),
        wallpaper_manager: Arc::new(wallpaper_api::WallpaperManager::default()),
        uphill_runs: uphill_run::UphillRuns::default(),
        dirs_override: None,
        home_override: None,
        chatgpt: Arc::new(chatgpt_api::ChatGptManager::default()),
        claude_agent: Arc::new(claude_agent_api::ClaudeAgentManager::default()),
        gemini_agent: Arc::new(gemini_agent_api::GeminiAgentManager::default()),
        codex: || None,
        // Off, also for a live state: no test may reach a provider. One that asks turns it on.
        model_lists: crate::model_lists_api::ModelLists::for_mode("test"),
        trace_vault: Arc::new(trace_vault_api::TraceVaultManager::default()),
        agent_run_semaphore: default_agent_run_semaphore(),
        http_client: default_http_client(),
        bots: None,
    })
}

/// The demo state has no CLI. Commands need the native jail launcher even when the
/// dashboard is exercised through its in-process HTTP server.
pub(crate) fn automation_state(project: &std::path::Path, root: &std::path::Path) -> Shared {
    let mut state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    state.config.project = project.to_owned();
    state.config.executable = worktree_api::verify::launcher().expect("build the native launcher");
    state.project_dir = std::sync::RwLock::new(project.to_owned());
    state.dirs_override = Some(temp_dirs(&root.join("recode-home")));
    state
}

pub(crate) fn temp_dirs(root: &std::path::Path) -> recode_core::paths::Dirs {
    recode_core::paths::Dirs {
        home: root.to_path_buf(),
        config: root.join("config"),
        data: root.join("data"),
        cache: root.join("cache"),
    }
}

/// As if the person had signed in with ChatGPT in this dashboard, for an hour.
pub(crate) fn sign_in_to_chatgpt(dirs: &recode_core::paths::Dirs) {
    use recode_llm::chatgpt::{AuthRecord, AuthStore, TokenSet};
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let tokens = TokenSet {
        access_token: "access-for-tests".into(),
        refresh_token: "refresh-for-tests".into(),
        scope: "openid offline_access chatgpt.tokens.use.direct".into(),
        subject: "user-1".into(),
        email: None,
        expires_at: now.as_secs() + 3600,
        earliest_refresh_at: None,
        saved_at: now.as_secs(),
    };
    let record = AuthRecord {
        format: String::new(),
        host_id: Some("urn:uuid:00000000-0000-4000-8000-000000000000".into()),
        client_id: Some("oaiapp_test".into()),
        tokens: Some(tokens),
    };
    let store = AuthStore::new(dirs.chatgpt_auth_file());
    store.save(&record).unwrap();
}

pub(crate) async fn spawn_test_server(
    state: Shared,
) -> (String, String, tokio::task::JoinHandle<()>) {
    let (_, origin, handle) = serve_test_state(state).await;
    (origin, "secret".into(), handle)
}

/// The same for a test that looks into the dashboard while it runs.
pub(crate) async fn serve_test_state(
    mut state: Shared,
) -> (Arc<Shared>, String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let host = format!("127.0.0.1:{}", addr.port());
    let origin = format!("http://{host}");
    state.host = host;
    state.origin = origin.clone();
    let state = Arc::new(state);
    let app = router(state.clone());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (state, origin, handle)
}
