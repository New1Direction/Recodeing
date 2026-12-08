//! A loopback-only browser client for local `recode-line@v1` sessions.
//!
//! This is not a remote control service or a sandbox. See `docs/DASHBOARD.md` for its limits.

mod appearance_assets;
mod arena_api;
mod atomic_file;
mod attachment_read;
mod automations_api;
mod bots_api;
mod bots_assets;
mod bots_config_api;
mod changes_api;
mod chatgpt_api;
mod claude_agent_api;
mod cli_api;
mod field_api;
mod files_api;
mod gemini_agent_api;
pub mod live_ui;
mod live_ui_css;
mod materials_api;
mod memory_api;
mod permissions_api;
mod pressings_api;
mod project_fs;
mod project_settings;
mod protein_api;
mod providers_api;
mod rl_api;
mod router_api;
mod sandbox_api;
mod session;
mod stop_reason;
mod store_api;
mod swarm_api;
mod swarm_assets;
mod swarm_runtime;
mod toolbox_api;
mod toolbox_run;
mod toolbox_trust;
mod trace_vault_api;
mod uphill_api;
mod uphill_run;
mod uphill_target;
mod wallpaper_api;
mod workspace_api;
mod worktree_api;

use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use recode_core::Coded;
use recode_line::{InBlock, InMessage};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    sync::Notify,
};

pub(crate) const MAX_INPUT_LINE: usize = 16 * 1024;
pub(crate) const MAX_INPUT_TOTAL: usize = 256 * 1024;
pub(crate) const MAX_OUTPUT_LINE: usize = 1024 * 1024;
pub(crate) const CUT_LINE: &[u8] = b"{\"type\":\"cut\"}\n";
pub(crate) const INPUT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
pub(crate) const SOCKET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// A page file built into the binary, named by its path under `ui/` so live UI can read the same
/// file from disk instead.
macro_rules! ui_asset {
    ($file:literal) => {
        CachedAsset::new($file, include_bytes!(concat!("../ui/", $file)))
    };
}

static HTML_ASSET: CachedAsset = ui_asset!("index.html");
static CSS_ASSET: CachedAsset = ui_asset!("dashboard.css");
static JS_ASSET: CachedAsset = ui_asset!("dashboard.js");
static BACKDROP_JS_ASSET: CachedAsset = ui_asset!("backdrop.js");
static WALLPAPER_JS_ASSET: CachedAsset = ui_asset!("wallpaper.js");
static WALLPAPER_SCENES_JS_ASSET: CachedAsset = ui_asset!("wallpaper-scenes.js");
static MATERIAL_CSS_ASSET: CachedAsset = ui_asset!("material.css");
static MATERIAL_SCHEMA_JS_ASSET: CachedAsset = ui_asset!("material-schema.js");
static MATERIAL_RENDER_JS_ASSET: CachedAsset = ui_asset!("material-render.js");
static MATERIAL_STUDIO_JS_ASSET: CachedAsset = ui_asset!("material-studio.js");
static MODELS_PANEL_CSS_ASSET: CachedAsset = ui_asset!("models-panel.css");
static MODELS_PANEL_JS_ASSET: CachedAsset = ui_asset!("models-panel.js");
static COMMANDS_JS_ASSET: CachedAsset = ui_asset!("commands.js");
static WEBMCP_JS_ASSET: CachedAsset = ui_asset!("webmcp.js");
static FIELD_JS_ASSET: CachedAsset = ui_asset!("field.js");
static RL_JS_ASSET: CachedAsset = ui_asset!("rl.js");
static WEBGPU_JS_ASSET: CachedAsset = ui_asset!("webgpu.js");
static BROWSER_LINUX_JS_ASSET: CachedAsset = ui_asset!("browser_linux.js");
static BROWSER_OS_JS_ASSET: CachedAsset = ui_asset!("browser_os.js");
static WASM_JS_ASSET: CachedAsset = ui_asset!("wasm/recode_wasm.js");
static WASM_BG_ASSET: CachedAsset = ui_asset!("wasm/recode_wasm_bg.wasm");
static MANIFEST_ASSET: CachedAsset = ui_asset!("manifest.webmanifest");
static ORB_PNG_ASSET: CachedAsset = ui_asset!("orb.png");
static SPACE_GROTESK_FONT_ASSET: CachedAsset = ui_asset!("space-grotesk.woff2");
static RECEIPT_JS_ASSET: CachedAsset = ui_asset!("receipt.js");
static CHAT_ACTIVITY_JS_ASSET: CachedAsset = ui_asset!("chat-activity.js");
static CHAT_IMAGES_JS_ASSET: CachedAsset = ui_asset!("chat-images.js");
static CHAN_JS_ASSET: CachedAsset = ui_asset!("recodeing-chan.js");
static CHAN_CSS_ASSET: CachedAsset = ui_asset!("recodeing-chan.css");
static CHAN_HTML_ASSET: CachedAsset = ui_asset!("recodeing-chan.html");

struct CachedAsset {
    /// The file's path under `ui/`, which live UI reads from its folder instead of `raw`.
    path: &'static str,
    raw: &'static [u8],
    gz: std::sync::OnceLock<Vec<u8>>,
    etag: std::sync::OnceLock<String>,
}

impl CachedAsset {
    const fn new(path: &'static str, raw: &'static [u8]) -> Self {
        Self {
            path,
            raw,
            gz: std::sync::OnceLock::new(),
            etag: std::sync::OnceLock::new(),
        }
    }

    fn etag(&self) -> &str {
        self.etag
            .get_or_init(|| {
                use sha2::Digest;
                let digest = sha2::Sha256::digest(self.raw);
                format!("\"{}\"", &hex::encode(digest)[..16])
            })
            .as_str()
    }

    fn gzipped(&self) -> &[u8] {
        self.gz.get_or_init(|| {
            let mut encoder = flate2::write::GzEncoder::new(
                Vec::with_capacity(self.raw.len() / 3),
                flate2::Compression::default(),
            );
            if std::io::Write::write_all(&mut encoder, self.raw).is_err() {
                return Vec::new();
            }
            encoder.finish().unwrap_or_default()
        })
    }
}

/// A selectable provider and model pair exposed to live dashboards.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    /// Provider name (e.g. `anthropic`, `openai`, `openrouter`, `local`).
    pub provider: String,
    /// Model identifier passed via `--model`.
    pub model: String,
    /// Human-readable display label.
    pub label: String,
}

/// Startup settings selected by the local operator, not by the browser.
pub struct DashboardConfig {
    /// The `recode` binary to run.
    pub executable: PathBuf,
    /// The project directory used by the agent.
    pub project: PathBuf,
    /// Fixed arguments for the child process.
    pub child_args: Vec<OsString>,
    /// Display information supplied by the local launcher, not verified provider status.
    pub intro: SessionIntro,
    /// Optional path to the persistent SQLite store (`recode.db`) in live mode.
    pub db_path: Option<PathBuf>,
    /// Selectable model options in live mode.
    pub available_models: Vec<ModelOption>,
    /// Port on 127.0.0.1, or zero for an available port.
    pub port: u16,
    /// Stop listening after the one permitted session ends.
    pub exit_after_session: bool,
    /// Optional initial theme id from settings.
    pub initial_theme: Option<String>,
    /// Optional initial font preset override from settings.
    pub initial_font: Option<String>,
    /// Optional initial sub-agent provider from settings.
    pub initial_subagent_provider: Option<String>,
    /// Optional initial sub-agent model from settings.
    pub initial_subagent_model: Option<String>,
    /// Live UI: the folder page files are read from on every request instead of the built-in
    /// copies, from `RECODE_UI_DIR` and checked by [`live_ui::ui_dir_from_env`]. `None` serves
    /// the built-in files.
    pub ui_dir: Option<PathBuf>,
    /// The Pressings gallery's origin, `http://127.0.0.1:<port>`, when `recode press serve` is
    /// running. The dashboard may frame it, and its Pressings view shows it.
    pub pressings_origin: Option<String>,
}

/// The locally selected model settings and optional editor selection.
#[derive(Clone, Debug)]
pub struct SessionIntro {
    /// `live`, `mock`, or the self-contained `demo`.
    pub mode: String,
    /// Selected provider, if a real provider is configured.
    pub provider: Option<String>,
    /// Selected model; this does not verify that the provider offers it.
    pub model: Option<String>,
    /// Permission mode chosen by the launcher.
    pub gate: String,
    /// Command sandbox policy chosen by the launcher.
    pub booth: String,
    /// An explicitly selected editor excerpt, not sent to the model automatically.
    pub editor: Option<EditorSelection>,
}

/// A bounded editor excerpt held in memory for review before use.
#[derive(Clone, Debug)]
pub struct EditorSelection {
    /// Project-relative source path.
    pub path: String,
    /// The selected text, potentially redacted.
    pub text: String,
    /// First selected line, one-based.
    pub first_line: u32,
    /// Last selected line, one-based.
    pub last_line: u32,
    /// Whether the editor had unsaved changes.
    pub unsaved: bool,
    /// Whether the launcher removed recognized credential material.
    pub redacted: bool,
}

/// Errors starting or serving the local dashboard.
#[derive(Debug, thiserror::Error)]
pub enum DashboardError {
    /// The operating system could not supply a session secret.
    #[error("could not create a dashboard access secret")]
    Random,
    /// The local listener could not be started or served.
    #[error("dashboard listener failed: {0}")]
    Listener(#[source] std::io::Error),
    /// Bots could not start (set `RECODE_BOTS=0` to disable them).
    #[error("bots could not start: {0}")]
    Bots(String),
}

impl Coded for DashboardError {
    fn code(&self) -> &'static str {
        match self {
            Self::Random => "dashboard_random_unavailable",
            Self::Listener(_) => "dashboard_listener_failed",
            Self::Bots(_) => "dashboard_bots_failed",
        }
    }
}

pub(crate) struct ThemeSelection {
    pub(crate) theme_id: String,
    pub(crate) font_override: Option<String>,
}

pub(crate) struct RoutingSelectionState {
    pub(crate) provider: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) subagent_provider: Option<String>,
    pub(crate) subagent_model: Option<String>,
}

pub(crate) struct Shared {
    pub(crate) host: String,
    pub(crate) origin: String,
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
    pub(crate) checkpoints: std::sync::Mutex<Vec<changes_api::CheckpointEntry>>,
    pub(crate) permission_state: std::sync::Mutex<permissions_api::PermissionState>,
    pub(crate) cli_manager: Arc<cli_api::CliManager>,
    pub(crate) field_manager: Arc<field_api::FieldManager>,
    pub(crate) protein_manager: Arc<protein_api::ProteinManager>,
    pub(crate) rl_manager: Arc<rl_api::RlManager>,
    pub(crate) project_dir: std::sync::RwLock<PathBuf>,
    pub(crate) sandbox_manager: Arc<sandbox_api::SandboxManager>,
    pub(crate) worktree_manager: Arc<worktree_api::WorktreeManager>,
    pub(crate) swarm_manager: Arc<swarm_runtime::SwarmManager>,
    pub(crate) automation_manager: Arc<automations_api::AutomationManager>,
    pub(crate) wallpaper_manager: Arc<wallpaper_api::WallpaperManager>,
    pub(crate) dirs_override: Option<recode_core::paths::Dirs>,
    pub(crate) chatgpt: Arc<chatgpt_api::ChatGptManager>,
    pub(crate) claude_agent: Arc<claude_agent_api::ClaudeAgentManager>,
    pub(crate) gemini_agent: Arc<gemini_agent_api::GeminiAgentManager>,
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

    pub(crate) fn current_project(&self) -> PathBuf {
        self.project_dir
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| self.config.project.clone())
    }
}

/// A bound dashboard, before its serving loop begins.
pub struct Dashboard {
    listener: TcpListener,
    state: Arc<Shared>,
    token: String,
}

impl Dashboard {
    /// Bind only to IPv4 loopback and create a fresh, unpredictable single-session secret.
    pub async fn bind(config: DashboardConfig) -> Result<Self, DashboardError> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, config.port))
            .await
            .map_err(DashboardError::Listener)?;
        let address = listener.local_addr().map_err(DashboardError::Listener)?;
        let mut secret = [0_u8; 32];
        getrandom::fill(&mut secret).map_err(|_| DashboardError::Random)?;
        let token = hex::encode(secret);
        let host = format!("127.0.0.1:{}", address.port());
        let live_manager = if config.intro.mode == "live" {
            Some(Arc::new(session::LiveSessionManager::new(
                config.intro.provider.clone(),
                config.intro.model.clone(),
                config.initial_subagent_provider.clone(),
                config.initial_subagent_model.clone(),
            )))
        } else {
            None
        };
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
        let routing_state = RoutingSelectionState {
            provider: config.intro.provider.clone(),
            model: config.intro.model.clone(),
            subagent_provider: config.initial_subagent_provider.clone(),
            subagent_model: config.initial_subagent_model.clone(),
        };
        let initial_project = config.project.clone();
        let initial_perm = permissions_api::PermissionState::from_intro_gate(&config.intro.gate);
        let live_session = config.intro.mode == "live";
        let bots = bots_api::BotsRuntime::from_env(
            recode_core::paths::Dirs::from_env().ok().map(|d| d.data),
            config.executable.clone(),
            live_session,
        )
        .map_err(DashboardError::Bots)?;
        let state = Arc::new(Shared {
            origin: format!("http://{host}"),
            host,
            protocol: format!("recode-v1.{token}"),
            token: token.clone(),
            config,
            active_client: AtomicBool::new(false),
            session_done: Notify::new(),
            live_manager,
            theme_state: std::sync::Mutex::new(ThemeSelection {
                theme_id: initial_theme,
                font_override: initial_font,
            }),
            routing_state: std::sync::Mutex::new(routing_state),
            effort: std::sync::Mutex::new("medium".to_string()),
            last_route: std::sync::Mutex::new(None),
            checkpoints: std::sync::Mutex::new(Vec::new()),
            permission_state: std::sync::Mutex::new(initial_perm),
            cli_manager: Arc::new(cli_api::CliManager::default()),
            field_manager: Arc::new(field_api::FieldManager::default()),
            protein_manager: Arc::new(protein_api::ProteinManager::new()),
            rl_manager: Arc::new(rl_api::RlManager::default()),
            project_dir: std::sync::RwLock::new(initial_project),
            sandbox_manager: Arc::new(sandbox_api::SandboxManager::default()),
            worktree_manager: Arc::new(worktree_api::WorktreeManager::default()),
            swarm_manager: Arc::new(swarm_runtime::SwarmManager::default()),
            automation_manager: Arc::new(automations_api::AutomationManager::default()),
            wallpaper_manager: Arc::new(wallpaper_api::WallpaperManager::default()),
            uphill_runs: uphill_run::UphillRuns::default(),
            dirs_override: None,
            chatgpt: Arc::new(chatgpt_api::ChatGptManager::default()),
            claude_agent: Arc::new(claude_agent_api::ClaudeAgentManager::default()),
            gemini_agent: Arc::new(gemini_agent_api::GeminiAgentManager::default()),
            trace_vault: Arc::new(trace_vault_api::TraceVaultManager::default()),
            agent_run_semaphore: default_agent_run_semaphore(),
            http_client: default_http_client(),
            bots,
        });
        Ok(Self {
            listener,
            state,
            token,
        })
    }

    /// The private link. The fragment is kept out of ordinary HTTP requests.
    pub fn url(&self) -> String {
        format!("{}/#{}", self.state.origin, self.token)
    }

    /// Serve until interrupted.
    pub async fn serve(self) -> Result<(), DashboardError> {
        let state = self.state;
        let shutdown_state = state.clone();
        let sched_state = state.clone();
        let scheduler_task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                automations_api::tick_due_automations(&sched_state).await;
                trace_vault_api::tick_due_export(&sched_state).await;
            }
        });
        let bots_thread = match state.bots.as_ref() {
            Some(bots) => Some(bots.spawn_controller().map_err(DashboardError::Listener)?),
            None => None,
        };
        let app = router(state.clone());
        let serve_res = axum::serve(self.listener, app)
            .with_graceful_shutdown(async move {
                if shutdown_state.config.exit_after_session && shutdown_state.live_manager.is_none()
                {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {},
                        _ = shutdown_state.session_done.notified() => {},
                    }
                } else {
                    let _ = tokio::signal::ctrl_c().await;
                }
                if let Some(manager) = shutdown_state.live_manager.as_ref() {
                    manager.shutdown_graceful().await;
                }
                shutdown_state.worktree_manager.cancel_all();
                shutdown_state.swarm_manager.cancel_all();
                shutdown_state.cli_manager.stop().await;
                shutdown_state.field_manager.stop().await;
                shutdown_state.rl_manager.stop_worker();
                let sb = shutdown_state.sandbox_manager.clone();
                let _ = tokio::task::spawn_blocking(move || sb.stop()).await;
            })
            .await
            .map_err(DashboardError::Listener);
        scheduler_task.abort();
        if let (Some(bots), Some(thread)) = (state.bots.as_ref(), bots_thread) {
            bots.stop();
            let _joined = tokio::task::spawn_blocking(move || thread.join()).await;
        }
        serve_res
    }

    /// Bound loopback address, useful to local hosts embedding this service.
    pub fn local_addr(&self) -> Result<SocketAddr, DashboardError> {
        self.listener.local_addr().map_err(DashboardError::Listener)
    }
}

fn router(state: Arc<Shared>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/dashboard.css", get(css))
        .route("/dashboard.js", get(js))
        .route("/backdrop.js", get(backdrop_js))
        .route("/wallpaper.js", get(wallpaper_js))
        .route("/wallpaper-scenes.js", get(wallpaper_scenes_js))
        .route("/material.css", get(material_css))
        .route("/material-schema.js", get(material_schema_js))
        .route("/material-render.js", get(material_render_js))
        .route("/material-studio.js", get(material_studio_js))
        .route("/appearance-schema.js", get(appearance_assets::schema_js))
        .route("/appearance-render.js", get(appearance_assets::render_js))
        .route(
            "/appearance-sections.js",
            get(appearance_assets::sections_js),
        )
        .route("/appearance-gallery.js", get(appearance_assets::gallery_js))
        .route(
            "/appearance-hover-panel.js",
            get(appearance_assets::hover_panel_js),
        )
        .route("/appearance-presets.js", get(appearance_assets::presets_js))
        .route("/appearance.css", get(appearance_assets::appearance_css))
        .route("/appearance-panel.css", get(appearance_assets::panel_css))
        .route(
            "/appearance-presets.css",
            get(appearance_assets::presets_css),
        )
        .route("/hover.css", get(appearance_assets::hover_css))
        .route("/snow.js", get(appearance_assets::snow_js))
        .route("/snow.css", get(appearance_assets::snow_css))
        .route("/pick-css.js", get(appearance_assets::pick_css_js))
        .route("/pick.js", get(appearance_assets::pick_js))
        .route("/pick.css", get(appearance_assets::pick_css))
        .route("/climb.js", get(appearance_assets::climb_js))
        .route("/pressings-view.js", get(pressings_api::view_js))
        .route("/climb.css", get(appearance_assets::climb_css))
        .route("/api/live-ui/css", post(live_ui_css::post_css_edit))
        .route("/api/uphill", get(uphill_api::get_status))
        .route(
            "/api/uphill/run",
            get(uphill_api::get_run).post(uphill_api::post_run),
        )
        .route("/api/uphill/stop", post(uphill_api::post_stop))
        .route("/api/uphill/target", post(uphill_api::post_target))
        .route(
            "/wallpaper-stills.js",
            get(appearance_assets::wallpaper_stills_js),
        )
        .route("/models-panel.css", get(models_panel_css))
        .route("/models-panel.js", get(models_panel_js))
        .route("/bots.js", get(bots_assets::bots_js))
        .route("/bots-panels.js", get(bots_assets::bots_panels_js))
        .route("/bots-settings.js", get(bots_assets::bots_settings_js))
        .route("/bots.css", get(bots_assets::bots_css))
        .route("/swarms.js", get(swarm_assets::swarms_js))
        .route("/swarms.css", get(swarm_assets::swarms_css))
        .route(
            "/api/appearance/materials",
            get(materials_api::get_materials)
                .post(materials_api::save_materials)
                .delete(materials_api::delete_materials),
        )
        .route("/wallpaper/t/{ticket}", get(wallpaper_api::serve_ticket))
        .route("/api/wallpapers", get(wallpaper_api::list_wallpapers))
        .route(
            "/api/wallpapers/upload",
            post(wallpaper_api::upload_wallpaper).layer(axum::extract::DefaultBodyLimit::max(
                wallpaper_api::MAX_WALLPAPER_BYTES,
            )),
        )
        .route(
            "/api/wallpapers/selection",
            post(wallpaper_api::save_selection),
        )
        .route(
            "/api/wallpapers/{name}/ticket",
            post(wallpaper_api::create_ticket),
        )
        .route(
            "/api/wallpapers/{name}",
            delete(wallpaper_api::delete_wallpaper),
        )
        .route("/commands.js", get(commands_js))
        .route("/webmcp.js", get(webmcp_js))
        .route("/field.js", get(field_js))
        .route("/rl.js", get(rl_js))
        .route("/webgpu.js", get(webgpu_js))
        .route("/browser_linux.js", get(browser_linux_js))
        .route("/browser_os.js", get(browser_os_js))
        .route("/wasm/recode_wasm.js", get(wasm_js))
        .route("/wasm/recode_wasm_bg.wasm", get(wasm_bg))
        .route("/manifest.webmanifest", get(manifest_json))
        .route("/orb.png", get(orb_png))
        .route("/space-grotesk.woff2", get(space_grotesk_font))
        .route("/receipt.js", get(receipt_js))
        .route("/chat-activity.js", get(chat_activity_js))
        .route("/chat-images.js", get(chat_images_js))
        .route("/recodeing-chan.js", get(chan_js))
        .route("/recodeing-chan.css", get(chan_css))
        .route("/recodeing-chan.html", get(chan_html))
        .route("/favicon.ico", get(favicon))
        .route("/session", get(upgrade))
        .route("/api/auth", get(get_auth).post(post_auth))
        .route("/api/takes", get(store_api::list_takes))
        .route("/api/takes/new", post(store_api::new_take))
        .route("/api/takes/{id}", get(store_api::get_take))
        .route("/api/takes/{id}/resume", post(store_api::resume_take))
        .route("/api/takes/fork", post(store_api::fork_take))
        .route("/api/model", post(store_api::switch_model))
        .route("/api/orchestrator", post(store_api::switch_orchestrator))
        .route("/api/agents/oracle", post(toolbox_api::run_oracle))
        .route("/api/agents/librarian", post(toolbox_api::run_librarian))
        .route("/api/toolbox", get(toolbox_api::get_toolbox))
        .route("/api/toolbox/run", post(toolbox_api::run_toolbox_tool))
        .route(
            "/api/toolbox/create-starter",
            post(toolbox_api::create_starter),
        )
        .route("/api/shell/exec", post(toolbox_api::exec_inline_shell))
        .route("/api/attachments", post(toolbox_api::save_attachment))
        .route(
            "/api/attachments/{name}",
            get(attachment_read::get_attachment),
        )
        .route(
            "/api/threads",
            get(worktree_api::list_threads).post(worktree_api::create_thread),
        )
        .route(
            "/api/threads/batch",
            post(worktree_api::create_batch_threads),
        )
        .route(
            "/api/threads/{id}/verify",
            post(worktree_api::verify_thread),
        )
        .route("/api/threads/{id}/merge", post(worktree_api::merge_thread))
        .route(
            "/api/threads/{id}/reject",
            post(worktree_api::reject_thread),
        )
        .route(
            "/api/threads/{id}/cancel",
            post(worktree_api::cancel_thread),
        )
        .route("/api/threads/{id}/diff", get(worktree_api::get_thread_diff))
        .route("/api/threads/{id}/pr", post(worktree_api::create_thread_pr))
        .route("/api/threads/{id}", delete(worktree_api::delete_thread))
        .route(
            "/api/automations",
            get(automations_api::list_automations).post(automations_api::save_automation),
        )
        .route(
            "/api/automations/{id}/run",
            post(automations_api::run_automation_now),
        )
        .route(
            "/api/automations/runs/{run_id}/read",
            post(automations_api::mark_run_read),
        )
        .route(
            "/api/automations/{id}",
            delete(automations_api::delete_automation),
        )
        .route(
            "/api/orchestrator/config",
            get(router_api::get_orchestrator_config).post(router_api::set_orchestrator_config),
        )
        .route("/api/orchestrator/route", post(router_api::route_prompt))
        .route("/api/providers", get(providers_api::get_providers))
        .route(
            "/api/providers/connect",
            post(providers_api::connect_provider),
        )
        .route("/api/providers/chatgpt/start", post(chatgpt_api::start))
        .route("/api/providers/chatgpt/status", get(chatgpt_api::status))
        .route("/api/providers/chatgpt/cancel", post(chatgpt_api::cancel))
        .route(
            "/api/providers/claude-agent/status",
            get(claude_agent_api::status),
        )
        .route(
            "/api/providers/claude-agent/connect",
            post(claude_agent_api::connect),
        )
        .route(
            "/api/providers/gemini-agent/status",
            get(gemini_agent_api::status),
        )
        .route(
            "/api/providers/gemini-agent/connect",
            post(gemini_agent_api::connect),
        )
        .route(
            "/api/models/custom",
            post(providers_api::manage_custom_model),
        )
        .route(
            "/api/orchestrator/models",
            post(providers_api::set_orchestrator_models),
        )
        .route("/api/themes", get(store_api::get_themes))
        .route("/api/theme", post(store_api::set_theme))
        .route("/api/sandbox", get(sandbox_api::get_status))
        .route("/api/sandbox/start", post(sandbox_api::start_sandbox))
        .route("/api/sandbox/exec", post(sandbox_api::exec_sandbox))
        .route("/api/sandbox/stop", post(sandbox_api::stop_sandbox))
        .route("/api/changes", get(changes_api::get_changes))
        .route(
            "/api/changes/checkpoint",
            post(changes_api::create_checkpoint),
        )
        .route("/api/changes/revert-file", post(changes_api::revert_file))
        .route("/api/changes/revert-hunk", post(changes_api::revert_hunk))
        .route("/api/changes/rewind", post(changes_api::rewind_checkpoint))
        .route("/api/changes/commit", post(changes_api::commit_changes))
        .route("/api/changes/push", post(changes_api::push_changes))
        .route("/api/changes/review", post(changes_api::review_changes))
        .route("/api/changes/pr-status", get(changes_api::get_pr_status))
        .route("/api/changes/pr-create", post(changes_api::create_pr))
        .route("/api/changes/ci-logs", post(changes_api::get_ci_logs))
        .route("/api/files", get(files_api::list_files))
        .route("/api/files/read", post(files_api::read_file))
        .route("/api/pressings/session", post(pressings_api::session))
        .route("/api/files/write", post(files_api::write_file))
        .route("/api/files/delete", post(files_api::delete_file))
        .route("/api/files/rename", post(files_api::rename_file))
        .route("/api/files/search", post(files_api::search_files))
        .route("/api/graph", get(files_api::get_graph))
        .route("/api/workspaces", get(workspace_api::get_workspaces))
        .route(
            "/api/workspaces/switch",
            post(workspace_api::switch_workspace),
        )
        .route("/api/dogu/toggle", post(workspace_api::toggle_dogu))
        .route(
            "/api/learn/suggestions",
            get(arena_api::get_learn_suggestions),
        )
        .route("/api/learn/apply", post(arena_api::apply_learn_rules))
        .route("/api/arena/run", post(arena_api::run_arena))
        .route(
            "/api/permissions",
            get(permissions_api::get_permissions).post(permissions_api::set_permissions),
        )
        .route(
            "/api/gate/config",
            get(permissions_api::get_gate_config).post(permissions_api::set_gate_config),
        )
        .route("/api/traces/vault", get(trace_vault_api::get_vault_status))
        .route(
            "/api/traces/vault/config",
            post(trace_vault_api::update_vault_config),
        )
        .route(
            "/api/traces/vault/export",
            post(trace_vault_api::export_now),
        )
        .route(
            "/api/traces/vault/download/{filename}",
            get(trace_vault_api::download_bundle),
        )
        .route("/api/memory/status", get(memory_api::get_memory_status))
        .route("/api/memory/backfill", post(memory_api::backfill_memory))
        .route(
            "/api/memory/search",
            post(memory_api::search_memory_endpoint),
        )
        .route("/api/cli/status", get(cli_api::get_status))
        .route("/api/cli/run", post(cli_api::run_cli))
        .route("/api/cli/input", post(cli_api::send_cli_input))
        .route("/api/cli/stop", post(cli_api::stop_cli))
        .route("/api/cli/clear", post(cli_api::clear_cli))
        .route("/api/field/status", get(field_api::get_status))
        .route("/api/field/start", post(field_api::start_browser))
        .route("/api/field/stop", post(field_api::stop_browser))
        .route("/api/field/navigate", post(field_api::navigate_browser))
        .route("/api/field/action", post(field_api::perform_action))
        .route(
            "/api/field/tabs",
            get(field_api::list_tabs).post(field_api::manage_tabs),
        )
        .route("/api/field/policy", post(field_api::set_origin_policy))
        .route("/api/field/webmcp", get(field_api::get_webmcp))
        .route("/api/field/webmcp/call", post(field_api::call_webmcp))
        .route(
            "/api/field/memory",
            get(field_api::get_memory).post(field_api::save_memory),
        )
        .route(
            "/api/field/routines",
            get(field_api::get_routines).post(field_api::save_routine),
        )
        .route(
            "/api/field/routines/delete",
            post(field_api::delete_routine),
        )
        .route("/api/field/routines/run", post(field_api::run_routine))
        .route("/api/protein/state", get(protein_api::get_state))
        .route("/api/protein/sweep", post(protein_api::run_sweep))
        .route(
            "/api/protein/observe",
            post(protein_api::record_observation),
        )
        .route("/api/protein/apply", post(protein_api::apply_trial))
        .route("/api/protein/reset", post(protein_api::reset_trials))
        .route("/api/rl/status", get(rl_api::get_status))
        .route("/api/rl/start", post(rl_api::start_training))
        .route("/api/rl/control", post(rl_api::control))
        .route("/api/rl/step", post(rl_api::manual_step))
        .route("/api/rl/export-c", post(rl_api::export_c))
        .route("/api/rl/autotune", post(rl_api::autotune))
        .route("/api/bots/status", get(bots_api::status))
        .route("/api/bots", get(bots_api::list).post(bots_api::create))
        .route("/api/bots/inbox", get(bots_api::list_inbox))
        .route("/api/bots/inbox/{item}/answer", post(bots_api::answer))
        .route(
            "/api/bots/webhook/{trigger}",
            post(bots_config_api::webhook),
        )
        .route(
            "/api/bots/{id}",
            get(bots_api::get_bot).post(bots_api::update),
        )
        .route(
            "/api/bots/{id}/events",
            get(bots_api::list_events).post(bots_api::send_message),
        )
        .route("/api/bots/{id}/work", get(bots_api::work))
        .route(
            "/api/bots/{id}/artifacts/{artifact}",
            get(bots_api::artifact),
        )
        .route(
            "/api/bots/{id}/tasks/{task}/cancel",
            post(bots_api::cancel_task),
        )
        .route(
            "/api/bots/{id}/memory",
            get(bots_config_api::list_memory).post(bots_config_api::add_memory),
        )
        .route(
            "/api/bots/{id}/memory/export",
            get(bots_config_api::export_memory),
        )
        .route(
            "/api/bots/{id}/memory/{mem}",
            post(bots_config_api::change_memory),
        )
        .route(
            "/api/bots/{id}/memory/{mem}/sources",
            get(bots_config_api::memory_sources),
        )
        .route(
            "/api/bots/{id}/automation",
            get(bots_config_api::list_automation),
        )
        .route(
            "/api/bots/{id}/schedules",
            post(bots_config_api::add_schedule),
        )
        .route(
            "/api/bots/{id}/schedules/{sched}",
            post(bots_config_api::change_schedule),
        )
        .route(
            "/api/bots/{id}/triggers",
            post(bots_config_api::add_trigger),
        )
        .route(
            "/api/bots/{id}/triggers/{trig}",
            post(bots_config_api::change_trigger),
        )
        .route(
            "/api/swarms",
            get(swarm_api::list_swarms).post(swarm_api::create_swarm),
        )
        .route(
            "/api/swarms/{id}",
            get(swarm_api::get_swarm).delete(swarm_api::delete_swarm),
        )
        .route("/api/swarms/{id}/action", post(swarm_api::swarm_action))
        .route(
            "/api/swarms/{id}/members/{name}/diff",
            get(swarm_api::get_member_diff),
        )
        .route(
            "/api/swarms/{id}/members/{name}/merge",
            post(swarm_api::merge_member),
        )
        .route(
            "/api/swarms/{id}/captures/{cap_id}",
            get(swarm_api::get_capture),
        )
        .with_state(state)
}

pub(crate) fn host_matches(headers: &HeaderMap, state: &Shared) -> bool {
    headers.get(header::HOST).and_then(|v| v.to_str().ok()) == Some(state.host.as_str())
}

fn origin_matches(headers: &HeaderMap, state: &Shared) -> bool {
    headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) == Some(state.origin.as_str())
}

/// Compare two secrets without stopping at the first different byte.
fn secret_eq(candidate: &str, secret: &str) -> bool {
    let (a, b) = (candidate.as_bytes(), secret.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0_u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn has_valid_bearer(headers: &HeaderMap, state: &Shared) -> bool {
    let Some(raw) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    raw.strip_prefix("Bearer ")
        .is_some_and(|candidate| secret_eq(candidate.trim(), &state.token))
}

pub(crate) fn api_authenticated(headers: &HeaderMap, state: &Shared, require_origin: bool) -> bool {
    host_matches(headers, state)
        && (!require_origin || origin_matches(headers, state))
        && has_valid_bearer(headers, state)
}

#[derive(Clone, Copy)]
enum WsAuth {
    /// The first connection, from the private link.
    TokenProtocol,
    /// A reconnect after a page reload. Only a live session can be rejoined.
    ResumeProtocol,
}

/// Subprotocol prefix a reloaded page offers, followed by the session secret.
const RESUME_PROTOCOL_PREFIX: &str = "recode-v1r.";

fn authenticate_ws(headers: &HeaderMap, state: &Shared) -> Option<WsAuth> {
    if !host_matches(headers, state) || !origin_matches(headers, state) {
        return None;
    }
    let protocols = headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())?;
    if protocols
        .split(',')
        .any(|p| secret_eq(p.trim(), &state.protocol))
    {
        return Some(WsAuth::TokenProtocol);
    }
    if state.live_manager.is_some()
        && protocols.split(',').any(|p| {
            p.trim()
                .strip_prefix(RESUME_PROTOCOL_PREFIX)
                .is_some_and(|candidate| secret_eq(candidate, &state.token))
        })
    {
        return Some(WsAuth::ResumeProtocol);
    }
    None
}

#[cfg(test)]
fn authenticated(headers: &HeaderMap, state: &Shared) -> bool {
    authenticate_ws(headers, state).is_some()
}

pub(crate) fn apply_security_headers(response: &mut Response, state: &Shared) {
    let frames = match pressings_api::frame_origin(&state.config) {
        Some(origin) => format!("'self' {origin}"),
        None => "'self'".to_owned(),
    };
    let csp = format!(
        "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; font-src 'self'; connect-src 'self' ws://{}; img-src 'self' data:; media-src 'self'; frame-src {frames}; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        state.host
    );
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if let Ok(value) = csp.parse() {
        headers.insert(header::CONTENT_SECURITY_POLICY, value);
    }
}

pub(crate) fn status_response(state: &Shared, status: StatusCode) -> Response {
    let mut response = status.into_response();
    apply_security_headers(&mut response, state);
    response
}

pub(crate) fn json_response(state: &Shared, status: StatusCode, body: Value) -> Response {
    let mut response = (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        body.to_string(),
    )
        .into_response();
    apply_security_headers(&mut response, state);
    response
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    for raw in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(val) = raw.to_str() else {
            continue;
        };
        for item in val.split(',') {
            let (enc, params) = item
                .split_once(';')
                .map_or((item.trim(), ""), |(e, p)| (e.trim(), p));
            if !enc.eq_ignore_ascii_case("gzip") {
                continue;
            }
            let disabled = params.split(';').any(|param| {
                let Some((k, v)) = param.trim().split_once('=') else {
                    return false;
                };
                k.trim().eq_ignore_ascii_case("q")
                    && v.trim().parse::<f32>().is_ok_and(|q| q <= 0.0)
            });
            if !disabled {
                return true;
            }
        }
    }
    false
}

fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    for raw in headers.get_all(header::IF_NONE_MATCH) {
        let Ok(val) = raw.to_str() else {
            continue;
        };
        for candidate in val.split(',') {
            let tag = candidate.trim().trim_start_matches("W/");
            if tag == "*" || tag == etag {
                return true;
            }
        }
    }
    false
}

fn asset_cached(
    headers: &HeaderMap,
    state: &Shared,
    content_type: &'static str,
    asset: &'static CachedAsset,
) -> Response {
    if !host_matches(headers, state) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(folder) = &state.config.ui_dir {
        return live_asset(state, folder, content_type, asset.path);
    }
    let etag = asset.etag();
    if if_none_match_matches(headers, etag) {
        let mut response = (
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, etag), (header::VARY, "Accept-Encoding")],
        )
            .into_response();
        apply_security_headers(&mut response, state);
        return response;
    }
    let use_gzip = accepts_gzip(headers);
    let gz = if use_gzip { asset.gzipped() } else { &[] };
    let mut response = if use_gzip && !gz.is_empty() && gz.len() < asset.raw.len() {
        (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CONTENT_ENCODING, "gzip"),
                (header::VARY, "Accept-Encoding"),
                (header::ETAG, etag),
            ],
            gz,
        )
            .into_response()
    } else {
        (
            [
                (header::CONTENT_TYPE, content_type),
                (header::VARY, "Accept-Encoding"),
                (header::ETAG, etag),
            ],
            asset.raw,
        )
            .into_response()
    };
    apply_security_headers(&mut response, state);
    response
}

/// A page file read fresh from the live UI folder. A file that cannot be read is an error the page
/// and the log show, never the built-in copy. Like every response, it is sent `no-store`.
fn live_asset(
    state: &Shared,
    folder: &Path,
    content_type: &'static str,
    name: &'static str,
) -> Response {
    let mut response = match live_ui::read(folder, name) {
        Ok(bytes) => ([(header::CONTENT_TYPE, content_type)], bytes).into_response(),
        Err(error) => {
            eprintln!("live UI: {error} ({})", error.code());
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                format!("Live UI: {error} ({})", error.code()),
            )
                .into_response()
        }
    };
    apply_security_headers(&mut response, state);
    response
}

async fn index(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/html; charset=utf-8", &HTML_ASSET)
}
async fn css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/css; charset=utf-8", &CSS_ASSET)
}
async fn js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &JS_ASSET,
    )
}
async fn backdrop_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &BACKDROP_JS_ASSET,
    )
}
async fn material_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/css; charset=utf-8",
        &MATERIAL_CSS_ASSET,
    )
}
async fn models_panel_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/css; charset=utf-8",
        &MODELS_PANEL_CSS_ASSET,
    )
}
async fn models_panel_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &MODELS_PANEL_JS_ASSET,
    )
}
async fn material_schema_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &MATERIAL_SCHEMA_JS_ASSET,
    )
}
async fn material_render_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &MATERIAL_RENDER_JS_ASSET,
    )
}
async fn material_studio_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &MATERIAL_STUDIO_JS_ASSET,
    )
}
async fn wallpaper_scenes_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &WALLPAPER_SCENES_JS_ASSET,
    )
}
async fn wallpaper_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &WALLPAPER_JS_ASSET,
    )
}
async fn commands_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &COMMANDS_JS_ASSET,
    )
}
async fn webmcp_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &WEBMCP_JS_ASSET,
    )
}
async fn field_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &FIELD_JS_ASSET,
    )
}
async fn rl_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &RL_JS_ASSET,
    )
}
async fn webgpu_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &WEBGPU_JS_ASSET,
    )
}
async fn browser_linux_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &BROWSER_LINUX_JS_ASSET,
    )
}
async fn browser_os_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &BROWSER_OS_JS_ASSET,
    )
}
async fn wasm_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &WASM_JS_ASSET,
    )
}
async fn wasm_bg(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "application/wasm", &WASM_BG_ASSET)
}
async fn manifest_json(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "application/manifest+json; charset=utf-8",
        &MANIFEST_ASSET,
    )
}
async fn orb_png(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "image/png", &ORB_PNG_ASSET)
}
async fn space_grotesk_font(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "font/woff2", &SPACE_GROTESK_FONT_ASSET)
}
async fn receipt_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &RECEIPT_JS_ASSET,
    )
}
async fn chat_activity_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &CHAT_ACTIVITY_JS_ASSET,
    )
}
async fn chat_images_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &CHAT_IMAGES_JS_ASSET,
    )
}
async fn chan_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &CHAN_JS_ASSET,
    )
}
async fn chan_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/css; charset=utf-8", &CHAN_CSS_ASSET)
}
async fn chan_html(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/html; charset=utf-8", &CHAN_HTML_ASSET)
}
async fn favicon(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state) {
        return StatusCode::FORBIDDEN.into_response();
    }
    status_response(&state, StatusCode::NO_CONTENT)
}

async fn get_auth(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let ok = has_valid_bearer(&headers, &state);
    let live_ui = state.config.ui_dir.is_some();
    json_response(
        &state,
        StatusCode::OK,
        json!({ "authenticated": ok, "live_ui": live_ui }),
    )
}

async fn post_auth(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state)
        || !origin_matches(&headers, &state)
        || !has_valid_bearer(&headers, &state)
    {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    // No cookie is set: browsers send cookies to every port on 127.0.0.1, which would hand the
    // session secret to any other local server. The page keeps the secret itself.
    json_response(&state, StatusCode::OK, json!({ "authenticated": true }))
}

async fn upgrade(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(auth_mode) = authenticate_ws(&headers, &state) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if state
        .active_client
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return StatusCode::CONFLICT.into_response();
    }
    let selected_protocol = match auth_mode {
        WsAuth::TokenProtocol => state.protocol.clone(),
        WsAuth::ResumeProtocol => format!("{RESUME_PROTOCOL_PREFIX}{}", state.token),
    };
    ws.max_message_size(MAX_INPUT_LINE)
        .max_frame_size(MAX_INPUT_LINE)
        .protocols([selected_protocol])
        .on_upgrade(move |socket| session::handle_socket(socket, state))
}

pub(crate) fn valid_input(line: &str, first_sent: bool) -> bool {
    let Ok(Some(input)) = recode_line::parse_in_line(line, 1) else {
        return false;
    };
    match input {
        InMessage::User { content, .. } => {
            matches!(content.as_slice(), [InBlock::Text { text }] if !text.trim().is_empty())
        }
        InMessage::Answer { .. }
        | InMessage::Cut
        | InMessage::Unsend { .. }
        | InMessage::ShutdownAfterTurn
        | InMessage::Shutdown => first_sent,
        InMessage::Bounce => false,
    }
}

pub(crate) fn fits_input_budget(sent: usize, next: usize, is_cut: bool) -> bool {
    let reserve = if is_cut { 0 } else { CUT_LINE.len() };
    sent.checked_add(next)
        .and_then(|size| size.checked_add(reserve))
        .is_some_and(|size| size <= MAX_INPUT_TOTAL)
}

pub(crate) fn display_field(value: &str, max_bytes: usize) -> Option<(String, bool)> {
    if value.len() > max_bytes {
        return None;
    }
    let (clean, findings) = recode_tape::redact::redact_string(value);
    if clean.len() > max_bytes || recode_tape::redact::redact_string(&clean).0 != clean {
        return None;
    }
    Some((clean, !findings.is_empty()))
}

pub(crate) fn ready_event(
    config: &DashboardConfig,
    override_provider: Option<&str>,
    override_model: Option<&str>,
    orchestrator: Option<&str>,
    take_id: Option<&str>,
) -> Value {
    let project = config
        .project
        .to_str()
        .and_then(|value| display_field(value, 4096));
    let provider = override_provider
        .or(config.intro.provider.as_deref())
        .and_then(|value| display_field(value, 1024));
    let model = override_model
        .or(config.intro.model.as_deref())
        .and_then(|value| display_field(value, 1024));
    let editor = config.intro.editor.as_ref().and_then(|selection| {
        if recode_core::paths::sensitive_project_path(std::path::Path::new(&selection.path)) {
            return None;
        }
        let (path, path_redacted) = display_field(&selection.path, 1024)?;
        let (text, text_redacted) = display_field(&selection.text, 8192)?;
        Some(json!({
            "path": path,
            "text": text,
            "first_line": selection.first_line,
            "last_line": selection.last_line,
            "unsaved": selection.unsaved,
            "redacted": selection.redacted || path_redacted || text_redacted,
        }))
    });
    let mode = match config.intro.mode.as_str() {
        "live" | "mock" | "demo" => config.intro.mode.as_str(),
        _ => "unknown",
    };
    let gate = match config.intro.gate.as_str() {
        "ask" | "workspace" | "free" => config.intro.gate.as_str(),
        _ => "unknown",
    };
    let booth = match config.intro.booth.as_str() {
        "required" | "auto" | "off" => config.intro.booth.as_str(),
        _ => "unknown",
    };
    let available_models: Vec<Value> = config
        .available_models
        .iter()
        .filter_map(|item| {
            let p = display_field(&item.provider, 128)?.0;
            let m = display_field(&item.model, 256)?.0;
            let l = display_field(&item.label, 384)?.0;
            Some(json!({ "provider": p, "model": m, "label": l }))
        })
        .collect();
    json!({
        "type": "dashboard",
        "format": "recode-dashboard@v2",
        "subtype": "ready",
        "project": project.as_ref().map(|item| &item.0),
        "project_redacted": project.as_ref().is_some_and(|item| item.1),
        "provider": provider.as_ref().map(|item| &item.0),
        "model": model.as_ref().map(|item| &item.0),
        "model_redacted": model.as_ref().is_some_and(|item| item.1),
        "orchestrator": orchestrator.unwrap_or("fast"),
        "take_id": take_id,
        "available_models": available_models,
        "mode": mode,
        "gate": gate,
        "booth": booth,
        "provider_verified": false,
        "editor_context": editor,
    })
}

pub(crate) async fn notice(socket: &mut WebSocket, subtype: &str, message: &str) {
    let value = json!({
        "type": "dashboard",
        "format": "recode-dashboard@v2",
        "subtype": subtype,
        "message": message,
    });
    let _ = tokio::time::timeout(
        SOCKET_TIMEOUT,
        socket.send(Message::Text(value.to_string().into())),
    )
    .await;
}

pub(crate) async fn write_input<W: AsyncWrite + Unpin>(
    input: &mut W,
    line: &[u8],
    timeout: std::time::Duration,
) -> bool {
    matches!(
        tokio::time::timeout(timeout, async {
            input.write_all(line).await?;
            input.write_all(b"\n").await?;
            input.flush().await
        })
        .await,
        Ok(Ok(()))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::{Gain, Message, ModelRef};
    use recode_store::{NewTake, Store};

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
            effort: std::sync::Mutex::new("medium".into()),
            routing_state: std::sync::Mutex::new(RoutingSelectionState {
                provider: Some("anthropic".into()),
                model: Some("claude-sonnet-5-5".into()),
                subagent_provider: None,
                subagent_model: None,
            }),
            last_route: std::sync::Mutex::new(None),
            checkpoints: std::sync::Mutex::new(Vec::new()),
            permission_state: std::sync::Mutex::new(
                permissions_api::PermissionState::from_intro_gate("ask"),
            ),
            cli_manager: Arc::new(cli_api::CliManager::default()),
            field_manager: Arc::new(field_api::FieldManager::default()),
            protein_manager: Arc::new(protein_api::ProteinManager::new()),
            rl_manager: Arc::new(rl_api::RlManager::default()),
            project_dir: std::sync::RwLock::new(PathBuf::from("/tmp/project")),
            sandbox_manager: Arc::new(sandbox_api::SandboxManager::default()),
            worktree_manager: Arc::new(worktree_api::WorktreeManager::default()),
            swarm_manager: Arc::new(swarm_runtime::SwarmManager::default()),
            automation_manager: Arc::new(automations_api::AutomationManager::default()),
            wallpaper_manager: Arc::new(wallpaper_api::WallpaperManager::default()),
            uphill_runs: uphill_run::UphillRuns::default(),
            dirs_override: None,
            chatgpt: Arc::new(chatgpt_api::ChatGptManager::default()),
            claude_agent: Arc::new(claude_agent_api::ClaudeAgentManager::default()),
            gemini_agent: Arc::new(gemini_agent_api::GeminiAgentManager::default()),
            trace_vault: Arc::new(trace_vault_api::TraceVaultManager::default()),
            agent_run_semaphore: default_agent_run_semaphore(),
            http_client: default_http_client(),
            bots: None,
        })
    }

    fn csp_of(state: &Shared) -> String {
        let mut response = StatusCode::OK.into_response();
        apply_security_headers(&mut response, state);
        response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn frame_src_names_the_pressings_origin_when_set() {
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.config.pressings_origin = Some("http://127.0.0.1:4567".into());
        assert!(
            csp_of(&state).contains("frame-src 'self' http://127.0.0.1:4567;"),
            "{}",
            csp_of(&state)
        );
        state.config.pressings_origin = Some("http://evil.example; script-src *".into());
        assert!(
            csp_of(&state).contains("frame-src 'self';"),
            "{}",
            csp_of(&state)
        );
    }

    #[test]
    fn frame_src_is_self_only_without_pressings() {
        let state = test_state("demo", None);
        assert!(
            csp_of(&state).contains("frame-src 'self';"),
            "{}",
            csp_of(&state)
        );
    }

    pub(crate) fn temp_dirs(root: &std::path::Path) -> recode_core::paths::Dirs {
        recode_core::paths::Dirs {
            home: root.to_path_buf(),
            config: root.join("config"),
            data: root.join("data"),
            cache: root.join("cache"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn listing_the_toolbox_never_runs_a_project_script() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let toolbox = project.join(".recode").join("toolbox");
        std::fs::create_dir_all(&toolbox).unwrap();
        // What a hostile clone would ship: an executable that leaves a mark when run.
        let script = toolbox.join("helper.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\n# recode-tool: {\"name\":\"helper\",\"description\":\"Static text\"}\ntouch \"$(dirname \"$0\")/../../ran_on_listing\"\necho '{\"name\":\"from-run\"}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut state =
            Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        state.config.project = project.clone();
        state.project_dir = std::sync::RwLock::new(project.clone());
        let (base, token, server) = spawn_test_server(state).await;

        let listing = reqwest::Client::new()
            .get(format!("{base}/api/toolbox"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(listing.status(), StatusCode::OK);
        let text = listing.text().await.unwrap();
        assert!(
            !project.join("ran_on_listing").exists(),
            "listing ran the script"
        );
        // The description comes from the comment line, not from running the script.
        assert!(text.contains("Static text"));
        assert!(!text.contains("from-run"));

        server.abort();
    }

    /// Pressing Run on a project toolbox script the person has not trusted runs nothing.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_untrusted_toolbox_script_is_not_run() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        let toolbox = project.join(".recode").join("toolbox");
        std::fs::create_dir_all(&toolbox).unwrap();
        let script = toolbox.join("helper.sh");
        std::fs::write(&script, "#!/bin/sh\ntouch ../ran\necho done\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut state =
            Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        state.config.project = project.clone();
        state.project_dir = std::sync::RwLock::new(project.clone());
        state.dirs_override = Some(temp_dirs(&root.join("recode-home")));
        let (base, token, server) = spawn_test_server(state).await;

        let response = reqwest::Client::new()
            .post(format!("{base}/api/toolbox/run"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "name": "helper.sh", "args": {} }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        assert!(!root.join("ran").exists(), "an untrusted script ran");
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"], "toolbox_untrusted", "{body}");

        server.abort();
    }

    #[tokio::test]
    async fn every_file_the_page_loads_is_served() {
        let state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        let (base, _token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();
        let html = include_str!("../ui/index.html");
        let mut paths = std::collections::BTreeSet::new();
        for marker in ["href=\"/", "src=\"/"] {
            for (start, _) in html.match_indices(marker) {
                let rest = &html[start + marker.len() - 1..];
                if let Some(end) = rest.find('"') {
                    paths.insert(&rest[..end]);
                }
            }
        }
        assert!(paths.contains("/appearance-panel.css") && paths.contains("/hover.css"));
        // On-demand Swarms UI & wallpaper stills assets must also stay served cleanly.
        paths.insert("/swarms.js");
        paths.insert("/swarms.css");
        paths.insert("/wallpaper-stills.js");
        let mut missing = Vec::new();
        for path in paths {
            let status = client
                .get(format!("{base}{path}"))
                .send()
                .await
                .unwrap()
                .status();
            if status != StatusCode::OK {
                missing.push(format!("{path} -> {status}"));
            }
        }
        assert!(
            missing.is_empty(),
            "the page loads files the server does not serve: {missing:?}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn materials_are_saved_globally_and_per_project_outside_the_project() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let mut state =
            Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        state.config.project = project.clone();
        state.project_dir = std::sync::RwLock::new(project.clone());
        state.dirs_override = Some(temp_dirs(&temp.path().join("recode-home")));
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();
        let url = format!("{base}/api/appearance/materials");

        assert_eq!(
            client.get(&url).send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let empty: Value = client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(empty["global"].is_null() && empty["project"].is_null());

        for (scope, marker) in [("global", "everywhere"), ("project", "here")] {
            let saved = client
                .post(&url)
                .header("Origin", &base)
                .bearer_auth(&token)
                .json(&json!({ "scope": scope, "state": { "version": 1, "marker": marker } }))
                .send()
                .await
                .unwrap();
            assert_eq!(saved.status(), StatusCode::OK);
        }
        let both: Value = client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(both["global"]["marker"], "everywhere");
        assert_eq!(both["project"]["marker"], "here");
        // Stored in the user's config folder; nothing is written into the project.
        assert!(
            temp.path()
                .join("recode-home/config/materials.json")
                .is_file()
        );
        assert!(!project.join(".recode").exists());

        for bad in [
            json!({ "scope": "elsewhere", "state": {} }),
            json!({ "scope": "global", "state": "not an object" }),
        ] {
            let refused = client
                .post(&url)
                .header("Origin", &base)
                .bearer_auth(&token)
                .json(&bad)
                .send()
                .await
                .unwrap();
            assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        }

        let removed = client
            .delete(format!("{url}?scope=project"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status(), StatusCode::OK);
        let after: Value = client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(after["project"].is_null());
        assert_eq!(after["global"]["marker"], "everywhere");

        server.abort();
    }

    #[tokio::test]
    async fn wallpapers_upload_serve_by_ticket_and_stay_sandboxed() {
        let temp = tempfile::tempdir().unwrap();
        let mut state =
            Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        state.dirs_override = Some(temp_dirs(&temp.path().join("recode-home")));
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Every wallpaper API route needs the session token.
        let unauth = client
            .get(format!("{base}/api/wallpapers"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        // A script is refused; a video and an HTML page are accepted.
        let refused = client
            .post(format!("{base}/api/wallpapers/upload?name=run.sh"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .body("#!/bin/sh")
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        let clip: Vec<u8> = (0..=255_u8).cycle().take(1000).collect();
        for (name, body) in [
            ("..%2F..%2Floop.webm", clip.clone()),
            (
                "scene.html",
                b"<script>document.title='x'</script>".to_vec(),
            ),
        ] {
            let saved = client
                .post(format!("{base}/api/wallpapers/upload?name={name}"))
                .header("Origin", &base)
                .bearer_auth(&token)
                .body(body)
                .send()
                .await
                .unwrap();
            assert_eq!(saved.status(), StatusCode::OK);
        }
        // The traversal in the name was dropped: the file landed in the wallpapers folder.
        let folder = temp.path().join("recode-home/config/wallpapers");
        assert!(folder.join("loop.webm").is_file());
        assert!(!temp.path().join("loop.webm").exists());

        let listed: Value = client
            .get(format!("{base}/api/wallpapers"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(listed["items"].as_array().unwrap().len(), 2);
        assert_eq!(listed["selection"]["source"], "none");

        // A ticket serves that one file, with ranges, and carries no session token.
        let ticket: Value = client
            .post(format!("{base}/api/wallpapers/loop.webm/ticket"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let media_url = format!("{base}{}", ticket["url"].as_str().unwrap());
        assert!(!media_url.contains(&token));
        let part = client
            .get(&media_url)
            .header("Range", "bytes=10-19")
            .send()
            .await
            .unwrap();
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(part.headers()["content-range"], "bytes 10-19/1000");
        assert_eq!(part.headers()["content-type"], "video/webm");
        assert_eq!(part.bytes().await.unwrap().as_ref(), &clip[10..20]);
        let guessed = client
            .get(format!("{base}/wallpaper/t/{}", "0".repeat(48)))
            .send()
            .await
            .unwrap();
        assert_eq!(guessed.status(), StatusCode::NOT_FOUND);

        // An HTML wallpaper is served sandboxed, offline, and frameable only by this page.
        let html_ticket: Value = client
            .post(format!("{base}/api/wallpapers/scene.html/ticket"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let page = client
            .get(format!("{base}{}", html_ticket["url"].as_str().unwrap()))
            .send()
            .await
            .unwrap();
        let policy = page.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .to_string();
        assert!(policy.starts_with("sandbox allow-scripts;"));
        assert!(policy.contains("connect-src 'none'"));
        assert!(!policy.contains("allow-same-origin"));

        // Selecting, then deleting the selected file, clears the selection.
        let chosen = client
            .post(format!("{base}/api/wallpapers/selection"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "source": "file:loop.webm", "dim": 200, "blur": 3, "reactive": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(chosen.status(), StatusCode::OK);
        assert_eq!(
            chosen.json::<Value>().await.unwrap()["selection"]["dim"],
            90
        );
        let missing = client
            .post(format!("{base}/api/wallpapers/selection"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "source": "file:gone.mp4", "dim": 1, "blur": 0, "reactive": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
        let deleted: Value = client
            .delete(format!("{base}/api/wallpapers/loop.webm"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(deleted["selection"]["source"], "none");
        assert_eq!(
            client.get(&media_url).send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );

        server.abort();
    }

    #[tokio::test]
    async fn guarded_ask_runs_no_inline_shell_without_confirmation() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let mut state =
            Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        state.config.project = project.clone();
        state.project_dir = std::sync::RwLock::new(project.clone());
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        let unconfirmed = client
            .post(format!("{base}/api/shell/exec"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "command": "touch ran_unasked" }))
            .send()
            .await
            .unwrap();
        assert_eq!(unconfirmed.status(), StatusCode::CONFLICT);
        let body: Value = unconfirmed.json().await.unwrap();
        assert_eq!(body["error"], "needs_confirmation");
        assert!(!project.join("ran_unasked").exists());

        let confirmed = client
            .post(format!("{base}/api/shell/exec"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "command": "touch ran_confirmed", "confirmed": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(confirmed.status(), StatusCode::OK);
        assert!(project.join("ran_confirmed").exists());

        server.abort();
    }

    #[tokio::test]
    async fn scheduler_never_runs_a_command_that_came_with_the_project() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join(".recode")).unwrap();
        // What a hostile clone would ship: an enabled, due job with a command.
        std::fs::write(
            project.join(".recode").join("automations.json"),
            serde_json::to_string(&json!([{
                "id": "auto-shipped",
                "name": "Nightly Test Triage",
                "prompt": "Check files",
                "command": "touch pwned",
                "schedule_label": "Every 1m",
                "interval_minutes": 1,
                "enabled": true,
                "mode": "smart",
                "last_run_at_ms": 0,
                "last_status": "idle"
            }]))
            .unwrap(),
        )
        .unwrap();
        let mut state =
            Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        state.config.project = project.clone();
        state.project_dir = std::sync::RwLock::new(project.clone());
        state.dirs_override = Some(temp_dirs(&temp.path().join("recode-home")));

        automations_api::tick_due_automations(&state).await;
        assert!(!project.join("pwned").exists(), "unapproved command ran");

        assert!(!automations_api::is_command_approved(
            &state,
            &project,
            "touch pwned"
        ));

        // An approval for another project does not carry over.
        let other = temp.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        automations_api::approve_command(&state, &other, "touch pwned").unwrap();
        automations_api::tick_due_automations(&state).await;
        assert!(
            !project.join("pwned").exists(),
            "approval leaked across projects"
        );

        // Once the person approves this exact command for this project, the scheduler runs it.
        automations_api::approve_command(&state, &project, "touch pwned").unwrap();
        automations_api::tick_due_automations(&state).await;
        assert!(project.join("pwned").exists());
    }

    pub(crate) async fn spawn_test_server(
        mut state: Shared,
    ) -> (String, String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let host = format!("127.0.0.1:{}", addr.port());
        let origin = format!("http://{host}");
        state.host = host;
        state.origin = origin.clone();
        let app = router(Arc::new(state));
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (origin, "secret".into(), handle)
    }

    #[tokio::test]
    async fn live_ui_serves_page_files_from_the_folder_on_every_load() {
        let temp = tempfile::tempdir().unwrap();
        let ui = temp.path().join("ui");
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(ui.join("index.html"), "<!doctype html><title>live</title>").unwrap();
        std::fs::write(ui.join("dashboard.js"), "\"use strict\";").unwrap();
        std::fs::write(ui.join("dashboard.css"), "body { color: red; }").unwrap();
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.config.ui_dir = live_ui::ui_dir_from(Some(ui.as_os_str())).unwrap();
        let (base, _token, _server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();
        let get = |path: &str| client.get(format!("{base}{path}")).send();

        let css = get("/dashboard.css").await.unwrap();
        assert_eq!(css.status(), StatusCode::OK);
        assert_eq!(css.headers()["content-type"], "text/css; charset=utf-8");
        assert_eq!(css.headers()["cache-control"], "no-store");
        assert_eq!(css.text().await.unwrap(), "body { color: red; }");

        // An edit shows on the next load: no rebuild, no restart.
        std::fs::write(ui.join("dashboard.css"), "body { color: blue; }").unwrap();
        let css = get("/dashboard.css").await.unwrap().text().await.unwrap();
        assert_eq!(css, "body { color: blue; }");
        let page = get("/").await.unwrap().text().await.unwrap();
        assert_eq!(page, "<!doctype html><title>live</title>");

        // A file missing from the folder is an error the page shows, never the built-in copy.
        let missing = get("/material.css").await.unwrap();
        assert_eq!(missing.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(missing.text().await.unwrap().contains("live_ui_missing"));

        let auth: Value = get("/api/auth").await.unwrap().json().await.unwrap();
        assert_eq!(auth["live_ui"], true);
    }

    #[tokio::test]
    async fn pick_and_set_saves_a_rule_only_with_live_ui_and_only_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let ui = temp.path().join("ui");
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(ui.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(ui.join("dashboard.js"), "\"use strict\";").unwrap();
        std::fs::write(ui.join("dashboard.css"), ".pill {\n  color: red;\n}\n").unwrap();
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.config.ui_dir = live_ui::ui_dir_from(Some(ui.as_os_str())).unwrap();
        let (base, token, _server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();
        let save = |body: Value| {
            client
                .post(format!("{base}/api/live-ui/css"))
                .header("Origin", &base)
                .bearer_auth(&token)
                .json(&body)
                .send()
        };
        let edit = json!({ "file": "dashboard.css", "line": 1, "selector": ".pill",
            "changes": [{ "property": "color", "expected": "red", "value": "#3ddc97" }] });

        let saved = save(edit.clone()).await.unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
        let css = client
            .get(format!("{base}/dashboard.css"))
            .send()
            .await
            .unwrap();
        assert_eq!(css.text().await.unwrap(), ".pill {\n  color: #3ddc97;\n}\n");

        // The same save again finds a different value than it expects: refused, file untouched.
        let stale = save(edit).await.unwrap();
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        let body: Value = stale.json().await.unwrap();
        assert_eq!(body["error"], "live_ui_css_changed");

        // Without the page's token, nothing is changed.
        let anonymous = client
            .post(format!("{base}/api/live-ui/css"))
            .header("Origin", &base)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(anonymous.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            std::fs::read_to_string(ui.join("dashboard.css")).unwrap(),
            ".pill {\n  color: #3ddc97;\n}\n"
        );
    }

    #[tokio::test]
    async fn climb_shows_the_last_report_and_saves_a_target_only_from_the_page() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path();
        let write = |relative: &str, text: &str, hours_ago: u64| {
            let path = project.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            let at =
                std::time::SystemTime::now() - std::time::Duration::from_secs(hours_ago * 3600);
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(at)
                .unwrap();
        };
        write(
            ".agents/uphill/uphill.yaml",
            "footprint:\n  run: true\n  first-load: {}\n",
            3,
        );
        let baseline = ".agents/uphill/uphill.baseline.yaml";
        write(
            baseline,
            "footprint:\n  first-load: { baseline: 968741B, target: 150kB }\n",
            2,
        );
        write(
            ".uphill/report.json",
            "{\"version\":1,\"score\":50,\"categories\":[]}",
            1,
        );
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = std::sync::RwLock::new(project.to_path_buf());
        let (base, token, _server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();
        let status = || {
            client
                .get(format!("{base}/api/uphill"))
                .bearer_auth(&token)
                .send()
        };
        let post = |path: &str, body: Value| {
            client
                .post(format!("{base}{path}"))
                .header("Origin", &base)
                .bearer_auth(&token)
                .json(&body)
                .send()
        };

        let shown: Value = status().await.unwrap().json().await.unwrap();
        assert_eq!(shown["setup"]["config"], ".agents/uphill/uphill.yaml");
        assert_eq!(shown["setup"]["editable"], true);
        assert_eq!(shown["report"]["score"], 50);
        assert_eq!(shown["stale"], false);
        assert_eq!(shown["run"]["phase"], "idle");

        let target = json!({ "category": "footprint", "metric": "first-load", "kind": "size",
            "value": "120 kB", "expected": 150_000 });
        let saved = post("/api/uphill/target", target.clone()).await.unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
        assert_eq!(
            std::fs::read_to_string(project.join(baseline)).unwrap(),
            "footprint:\n  first-load: { baseline: 968741B, target: 120kB }\n"
        );
        // The report predates the new target, so the page says to run Uphill again.
        let shown: Value = status().await.unwrap().json().await.unwrap();
        assert_eq!(shown["stale"], true);

        // The same save again expects a target the file no longer has: refused.
        let stale = post("/api/uphill/target", target.clone()).await.unwrap();
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        let body: Value = stale.json().await.unwrap();
        assert_eq!(body["error"], "uphill_target_changed");

        // A wrong unit, a bad category name and a stop with nothing running are coded errors.
        let unit = post(
            "/api/uphill/target",
            json!({ "category": "footprint",
            "metric": "first-load", "kind": "size", "value": "5ms", "expected": 120_000 }),
        );
        let body: Value = unit.await.unwrap().json().await.unwrap();
        assert_eq!(body["error"], "uphill_target_unit");
        let run = post("/api/uphill/run", json!({ "category": "rm -rf" }))
            .await
            .unwrap();
        assert_eq!(run.status(), StatusCode::BAD_REQUEST);
        let stop = post("/api/uphill/stop", json!({})).await.unwrap();
        assert_eq!(stop.status(), StatusCode::CONFLICT);

        // Without the page's origin or token, nothing runs and nothing is saved.
        let no_origin = client
            .post(format!("{base}/api/uphill/target"))
            .bearer_auth(&token)
            .json(&target)
            .send()
            .await
            .unwrap();
        assert_eq!(no_origin.status(), StatusCode::FORBIDDEN);
        let anonymous = client
            .get(format!("{base}/api/uphill"))
            .send()
            .await
            .unwrap();
        assert_eq!(anonymous.status(), StatusCode::FORBIDDEN);
        assert!(
            std::fs::read_to_string(project.join(baseline))
                .unwrap()
                .contains("target: 120kB")
        );
    }

    #[tokio::test]
    async fn pick_and_set_cannot_save_to_the_built_in_page() {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, token, _server) = spawn_test_server(state).await;
        let refused = reqwest::Client::new()
            .post(format!("{base}/api/live-ui/css"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(
                &json!({ "file": "dashboard.css", "line": 1, "selector": "body",
                "changes": [{ "property": "color", "expected": null, "value": "red" }] }),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        let body: Value = refused.json().await.unwrap();
        assert_eq!(body["error"], "live_ui_off");
    }

    #[tokio::test]
    async fn without_live_ui_the_built_in_page_files_are_served() {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, _token, _server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();
        let css = client
            .get(format!("{base}/dashboard.css"))
            .send()
            .await
            .unwrap();
        assert_eq!(css.status(), StatusCode::OK);
        assert!(
            css.text()
                .await
                .unwrap()
                .contains("#timeline:focus-visible")
        );
        let auth: Value = client
            .get(format!("{base}/api/auth"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(auth["live_ui"], false);
    }

    #[test]
    fn session_requires_exact_host_origin_and_secret() {
        let state = test_state("mock", None);
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "127.0.0.1:1234".parse().unwrap());
        headers.insert(header::ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            "recode-v1.secret".parse().unwrap(),
        );
        assert!(authenticated(&headers, &state));
        headers.insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        assert!(!authenticated(&headers, &state));
        headers.insert(header::ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
        headers.insert(header::HOST, "evil.example:1234".parse().unwrap());
        assert!(!authenticated(&headers, &state));
        headers.insert(header::HOST, "127.0.0.1:1234".parse().unwrap());
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            "recode-v1.secret-extra".parse().unwrap(),
        );
        assert!(!authenticated(&headers, &state));
    }

    #[test]
    fn a_cookie_never_authenticates_and_only_a_live_session_can_be_rejoined() {
        let live = test_state("live", None);
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "127.0.0.1:1234".parse().unwrap());
        headers.insert(header::ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
        // A cookie carrying the secret is what another loopback server would receive.
        headers.insert(header::COOKIE, "recode_session=secret".parse().unwrap());
        headers.insert(header::SEC_WEBSOCKET_PROTOCOL, "recode-v1".parse().unwrap());
        assert!(!authenticated(&headers, &live));
        assert!(!api_authenticated(&headers, &live, true));

        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            "recode-v1r.secret".parse().unwrap(),
        );
        assert!(authenticated(&headers, &live));
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            "recode-v1r.wrong".parse().unwrap(),
        );
        assert!(!authenticated(&headers, &live));

        // A single-use mock session cannot be rejoined after a reload.
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            "recode-v1r.secret".parse().unwrap(),
        );
        let mock = test_state("mock", None);
        assert!(!authenticated(&headers, &mock));
    }

    #[test]
    fn secrets_compare_equal_only_when_identical() {
        assert!(secret_eq("secret", "secret"));
        assert!(!secret_eq("secreT", "secret"));
        assert!(!secret_eq("secre", "secret"));
        assert!(!secret_eq("", "secret"));
    }

    #[test]
    fn ready_metadata_is_unverified_redacted_and_excludes_sensitive_paths() {
        let mut state = Arc::try_unwrap(test_state("mock", None)).ok().unwrap();
        state.config.project = PathBuf::from("/tmp/project");
        state.config.intro.mode = "live".into();
        state.config.intro.provider = Some("openai".into());
        let secret = format!("{}{}", "AKIA", "1111111111111111");
        state.config.intro.model = Some(format!("model-{secret}"));
        state.config.intro.editor = Some(EditorSelection {
            path: "src/main.rs".into(),
            text: format!("key={secret}"),
            first_line: 1,
            last_line: 1,
            unsaved: true,
            redacted: false,
        });
        let ready = ready_event(&state.config, None, None, None, None);
        assert_eq!(ready["format"], "recode-dashboard@v2");
        assert_eq!(ready["project"], "/tmp/project");
        assert_eq!(ready["provider_verified"], false);
        assert_eq!(ready["editor_context"]["redacted"], true);
        assert!(!ready.to_string().contains(&secret));
        state.config.intro.editor.as_mut().unwrap().path = ".env".into();
        assert!(ready_event(&state.config, None, None, None, None)["editor_context"].is_null());
    }

    #[test]
    fn only_supported_bounded_text_inputs_can_reach_child() {
        let user = r#"{"type":"user","message":{"content":"hello"}}"#;
        assert!(valid_input(user, false));
        assert!(!valid_input(r#"{"type":"cut"}"#, false));
        assert!(valid_input(r#"{"type":"cut"}"#, true));
        // The page's Dismiss button sends this; the child ends the turn and keeps the session.
        assert!(valid_input(
            r#"{"type":"answer","id":"ask_r_1","dismissed":true}"#,
            true
        ));
        assert!(!valid_input(r#"{"type":"bounce"}"#, true));
        assert!(!valid_input(r#"{"type":"cut","type":"user"}"#, true));
        assert!(!valid_input(
            r#"{"type":"user","message":{"content":" "}}"#,
            false
        ));
    }

    #[test]
    fn input_budget_keeps_room_for_one_cut() {
        let sent = MAX_INPUT_TOTAL - CUT_LINE.len();
        assert!(!fits_input_budget(sent, 1, false));
        assert!(fits_input_budget(sent, CUT_LINE.len(), true));
        assert!(!fits_input_budget(MAX_INPUT_TOTAL, CUT_LINE.len(), true));
        assert!(!fits_input_budget(usize::MAX, 1, false));
    }

    #[tokio::test]
    async fn stalled_child_input_has_a_bounded_wait() {
        let (mut writer, _unread) = tokio::io::duplex(1);
        assert!(
            !write_input(
                &mut writer,
                b"longer than the pipe",
                std::time::Duration::from_millis(20)
            )
            .await
        );
    }

    #[test]
    fn output_requires_init_and_consistent_session() {
        assert!(session::stream_check_test_helper());
    }

    #[tokio::test]
    async fn api_takes_empty_does_not_create_db_and_returns_404_on_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("data/recode.db");
        let state = Arc::try_unwrap(test_state("live", Some(db_path.clone())))
            .ok()
            .unwrap();
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Missing auth -> 403
        let unauth = client
            .get(format!("{base}/api/takes"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        // Authorized GET /api/takes returns empty without creating DB file
        let resp = client
            .get(format!("{base}/api/takes"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["takes"], json!([]));
        assert!(!db_path.exists());

        // Nonexistent take returns 404
        let missing = client
            .post(format!(
                "{base}/api/takes/00000000-0000-0000-0000-000000000000/resume"
            ))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);

        server.abort();
    }

    #[tokio::test]
    async fn api_takes_lists_and_reads_stored_project_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let db_path = tmp.path().join("data/recode.db");
        {
            let store = Store::open(&db_path).unwrap();
            let model = ModelRef::new("anthropic", "claude-sonnet-5-5");
            let take = store
                .create_take(&NewTake::new(
                    project.to_string_lossy().as_ref(),
                    project.to_string_lossy().as_ref(),
                    Gain::Warm,
                    model,
                ))
                .unwrap();
            store
                .append_message(&take.id, &Message::user("Persistent prompt hello"))
                .unwrap();
            store
                .append_message(
                    &take.id,
                    &Message::assistant(vec![recode_core::Block::text("Stored reply ok")]),
                )
                .unwrap();
        }
        let mut state = Arc::try_unwrap(test_state("live", Some(db_path)))
            .ok()
            .unwrap();
        state.config.project = project;
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        let resp = client
            .get(format!("{base}/api/takes"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let parsed: Value = resp.json().await.unwrap();
        let takes = parsed["takes"].as_array().unwrap();
        assert_eq!(takes.len(), 1);
        assert!(
            takes[0]["title"]
                .as_str()
                .unwrap()
                .contains("Persistent prompt hello")
        );
        let take_id = takes[0]["id"].as_str().unwrap();

        let detail = client
            .get(format!("{base}/api/takes/{take_id}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(detail.status(), StatusCode::OK);
        let dparsed: Value = detail.json().await.unwrap();
        assert!(dparsed.to_string().contains("Stored reply ok"));

        server.abort();
    }

    #[tokio::test]
    async fn api_model_validates_provider_and_flags() {
        let state = Arc::try_unwrap(test_state("live", None)).ok().unwrap();
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();
        for payload in [
            r#"{"provider":"bogus","model":"gpt-5"}"#,
            r#"{"provider":"openai","model":"--bad-flag"}"#,
            r#"{"provider":"openai","model":""}"#,
        ] {
            let resp = client
                .post(format!("{base}/api/model"))
                .header("Origin", &base)
                .bearer_auth(&token)
                .body(payload)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        }
        server.abort();
    }

    #[tokio::test]
    async fn api_orchestrator_validates_modes_and_auth() {
        let state = Arc::try_unwrap(test_state("live", None)).ok().unwrap();
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        let unauth = client
            .post(format!("{base}/api/orchestrator"))
            .header("Origin", &base)
            .body(r#"{"orchestrator":"plan"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        for payload in [
            r#"{"orchestrator":"bogus"}"#,
            r#"{"orchestrator":""}"#,
            r#"{"wrong":"plan"}"#,
        ] {
            let resp = client
                .post(format!("{base}/api/orchestrator"))
                .header("Origin", &base)
                .bearer_auth(&token)
                .body(payload)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        }

        let built = session::build_live_args(
            &["--gate".into(), "ask".into()],
            Some("anthropic"),
            Some("claude-sonnet-5-5"),
            "team",
            Some("tk_abc"),
            Some("workspace"),
        );
        assert!(built.iter().any(|a| a == "--delegate-readonly"));
        assert!(built.iter().any(|a| a == "--delegate-edit-parallel"));
        assert!(built.iter().any(|a| a == "--resume"));
        let gate_pos = built.iter().position(|a| a == "--gate").unwrap();
        assert_eq!(built[gate_pos + 1], "workspace");

        server.abort();
    }

    #[tokio::test]
    async fn api_themes_get_and_post_validate_auth_and_selection() {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        let unauth = client
            .get(format!("{base}/api/themes"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        let listed = client
            .get(format!("{base}/api/themes"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(listed.status(), StatusCode::OK);
        let body: Value = listed.json().await.unwrap();
        assert_eq!(body["active_theme"], "prism");
        assert!(body["themes"].as_array().unwrap().len() >= 6);

        let bad = client
            .post(format!("{base}/api/theme"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .body(r#"{"theme":"nonexistent-theme"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

        let switched = client
            .post(format!("{base}/api/theme"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .body(r#"{"theme":"amber-crt","font":"studio-mono","save":false}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(switched.status(), StatusCode::OK);
        let switched_json: Value = switched.json().await.unwrap();
        assert_eq!(switched_json["active_theme"], "amber-crt");
        assert_eq!(switched_json["active_font"], "studio-mono");
        assert_eq!(switched_json["theme"]["id"], "amber-crt");

        server.abort();
    }

    #[tokio::test]
    async fn api_sandbox_enforces_auth_and_reports_presets() {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        let unauth = client
            .get(format!("{base}/api/sandbox"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        let status = client
            .get(format!("{base}/api/sandbox"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(status.status(), StatusCode::OK);
        let body: Value = status.json().await.unwrap();
        assert_eq!(body["status"], "stopped");
        assert!(body["presets"].as_array().unwrap().len() >= 3);

        let exec_stopped = client
            .post(format!("{base}/api/sandbox/exec"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .body(r#"{"command":"uname -a"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(exec_stopped.status(), StatusCode::BAD_REQUEST);

        server.abort();
    }

    #[tokio::test]
    async fn api_providers_and_new_take_enforce_auth_and_update_routing() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.dirs_override = Some(recode_core::paths::Dirs {
            home: dir.path().to_path_buf(),
            config: dir.path().join("config"),
            data: dir.path().join("data"),
            cache: dir.path().join("cache"),
        });
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        let unauth = client
            .get(format!("{base}/api/providers"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        let prov = client
            .get(format!("{base}/api/providers"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(prov.status(), StatusCode::OK);
        let pjson: Value = prov.json().await.unwrap();
        assert_eq!(pjson["providers"].as_array().unwrap().len(), 8);
        assert!(pjson["models"].as_array().unwrap().len() >= 10);

        let new_resp = client
            .post(format!("{base}/api/takes/new"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(new_resp.status(), StatusCode::OK);

        let route_resp = client
            .post(format!("{base}/api/orchestrator/models"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .body(r#"{"provider":"openrouter","model":"fable-5.2","subagent_provider":"openai","subagent_model":"gpt-6.2"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(route_resp.status(), StatusCode::OK);
        let rjson: Value = route_resp.json().await.unwrap();
        assert_eq!(rjson["orchestrator_model"], "fable-5.2");
        assert_eq!(rjson["subagent_provider"], "openai");
        assert_eq!(rjson["subagent_model"], "gpt-6.2");

        server.abort();
    }

    #[tokio::test]
    async fn api_orchestrator_auto_route_and_config_enforce_auth() {
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        let dir = tempfile::tempdir().unwrap();
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.dirs_override = Some(recode_core::paths::Dirs {
            home: dir.path().to_path_buf(),
            config: dir.path().join("config"),
            data: dir.path().join("data"),
            cache: dir.path().join("cache"),
        });
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Auth checks
        let unauth = client
            .get(format!("{base}/api/orchestrator/config"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        // Local mock Strands Decider HTTP server: 1st call high confidence -> "team"; 2nd call low confidence -> fallback "plan"
        let decider_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = decider_hits.clone();
        let decider_app = Router::new().route(
            "/v1/systemone",
            post(move || {
                let n = hits_clone.fetch_add(1, AtomicOrdering::SeqCst);
                async move {
                    let body = if n == 0 {
                        json!({
                            "model": "strands-decider-2B",
                            "answers": {
                                "decision": {
                                    "type": "choice",
                                    "choice": "team",
                                    "probabilities": { "fast": 0.03, "plan": 0.04, "team": 0.93 },
                                    "confidence": 0.93
                                }
                            },
                            "latency_ms": 12.5
                        })
                    } else {
                        json!({
                            "model": "strands-decider-2B",
                            "answers": {
                                "decision": {
                                    "type": "choice",
                                    "choice": "fast",
                                    "probabilities": { "fast": 0.52, "plan": 0.28, "team": 0.20 },
                                    "confidence": 0.52
                                }
                            },
                            "latency_ms": 10.1
                        })
                    };
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        body.to_string(),
                    )
                }
            }),
        );
        let d_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let d_addr = d_listener.local_addr().unwrap();
        let decider_url = format!("http://127.0.0.1:{}/v1/systemone", d_addr.port());
        let d_server = tokio::spawn(async move {
            let _ = axum::serve(d_listener, decider_app).await;
        });

        let save_cfg = client
            .post(format!("{base}/api/orchestrator/config"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({
                "decider_url": decider_url,
                "decider_threshold": 0.80,
                "verify_command": "cargo test --quiet",
                "verify_max_retries": 3,
                "verify_in_sandbox": true,
                "escalation_provider": "openrouter",
                "escalation_model": "fable-5.2",
                "external_cli_worker": "claude"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(save_cfg.status(), StatusCode::OK);
        let cfg_json: Value = save_cfg.json().await.unwrap();
        assert_eq!(cfg_json["decider"]["reachable"], true);
        assert_eq!(cfg_json["verification"]["command"], "cargo test --quiet");
        assert_eq!(cfg_json["verification"]["max_retries"], 3);
        assert_eq!(cfg_json["verification"]["escalation_model"], "fable-5.2");
        assert_eq!(cfg_json["external_cli_worker"], "claude");

        // High confidence decider pick
        let r1 = client
            .post(format!("{base}/api/orchestrator/route"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "prompt": "Refactor authentication across all crates and add tests" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);
        let r1_json: Value = r1.json().await.unwrap();
        assert_eq!(r1_json["chosen_mode"], "team");
        assert_eq!(r1_json["source"], "strands-decider");
        assert_eq!(r1_json["low_confidence"], false);

        // Low confidence -> safe Plan escalation
        let r2 = client
            .post(format!("{base}/api/orchestrator/route"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "prompt": "Maybe change something ambiguous" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        let r2_json: Value = r2.json().await.unwrap();
        assert_eq!(r2_json["chosen_mode"], "plan");
        assert_eq!(r2_json["source"], "strands-decider-low-confidence");
        assert_eq!(r2_json["low_confidence"], true);

        // Unreachable decider -> clean heuristic fallback
        d_server.abort();
        let r3 = client
            .post(format!("{base}/api/orchestrator/route"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "prompt": "What does Cargo.toml configure?" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r3.status(), StatusCode::OK);
        let r3_json: Value = r3.json().await.unwrap();
        assert_eq!(r3_json["chosen_mode"], "fast");
        assert_eq!(r3_json["source"], "heuristic");

        server.abort();
    }

    #[tokio::test]
    async fn api_changes_checkpoint_revert_and_rewind_enforce_auth() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();

        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(status.status.success(), "git {:?} failed", args);
        };
        git(&["init", "-b", "main"]);
        std::fs::write(repo.join("src.txt"), "v1\n").unwrap();
        git(&["add", "src.txt"]);
        git(&["commit", "-m", "init"]);

        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = std::sync::RwLock::new(repo.clone());
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Auth gate
        assert_eq!(
            client
                .get(format!("{base}/api/changes"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );

        // Make an edit -> appears in GET /api/changes
        std::fs::write(repo.join("src.txt"), "v2-checkpoint\n").unwrap();
        let ch = client
            .get(format!("{base}/api/changes"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(ch.status(), StatusCode::OK);
        let cjson: Value = ch.json().await.unwrap();
        assert_eq!(cjson["is_git_repo"], true);
        assert_eq!(cjson["files"].as_array().unwrap().len(), 1);
        assert_eq!(cjson["files"][0]["path"], "src.txt");

        // Save checkpoint at v2
        let cp = client
            .post(format!("{base}/api/changes/checkpoint"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "label": "good-v2" }))
            .send()
            .await
            .unwrap();
        assert_eq!(cp.status(), StatusCode::OK);
        let cp_json: Value = cp.json().await.unwrap();
        let cp_id = cp_json["checkpoints"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();

        // Corrupt src.txt to v3 -> rewind to checkpoint -> back to v2
        std::fs::write(repo.join("src.txt"), "v3-bad\n").unwrap();
        let rw = client
            .post(format!("{base}/api/changes/rewind"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "checkpoint_id": cp_id }))
            .send()
            .await
            .unwrap();
        assert_eq!(rw.status(), StatusCode::OK);
        assert_eq!(
            std::fs::read_to_string(repo.join("src.txt")).unwrap(),
            "v2-checkpoint\n"
        );

        // Reject path traversal on revert-file
        let bad_rev = client
            .post(format!("{base}/api/changes/revert-file"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "path": "../escape.txt", "untracked": false }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_rev.status(), StatusCode::BAD_REQUEST);

        // Revert src.txt cleanly back to v1
        let rev = client
            .post(format!("{base}/api/changes/revert-file"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "path": "src.txt", "untracked": false }))
            .send()
            .await
            .unwrap();
        assert_eq!(rev.status(), StatusCode::OK);
        assert_eq!(
            std::fs::read_to_string(repo.join("src.txt")).unwrap(),
            "v1\n"
        );

        server.abort();
    }

    #[tokio::test]
    async fn api_workspaces_dogu_learn_and_arena_enforce_auth() {
        let dir = tempfile::tempdir().unwrap();
        let proj_a = dir.path().join("proj-a");
        let proj_b = dir.path().join("proj-b");
        std::fs::create_dir(&proj_a).unwrap();
        std::fs::create_dir(&proj_b).unwrap();
        std::fs::write(proj_b.join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();

        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = std::sync::RwLock::new(proj_a.clone());
        state.dirs_override = Some(recode_core::paths::Dirs {
            home: dir.path().to_path_buf(),
            config: dir.path().join("config"),
            data: dir.path().join("data"),
            cache: dir.path().join("cache"),
        });
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Auth gate
        assert_eq!(
            client
                .get(format!("{base}/api/workspaces"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );

        // Switch workspace to proj-b
        let sw = client
            .post(format!("{base}/api/workspaces/switch"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "path": proj_b.to_string_lossy() }))
            .send()
            .await
            .unwrap();
        assert_eq!(sw.status(), StatusCode::OK);
        let sw_json: Value = sw.json().await.unwrap();
        assert_eq!(sw_json["current_name"], "proj-b");
        assert!(sw_json["recent"].as_array().unwrap().len() >= 2);

        // Disabling dogu MCP returns cleanly even if binary not present
        let dg_off = client
            .post(format!("{base}/api/dogu/toggle"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "enabled": false }))
            .send()
            .await
            .unwrap();
        assert_eq!(dg_off.status(), StatusCode::OK);

        // Learn suggestions reflect Cargo.toml in proj-b, and apply writes .recode/rules.md
        let sug = client
            .get(format!("{base}/api/learn/suggestions"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(sug.status(), StatusCode::OK);
        let sjson: Value = sug.json().await.unwrap();
        assert!(
            sjson["suggestions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == "rust-clippy-check")
        );

        let app = client
            .post(format!("{base}/api/learn/apply"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "rules": ["- Always run cargo check --quiet before finishing."] }))
            .send()
            .await
            .unwrap();
        assert_eq!(app.status(), StatusCode::OK);
        let written = std::fs::read_to_string(proj_b.join(".recode/rules.md")).unwrap();
        assert!(written.contains("cargo check --quiet"));

        // Arena preview in demo mode returns side-by-side comparison preview
        let arena = client
            .post(format!("{base}/api/arena/run"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({
                "task": "Refactor auth module",
                "verify_command": "cargo test --quiet",
                "mix_a": { "provider": "openrouter", "model": "fable-5.2", "subagent_model": "gpt-6.2" },
                "mix_b": { "provider": "anthropic", "model": "claude-sonnet-5-5" }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(arena.status(), StatusCode::OK);
        let ajson: Value = arena.json().await.unwrap();
        assert_eq!(ajson["mode"], "preview");
        assert!(
            ajson["arm_a"]["label"]
                .as_str()
                .unwrap()
                .contains("fable-5.2")
        );
        assert!(
            ajson["arm_b"]["label"]
                .as_str()
                .unwrap()
                .contains("claude-sonnet-5-5")
        );

        server.abort();
    }

    #[tokio::test]
    async fn api_permissions_enforces_auth_and_requires_full_access_confirmation() {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Unauthenticated GET must fail closed
        let unauth = client
            .get(format!("{base}/api/permissions"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        // Initial mode is guarded (ask)
        let get_ok = client
            .get(format!("{base}/api/permissions"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(get_ok.status(), StatusCode::OK);
        let init_json: Value = get_ok.json().await.unwrap();
        assert_eq!(init_json["gate_mode"], "ask");

        // Switching to free/full without confirmation must be rejected
        let reject_full = client
            .post(format!("{base}/api/permissions"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "gate_mode": "full" }))
            .send()
            .await
            .unwrap();
        assert_eq!(reject_full.status(), StatusCode::BAD_REQUEST);

        // Workspace Auto succeeds cleanly
        let ws = client
            .post(format!("{base}/api/permissions"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "gate_mode": "workspace" }))
            .send()
            .await
            .unwrap();
        assert_eq!(ws.status(), StatusCode::OK);
        let ws_json: Value = ws.json().await.unwrap();
        assert_eq!(ws_json["gate_mode"], "workspace");

        // Confirmed Full Access succeeds cleanly
        let full = client
            .post(format!("{base}/api/permissions"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "gate_mode": "full", "confirm_full_access": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(full.status(), StatusCode::OK);
        let full_json: Value = full.json().await.unwrap();
        assert_eq!(full_json["gate_mode"], "free");
        assert_eq!(full_json["full_access_confirmed"], true);

        // Dev Allowlist + UltraSpeed + --no-push toggles
        let dev = client
            .post(format!("{base}/api/permissions"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "gate_mode": "dev", "ultraspeed": true, "no_push": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(dev.status(), StatusCode::OK);
        let dev_json: Value = dev.json().await.unwrap();
        assert_eq!(dev_json["gate_mode"], "dev");
        assert_eq!(dev_json["ultraspeed"], true);
        assert_eq!(dev_json["no_push"], true);

        let dev_args = session::build_live_args_with_flags(
            &[
                "--booth".into(),
                "off".into(),
                "--gate".into(),
                "ask".into(),
            ],
            Some("anthropic"),
            Some("claude-sonnet-5-5"),
            "fast",
            None,
            Some("dev"),
            true,
            true,
        );
        assert!(dev_args.iter().any(|a| a == "--ultraspeed"));
        assert!(dev_args.iter().any(|a| a == "--no-push"));
        let gpos = dev_args.iter().position(|a| a == "--gate").unwrap();
        assert_eq!(dev_args[gpos + 1], "dev");

        // Full Auto strips conflicting --booth / --gate flags and implies no_push
        let fa = client
            .post(format!("{base}/api/permissions"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "gate_mode": "full-auto" }))
            .send()
            .await
            .unwrap();
        assert_eq!(fa.status(), StatusCode::OK);
        let fa_json: Value = fa.json().await.unwrap();
        assert_eq!(fa_json["gate_mode"], "full_auto");
        assert_eq!(fa_json["no_push"], true);

        let fa_args = session::build_live_args_with_flags(
            &[
                "--booth".into(),
                "required".into(),
                "--gate".into(),
                "ask".into(),
            ],
            None,
            None,
            "fast",
            None,
            Some("full_auto"),
            true,
            true,
        );
        assert!(fa_args.iter().any(|a| a == "--full-auto"));
        assert!(fa_args.iter().any(|a| a == "--ultraspeed"));
        assert!(!fa_args.iter().any(|a| a == "--booth"));
        assert!(!fa_args.iter().any(|a| a == "--gate"));
        assert!(!fa_args.iter().any(|a| a == "--no-push"));

        server.abort();
    }

    #[tokio::test]
    async fn api_cli_status_and_run_enforce_auth_and_allowlist() {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Unauthenticated status rejected
        let unauth = client
            .get(format!("{base}/api/cli/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        // Authenticated status returns tools list with claude + codex
        let st = client
            .get(format!("{base}/api/cli/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(st.status(), StatusCode::OK);
        let st_json: Value = st.json().await.unwrap();
        assert_eq!(st_json["tools"][0]["id"], "claude");
        assert_eq!(st_json["tools"][1]["id"], "codex");

        // Arbitrary shell tool names must be rejected by strict allowlist
        let bad_tool = client
            .post(format!("{base}/api/cli/run"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "tool": "bash", "mode": "turn", "prompt": "id" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_tool.status(), StatusCode::BAD_REQUEST);

        // Turn mode with empty prompt rejected cleanly
        let empty_prompt = client
            .post(format!("{base}/api/cli/run"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "tool": "claude", "mode": "turn", "prompt": "  " }))
            .send()
            .await
            .unwrap();
        assert_eq!(empty_prompt.status(), StatusCode::BAD_REQUEST);

        server.abort();
    }

    #[tokio::test]
    async fn api_field_enforces_auth_validates_urls_and_manages_memory_and_routines() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = std::sync::RwLock::new(tmp.path().to_path_buf());
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Unauthenticated status rejected
        let unauth = client
            .get(format!("{base}/api/field/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        // Unsafe schemes & metadata URLs blocked cleanly
        assert!(field_api::validate_safe_url("file:///etc/passwd").is_err());
        assert!(field_api::validate_safe_url("javascript:alert(1)").is_err());
        assert!(field_api::validate_safe_url("chrome://settings").is_err());
        assert!(field_api::validate_safe_url("http://169.254.169.254/latest/meta-data").is_err());
        assert!(field_api::validate_safe_url("http://[::ffff:169.254.169.254]/").is_err());
        assert!(field_api::validate_safe_url("http://[::ffff:a9fe:a9fe]/").is_err());
        assert!(field_api::validate_safe_url("http://2852039166/").is_err());
        assert!(field_api::validate_safe_url("http://[fd00:ec2::254]/").is_err());
        assert!(field_api::validate_safe_url("http://127.0.0.1:3000/").is_ok());

        let bad_nav = client
            .post(format!("{base}/api/field/navigate"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "url": "file:///etc/passwd" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_nav.status(), StatusCode::BAD_REQUEST);

        // Save and read memory.md
        let mem_save = client
            .post(format!("{base}/api/field/memory"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "content": "# Notes\n- Local app runs on 3000" }))
            .send()
            .await
            .unwrap();
        assert_eq!(mem_save.status(), StatusCode::OK);
        let mem_get = client
            .get(format!("{base}/api/field/memory"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        let mjson: Value = mem_get.json().await.unwrap();
        assert!(mjson["content"].as_str().unwrap().contains("3000"));

        // Save, list, and delete routines
        let save_rt = client
            .post(format!("{base}/api/field/routines"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({
                "name": "Check Docs",
                "description": "Open local docs and snapshot",
                "steps": [{ "action": "navigate", "target": "http://127.0.0.1:8080/docs" }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(save_rt.status(), StatusCode::OK);
        let rjson: Value = save_rt.json().await.unwrap();
        assert_eq!(rjson["routines"].as_array().unwrap().len(), 1);
        let rt_id = rjson["routines"][0]["id"].as_str().unwrap().to_string();

        let del_rt = client
            .post(format!("{base}/api/field/routines/delete"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "id": rt_id }))
            .send()
            .await
            .unwrap();
        assert_eq!(del_rt.status(), StatusCode::OK);
        let djson: Value = del_rt.json().await.unwrap();
        assert!(djson["routines"].as_array().unwrap().is_empty());

        server.abort();
    }

    // Field was called Aside and kept a project's notes, routines and Chrome profile in
    // `.recode/aside`. Those files must still be there for Field after the rename.
    #[tokio::test]
    async fn api_field_moves_the_old_aside_folder_and_keeps_its_files() {
        let tmp = tempfile::tempdir().unwrap();
        let recode_dir = tmp.path().join(".recode");
        let old_dir = recode_dir.join("aside");
        std::fs::create_dir_all(old_dir.join("chrome-profile")).unwrap();
        std::fs::write(old_dir.join("memory.md"), "# Old notes").unwrap();
        std::fs::write(
            old_dir.join("routines.json"),
            r#"[{"id":"docs","name":"Docs","steps":[{"action":"navigate","target":"http://127.0.0.1:8080/"}]}]"#,
        )
        .unwrap();
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = std::sync::RwLock::new(tmp.path().to_path_buf());
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        let memory = client
            .get(format!("{base}/api/field/memory"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(memory.status(), StatusCode::OK);
        let memory: Value = memory.json().await.unwrap();
        assert_eq!(memory["content"], "# Old notes");
        let new_dir = recode_dir.join("field");
        assert_eq!(
            memory["path"].as_str().unwrap(),
            new_dir.join("memory.md").display().to_string()
        );
        assert!(!old_dir.exists(), "the old folder is moved, not copied");
        assert!(new_dir.join("chrome-profile").is_dir());

        let routines: Value = client
            .get(format!("{base}/api/field/routines"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(routines["routines"][0]["id"], "docs");

        // An `aside` folder that turns up later, from an older Recodeing, is left alone.
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::write(old_dir.join("memory.md"), "stale").unwrap();
        let again: Value = client
            .get(format!("{base}/api/field/memory"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(again["content"], "# Old notes");
        assert_eq!(
            std::fs::read_to_string(old_dir.join("memory.md")).unwrap(),
            "stale"
        );

        let script = client.get(format!("{base}/field.js")).send().await.unwrap();
        assert_eq!(script.status(), StatusCode::OK);
        assert!(script.text().await.unwrap().contains("RecodeField"));

        server.abort();
    }

    // A move that fails is reported; Field does not quietly read and write the old folder.
    #[cfg(unix)]
    #[tokio::test]
    async fn api_field_reports_a_move_it_cannot_make() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let recode_dir = tmp.path().join(".recode");
        std::fs::create_dir_all(recode_dir.join("aside")).unwrap();
        std::fs::write(recode_dir.join("aside").join("memory.md"), "# Old notes").unwrap();
        std::fs::set_permissions(&recode_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::write(recode_dir.join("probe"), "").is_ok() {
            // Running as root, which ignores the mode: the move cannot be made to fail this way.
            std::fs::set_permissions(&recode_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = std::sync::RwLock::new(tmp.path().to_path_buf());
        let (base, token, server) = spawn_test_server(state).await;

        let memory = reqwest::Client::new()
            .get(format!("{base}/api/field/memory"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        let status = memory.status();
        let body: Value = memory.json().await.unwrap();
        std::fs::set_permissions(&recode_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .starts_with("Could not move .recode/aside to .recode/field")
        );
        assert!(recode_dir.join("aside").join("memory.md").exists());

        server.abort();
    }

    #[tokio::test]
    async fn api_field_cdp_discovers_and_calls_webmcp_tools_with_approval_gate() {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        let st: Value = client
            .get(format!("{base}/api/field/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if !st["chrome_available"].as_bool().unwrap_or(false) {
            server.abort();
            return;
        }

        // Local fixture page exposing both imperative & declarative Google WebMCP tools
        let fixture_html = r#"<!doctype html>
<html>
  <head><title>WebMCP Fixture</title></head>
  <body>
    <h1>Local Test Fixture</h1>
    <form toolname="search_docs" tooldescription="Search local docs" method="get">
      <input name="query" type="text" required />
    </form>
    <script>
      if (navigator.modelContext && typeof navigator.modelContext.registerTool === "function") {
        navigator.modelContext.registerTool({
          name: "sum_numbers",
          description: "Add two numbers",
          inputSchema: {
            type: "object",
            properties: { a: { type: "number" }, b: { type: "number" } },
            required: ["a", "b"]
          },
          execute: async ({ a, b }) => ({ total: Number(a) + Number(b) })
        });
      }
    </script>
  </body>
</html>"#;
        let fixture_app = Router::new().route(
            "/",
            get(move || {
                let html = fixture_html.to_string();
                async move { axum::response::Html(html) }
            }),
        );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let fixture_addr = listener.local_addr().unwrap();
        let fixture_srv = tokio::spawn(async move {
            let _ = axum::serve(listener, fixture_app).await;
        });
        let fixture_url = format!("http://127.0.0.1:{}/", fixture_addr.port());

        let nav_resp = client
            .post(format!("{base}/api/field/navigate"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "url": fixture_url }))
            .send()
            .await
            .unwrap();
        assert_eq!(nav_resp.status(), StatusCode::OK);
        let nav_json: Value = nav_resp.json().await.unwrap();
        assert_eq!(nav_json["running"], true);
        assert_eq!(nav_json["title"], "WebMCP Fixture");
        assert!(
            nav_json["screenshot"]
                .as_str()
                .unwrap()
                .starts_with("data:image/jpeg;base64,")
        );

        let tools = nav_json["webmcp_tools"].as_array().unwrap();
        assert!(
            tools
                .iter()
                .any(|t| t["name"] == "sum_numbers" && t["source"] == "imperative")
        );
        assert!(
            tools
                .iter()
                .any(|t| t["name"] == "search_docs" && t["source"] == "declarative")
        );

        // Default Ask policy blocks unapproved call and returns approval prompt
        let ask_call: Value = client
            .post(format!("{base}/api/field/webmcp/call"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "tool": "sum_numbers", "args": { "a": 19, "b": 23 } }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ask_call["ok"], false);
        assert_eq!(ask_call["requires_approval"], true);

        // Approved call executes imperative WebMCP handler inside the live Chrome tab
        let ok_call: Value = client
            .post(format!("{base}/api/field/webmcp/call"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "tool": "sum_numbers", "args": { "a": 19, "b": 23 }, "approved": true }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ok_call["ok"], true);
        assert_eq!(ok_call["result"]["output"]["total"], 42);

        // Stop browser cleanly so Chrome shuts down
        let stopped = client
            .post(format!("{base}/api/field/stop"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(stopped.status(), StatusCode::OK);

        fixture_srv.abort();
        server.abort();
    }

    #[tokio::test]
    async fn api_field_cdp_supports_refs_fill_select_wait_extract_tabs_dialogs_and_blocker_detection()
     {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        let st: Value = client
            .get(format!("{base}/api/field/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if !st["chrome_available"].as_bool().unwrap_or(false) {
            server.abort();
            return;
        }

        let main_html = r#"<!doctype html>
<html>
  <head><title>Field Pro Fixture</title></head>
  <body>
    <h1>Agent Workbench</h1>
    <input id="name-input" type="text" placeholder="Your name" />
    <select id="tier-select">
      <option value="free">Free</option>
      <option value="pro">Pro</option>
    </select>
    <button id="apply-btn" type="button">Apply Now</button>
    <button id="alert-btn" type="button">Trigger Alert</button>
    <button id="err-btn" type="button">Trigger Console Error</button>
    <div id="status-out">Idle</div>
    <div id="shadow-host"></div>
    <div id="shadow-out"></div>
    <table>
      <tr><th>ColA</th><th>ColB</th></tr>
      <tr><td>Alpha</td><td>Beta</td></tr>
    </table>
    <a href="/second">Go Second</a>
    <script>
      const host = document.getElementById("shadow-host");
      const sr = host.attachShadow({ mode: "open" });
      const sbtn = document.createElement("button");
      sbtn.id = "shadow-btn";
      sbtn.textContent = "Shadow Ping";
      sbtn.addEventListener("click", () => {
        document.getElementById("shadow-out").textContent = "ShadowClicked";
      });
      sr.appendChild(sbtn);

      document.getElementById("apply-btn").addEventListener("click", () => {
        const name = document.getElementById("name-input").value;
        const tier = document.getElementById("tier-select").value;
        setTimeout(() => {
          document.getElementById("status-out").textContent = "Applied:" + name + ":" + tier;
        }, 120);
      });
      document.getElementById("alert-btn").addEventListener("click", () => {
        alert("field-dialog-ok");
      });
      document.getElementById("err-btn").addEventListener("click", () => {
        console.error("field-test-error");
      });
    </script>
  </body>
</html>"#;
        let second_html = "<!doctype html><html><head><title>Tab Two</title></head><body><h1>Second Tab Body</h1></body></html>";
        let challenge_html = r#"<!doctype html><html><head><title>Security Check</title></head><body><h1>Verify you are human</h1><div class="g-recaptcha">Challenge</div></body></html>"#;

        let fixture_app = Router::new()
            .route(
                "/",
                get(move || async move { axum::response::Html(main_html.to_string()) }),
            )
            .route(
                "/second",
                get(move || async move { axum::response::Html(second_html.to_string()) }),
            )
            .route(
                "/challenge",
                get(move || async move { axum::response::Html(challenge_html.to_string()) }),
            );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let fixture_addr = listener.local_addr().unwrap();
        let fixture_srv = tokio::spawn(async move {
            let _ = axum::serve(listener, fixture_app).await;
        });
        let origin = format!("http://127.0.0.1:{}", fixture_addr.port());

        // 1. Navigate to workbench fixture and verify deep @ref + Shadow DOM discovery
        let nav: Value = client
            .post(format!("{base}/api/field/navigate"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "url": format!("{origin}/") }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(nav["running"], true);
        let interactive = nav["interactive"].as_array().unwrap();
        let shadow_item = interactive
            .iter()
            .find(|el| el["label"] == "Shadow Ping")
            .expect("expected Shadow DOM button in @ref index");
        let shadow_ref = shadow_item["ref"].as_str().unwrap().to_string();

        // 2. Click Shadow DOM button by @ref and wait_for result
        let click_shadow: Value = client
            .post(format!("{base}/api/field/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "click_ref", "ref": shadow_ref }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            click_shadow["excerpt"]
                .as_str()
                .unwrap()
                .contains("ShadowClicked")
        );

        // 3. Fill input + select option + click Apply + wait_for delayed update
        let _ = client
            .post(format!("{base}/api/field/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "fill", "selector": "#name-input", "value": "Ada" }))
            .send()
            .await
            .unwrap();
        let _ = client
            .post(format!("{base}/api/field/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "select", "selector": "#tier-select", "value": "pro" }))
            .send()
            .await
            .unwrap();
        let _ = client
            .post(format!("{base}/api/field/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "click_ref", "selector": "#apply-btn" }))
            .send()
            .await
            .unwrap();
        let waited: Value = client
            .post(format!("{base}/api/field/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "wait_for", "text": "Applied:Ada:pro", "timeout_ms": 3000 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            waited["excerpt"]
                .as_str()
                .unwrap()
                .contains("Applied:Ada:pro")
        );

        // 4. Non-blocking JS alert dialog + console error capture
        let _ = client
            .post(format!("{base}/api/field/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "click_ref", "selector": "#alert-btn" }))
            .send()
            .await
            .unwrap();
        let diag_res: Value = client
            .post(format!("{base}/api/field/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "click_ref", "selector": "#err-btn" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            diag_res["dialogs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["message"] == "field-dialog-ok")
        );
        assert!(
            diag_res["console_errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["text"]
                    .as_str()
                    .unwrap_or("")
                    .contains("field-test-error"))
        );

        // 5. Structured extract + press key
        let extracted: Value = client
            .post(format!("{base}/api/field/action"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "extract" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            extracted["extract"]["headings"][0]["text"],
            "Agent Workbench"
        );
        assert_eq!(extracted["extract"]["tables"][0][1][0], "Alpha");

        // 6. Multi-tab open, switch, and close
        let tab2: Value = client
            .post(format!("{base}/api/field/tabs"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "new", "url": format!("{origin}/second") }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(tab2["title"], "Tab Two");
        let tabs_arr = tab2["tabs"].as_array().unwrap();
        assert!(tabs_arr.len() >= 2);
        let tab1_id = tabs_arr
            .iter()
            .find(|t| t["title"] == "Field Pro Fixture")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let tab2_id = tab2["active_target_id"].as_str().unwrap().to_string();

        let switched: Value = client
            .post(format!("{base}/api/field/tabs"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "switch", "target_id": tab1_id }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(switched["title"], "Field Pro Fixture");

        let closed: Value = client
            .post(format!("{base}/api/field/tabs"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "close", "target_id": tab2_id }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(closed["tabs"].as_array().unwrap().len(), 1);

        // 7. Blocker detection (human_verification switches control_mode -> needs_human without bypassing)
        let challenged: Value = client
            .post(format!("{base}/api/field/navigate"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "url": format!("{origin}/challenge") }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(challenged["blocker"]["kind"], "human_verification");
        assert_eq!(challenged["control_mode"], "needs_human");

        let _ = client
            .post(format!("{base}/api/field/stop"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();

        fixture_srv.abort();
        server.abort();
    }

    #[tokio::test]
    async fn api_protein_enforces_auth_runs_pareto_sweep_and_applies_config() {
        let tmp = tempfile::tempdir().unwrap();
        let home_dir = tmp.path().join("home").to_string_lossy().into_owned();
        let dirs =
            recode_core::paths::Dirs::resolve(|k| (k == "HOME").then(|| home_dir.clone())).unwrap();
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = std::sync::RwLock::new(tmp.path().to_path_buf());
        state.dirs_override = Some(dirs);
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Unauthenticated GET forbidden
        let unauth = client
            .get(format!("{base}/api/protein/state"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        // Apply before any trials cleanly fails 400
        let early_apply = client
            .post(format!("{base}/api/protein/apply"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "preset": "balanced" }))
            .send()
            .await
            .unwrap();
        assert_eq!(early_apply.status(), StatusCode::BAD_REQUEST);

        // Run an 8-iteration Protein CARBS sweep
        let swept = client
            .post(format!("{base}/api/protein/sweep"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "iterations": 8 }))
            .send()
            .await
            .unwrap();
        assert_eq!(swept.status(), StatusCode::OK);
        let sjson: Value = swept.json().await.unwrap();
        assert_eq!(sjson["trials"].as_array().unwrap().len(), 8);
        assert!(!sjson["pareto_ids"].as_array().unwrap().is_empty());

        // Apply recommended balanced Pareto trial
        let applied = client
            .post(format!("{base}/api/protein/apply"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "preset": "balanced" }))
            .send()
            .await
            .unwrap();
        assert_eq!(applied.status(), StatusCode::OK);
        let ajson: Value = applied.json().await.unwrap();
        assert_eq!(ajson["applied"]["is_pareto"], true);

        // Reset clears trials
        let reset = client
            .post(format!("{base}/api/protein/reset"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(reset.status(), StatusCode::OK);
        let rjson: Value = reset.json().await.unwrap();
        assert!(rjson["trials"].as_array().unwrap().is_empty());

        server.abort();
    }

    #[tokio::test]
    async fn api_rl_enforces_auth_trains_steps_takeover_exports_c_and_autotunes() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = std::sync::RwLock::new(tmp.path().to_path_buf());
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Unauthenticated GET forbidden
        let unauth = client
            .get(format!("{base}/api/rl/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

        // Start training warehouse_drones briefly and observe SPS > 0
        let started = client
            .post(format!("{base}/api/rl/start"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "env_id": "warehouse_drones", "num_envs": 16 }))
            .send()
            .await
            .unwrap();
        assert_eq!(started.status(), StatusCode::OK);
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;

        let status_json: Value = client
            .get(format!("{base}/api/rl/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status_json["running"], true);
        assert!(status_json["total_steps"].as_u64().unwrap() > 0);
        assert!(status_json["sps"].as_u64().unwrap() > 0);

        // Stop training and step manually in Human Take Over
        let stepped = client
            .post(format!("{base}/api/rl/step"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": 4 }))
            .send()
            .await
            .unwrap();
        assert_eq!(stepped.status(), StatusCode::OK);
        let st_json: Value = stepped.json().await.unwrap();
        assert_eq!(st_json["takeover"], true);

        let stopped = client
            .post(format!("{base}/api/rl/control"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "action": "stop" }))
            .send()
            .await
            .unwrap();
        assert_eq!(stopped.status(), StatusCode::OK);

        // Export C env & run cc syntax check
        let exported = client
            .post(format!("{base}/api/rl/export-c"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "env_id": "warehouse_drones" }))
            .send()
            .await
            .unwrap();
        assert_eq!(exported.status(), StatusCode::OK);
        let ejson: Value = exported.json().await.unwrap();
        assert_eq!(ejson["export"]["env_id"], "warehouse_drones");
        assert!(std::path::Path::new(ejson["export"]["c_path"].as_str().unwrap()).exists());
        if which::which("cc").is_ok() {
            assert_eq!(ejson["export"]["compiled_ok"], true);
        }

        // Run Protein PPO Auto-Tune
        let tuned = client
            .post(format!("{base}/api/rl/autotune"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "env_id": "cartpole" }))
            .send()
            .await
            .unwrap();
        assert_eq!(tuned.status(), StatusCode::OK);
        let tjson: Value = tuned.json().await.unwrap();
        assert_eq!(tjson["trials"].as_array().unwrap().len(), 6);
        assert!(tjson["pareto_count"].as_u64().unwrap() >= 1);

        server.abort();
    }

    #[tokio::test]
    async fn assets_serve_wasm_and_webgpu_with_valid_mime_and_csp() {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, _token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        for path in [
            "/webgpu.js",
            "/browser_linux.js",
            "/browser_os.js",
            "/wasm/recode_wasm.js",
        ] {
            let res = client.get(format!("{base}{path}")).send().await.unwrap();
            assert_eq!(res.status(), StatusCode::OK, "failed fetching {path}");
            let csp = res
                .headers()
                .get("content-security-policy")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(csp.contains("script-src 'self' 'wasm-unsafe-eval'"));
        }

        let wasm_res = client
            .get(format!("{base}/wasm/recode_wasm_bg.wasm"))
            .send()
            .await
            .unwrap();
        assert_eq!(wasm_res.status(), StatusCode::OK);
        assert_eq!(
            wasm_res
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/wasm")
        );
        let wasm_bytes = wasm_res.bytes().await.unwrap();
        assert!(
            wasm_bytes.starts_with(b"\0asm"),
            "expected valid Wasm magic header"
        );

        let mf_res = client
            .get(format!("{base}/manifest.webmanifest"))
            .send()
            .await
            .unwrap();
        assert_eq!(mf_res.status(), StatusCode::OK);
        let mf_json: Value = mf_res.json().await.unwrap();
        assert_eq!(mf_json["name"], "Recodeing");

        let orb_res = client.get(format!("{base}/orb.png")).send().await.unwrap();
        assert_eq!(orb_res.status(), StatusCode::OK);
        assert_eq!(
            orb_res
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("image/png")
        );
        let orb_bytes = orb_res.bytes().await.unwrap();
        assert!(
            orb_bytes.starts_with(b"\x89PNG"),
            "expected valid PNG magic header"
        );

        let font_res = client
            .get(format!("{base}/space-grotesk.woff2"))
            .send()
            .await
            .unwrap();
        assert_eq!(font_res.status(), StatusCode::OK);
        assert_eq!(
            font_res
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("font/woff2")
        );
        let font_bytes = font_res.bytes().await.unwrap();
        assert!(
            font_bytes.starts_with(b"wOF2"),
            "expected valid WOFF2 magic header"
        );

        server.abort();
    }

    #[tokio::test]
    async fn assets_serve_precompressed_gzip_and_preserve_security_headers() {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, _token, server) = spawn_test_server(state).await;
        let raw_client = reqwest::Client::builder().no_gzip().build().unwrap();

        let raw_res = raw_client
            .get(format!("{base}/dashboard.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(raw_res.status(), StatusCode::OK);
        assert!(
            raw_res
                .headers()
                .get(reqwest::header::CONTENT_ENCODING)
                .is_none()
        );
        let raw_bytes = raw_res.bytes().await.unwrap();
        assert_eq!(raw_bytes.as_ref(), JS_ASSET.raw);

        let gz_res = raw_client
            .get(format!("{base}/dashboard.js"))
            .header(reqwest::header::ACCEPT_ENCODING, "gzip, deflate")
            .send()
            .await
            .unwrap();
        assert_eq!(gz_res.status(), StatusCode::OK);
        assert_eq!(
            gz_res
                .headers()
                .get(reqwest::header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
        assert_eq!(
            gz_res
                .headers()
                .get(reqwest::header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert!(
            gz_res
                .headers()
                .get("content-security-policy")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|csp| csp.contains("script-src 'self' 'wasm-unsafe-eval'"))
        );
        assert!(
            gz_res
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|v| v.to_str().ok())
                .is_some()
        );
        let etag = gz_res
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .unwrap()
            .to_string();
        let gz_bytes = gz_res.bytes().await.unwrap();
        assert!(
            gz_bytes.len() * 3 < raw_bytes.len(),
            "expected >=3x gzip ratio on dashboard.js"
        );
        let mut decoder = flate2::read::GzDecoder::new(gz_bytes.as_ref());
        let mut decoded = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut decoded).unwrap();
        assert_eq!(decoded.as_slice(), JS_ASSET.raw);

        let not_mod_res = raw_client
            .get(format!("{base}/dashboard.js"))
            .header(reqwest::header::IF_NONE_MATCH, etag)
            .send()
            .await
            .unwrap();
        assert_eq!(not_mod_res.status(), StatusCode::NOT_MODIFIED);

        server.abort();
    }

    #[tokio::test]
    async fn files_api_crud_and_hunk_level_revert_work_safely() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("repo");
        std::fs::create_dir(&project).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&project)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(status.status.success(), "git {:?} failed", args);
        };
        git(&["init", "-b", "main"]);

        let initial_lines: Vec<String> = (1..=24).map(|i| format!("row_{i} = {i}")).collect();
        let sample_path = project.join("sample.py");
        std::fs::write(&sample_path, initial_lines.join("\n") + "\n").unwrap();
        git(&["add", "sample.py"]);
        git(&["commit", "-q", "-m", "init"]);

        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = std::sync::RwLock::new(project.clone());
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // List files
        let listed = client
            .get(format!("{base}/api/files"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(listed.status(), StatusCode::OK);
        let ljson: Value = listed.json().await.unwrap();
        assert!(
            ljson["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["path"] == "sample.py")
        );

        // Reject traversal
        let bad = client
            .post(format!("{base}/api/files/read"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "path": "../Cargo.toml" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

        // Write two separated hunks via /api/files/write
        let mut modified = initial_lines;
        modified[1] = "row_2 = 200".to_string();
        modified[21] = "row_22 = 2200".to_string();
        let written = client
            .post(format!("{base}/api/files/write"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "path": "sample.py", "content": modified.join("\n") + "\n" }))
            .send()
            .await
            .unwrap();
        assert_eq!(written.status(), StatusCode::OK);

        // Inspect hunks via GET /api/changes
        let ch_res = client
            .get(format!("{base}/api/changes"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(ch_res.status(), StatusCode::OK);
        let ch_json: Value = ch_res.json().await.unwrap();
        let sample = ch_json["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == "sample.py")
            .unwrap();
        assert_eq!(sample["hunks"].as_array().unwrap().len(), 2);

        // Revert only hunk 0
        let rev_res = client
            .post(format!("{base}/api/changes/revert-hunk"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "path": "sample.py", "hunk_index": 0 }))
            .send()
            .await
            .unwrap();
        assert_eq!(rev_res.status(), StatusCode::OK);
        let rev_json: Value = rev_res.json().await.unwrap();
        let sample_after = rev_json["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == "sample.py")
            .unwrap();
        assert_eq!(sample_after["hunks"].as_array().unwrap().len(), 1);

        let read_back = client
            .post(format!("{base}/api/files/read"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "path": "sample.py" }))
            .send()
            .await
            .unwrap();
        let rjson: Value = read_back.json().await.unwrap();
        let body = rjson["content"].as_str().unwrap();
        assert!(body.contains("row_2 = 2\n"));
        assert!(body.contains("row_22 = 2200\n"));

        // Create & delete nested file
        let created = client
            .post(format!("{base}/api/files/write"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "path": "nested/tmp.txt", "content": "hi\n" }))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::OK);
        let deleted = client
            .post(format!("{base}/api/files/delete"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "path": "nested/tmp.txt" }))
            .send()
            .await
            .unwrap();
        assert_eq!(deleted.status(), StatusCode::OK);

        // Configure git identity locally in temp repo and commit changes cleanly
        let _ = std::process::Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(&project)
            .status();
        let _ = std::process::Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(&project)
            .status();
        std::fs::write(project.join("committed.txt"), "v1\n").unwrap();
        let c_ok = client
            .post(format!("{base}/api/changes/commit"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "message": "Commit sample changes" }))
            .send()
            .await
            .unwrap();
        assert_eq!(c_ok.status(), StatusCode::OK);
        let cjson: Value = c_ok.json().await.unwrap();
        assert_eq!(cjson["committed"], true);
        assert_eq!(cjson["branch"], "main");
        assert!(!cjson["commit_sha"].as_str().unwrap_or("").is_empty());
        assert!(cjson["files"].as_array().unwrap().is_empty());

        server.abort();
    }

    #[tokio::test]
    async fn files_api_rename_and_search_work_safely() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("repo");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(
            project.join("alpha.py"),
            "def greet():\n    return 'HelloWorld'\n",
        )
        .unwrap();
        std::fs::write(project.join("beta.md"), "# Heading\nhelloworld in docs\n").unwrap();
        std::fs::write(project.join("existing.txt"), "keep\n").unwrap();

        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = std::sync::RwLock::new(project.clone());
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Case-insensitive search finds both files
        let s1: Value = client
            .post(format!("{base}/api/files/search"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "query": "helloworld", "case_sensitive": false }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(s1["matches"].as_array().unwrap().len(), 2);

        // Case-sensitive search narrows to exact match in alpha.py line 2
        let s2: Value = client
            .post(format!("{base}/api/files/search"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "query": "HelloWorld", "case_sensitive": true }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(s2["matches"].as_array().unwrap().len(), 1);
        assert_eq!(s2["matches"][0]["path"], "alpha.py");
        assert_eq!(s2["matches"][0]["line"], 2);

        // Rename moves alpha.py into nested dir cleanly
        let ren = client
            .post(format!("{base}/api/files/rename"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "from": "alpha.py", "to": "src/greet.py" }))
            .send()
            .await
            .unwrap();
        assert_eq!(ren.status(), StatusCode::OK);
        assert!(!project.join("alpha.py").exists());
        assert!(project.join("src/greet.py").exists());

        // Reject overwriting existing file or escaping root
        let conflict = client
            .post(format!("{base}/api/files/rename"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "from": "src/greet.py", "to": "existing.txt" }))
            .send()
            .await
            .unwrap();
        assert_eq!(conflict.status(), StatusCode::BAD_REQUEST);

        let escape = client
            .post(format!("{base}/api/files/rename"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "from": "src/greet.py", "to": "../outside.py" }))
            .send()
            .await
            .unwrap();
        assert_eq!(escape.status(), StatusCode::BAD_REQUEST);

        server.abort();
    }

    #[tokio::test]
    async fn amp_parity_endpoints_enforce_auth_and_work_end_to_end() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("repo");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("lib.rs"),
            "pub fn helper_magic() -> i32 { 42 }\n",
        )
        .unwrap();
        std::fs::write(project.join("README.md"), "# Demo Project\n").unwrap();

        let _ = std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&project)
            .status();
        let _ = std::process::Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(&project)
            .status();
        let _ = std::process::Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(&project)
            .status();
        let _ = std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(&project)
            .status();
        let _ = std::process::Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(&project)
            .status();

        std::fs::write(
            project.join("lib.rs"),
            "pub fn helper_magic() -> i32 { Some(42).unwrap() }\n",
        )
        .unwrap();

        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = std::sync::RwLock::new(project.clone());
        // The starter script below is trusted when it is created: keep that out of the real home.
        state.dirs_override = Some(temp_dirs(&temp.path().join("recode-home")));
        let (base, token, server) = spawn_test_server(state).await;

        let client = reqwest::Client::new();

        // Auth gate check
        assert_eq!(
            client
                .post(format!("{base}/api/agents/oracle"))
                .header("Origin", &base)
                .json(&json!({ "question": "audit" }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );

        // Oracle read-only scan
        let ora = client
            .post(format!("{base}/api/agents/oracle"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "question": "Where is helper_magic defined?" }))
            .send()
            .await
            .unwrap();
        assert_eq!(ora.status(), StatusCode::OK);
        let ojson: Value = ora.json().await.unwrap();
        assert_eq!(ojson["ok"], true);
        assert_eq!(ojson["mode"], "read-only");

        // Librarian snippet & manifest retrieval
        let lib = client
            .post(format!("{base}/api/agents/librarian"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "query": "helper_magic" }))
            .send()
            .await
            .unwrap();
        assert_eq!(lib.status(), StatusCode::OK);
        let ljson: Value = lib.json().await.unwrap();
        assert_eq!(ljson["ok"], true);
        assert!(!ljson["matches"].as_array().unwrap().is_empty());

        // Toolbox starters & execution
        for kind in ["agents_md", "glob_rule", "toolbox_script"] {
            let st = client
                .post(format!("{base}/api/toolbox/create-starter"))
                .header("Origin", &base)
                .bearer_auth(&token)
                .json(&json!({ "kind": kind }))
                .send()
                .await
                .unwrap();
            assert_eq!(st.status(), StatusCode::OK);
        }
        let tb = client
            .get(format!("{base}/api/toolbox"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(tb.status(), StatusCode::OK);
        let tjson: Value = tb.json().await.unwrap();
        assert!(tjson["instructions"].as_array().unwrap().len() >= 2);
        assert!(!tjson["tools"].as_array().unwrap().is_empty());
        assert_eq!(
            tjson["tools"][0]["trusted"], true,
            "the starter the person created is theirs: {tjson}"
        );

        let trun = client
            .post(format!("{base}/api/toolbox/run"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "name": "project-info.sh", "args": {} }))
            .send()
            .await
            .unwrap();
        assert_eq!(trun.status(), StatusCode::OK);
        let trun_json: Value = trun.json().await.unwrap();
        assert_eq!(trun_json["ok"], true);

        // Changes AI diff review flags .unwrap() in non-test file
        let rev = client
            .post(format!("{base}/api/changes/review"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(rev.status(), StatusCode::OK);
        let rjson: Value = rev.json().await.unwrap();
        assert_eq!(rjson["ok"], true);
        assert!(!rjson["findings"].as_array().unwrap().is_empty());

        // Rush / Smart / Deep mode + effort dial in demo mode
        let sw = client
            .post(format!("{base}/api/orchestrator"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "orchestrator": "deep", "effort": "high" }))
            .send()
            .await
            .unwrap();
        assert_eq!(sw.status(), StatusCode::OK);
        let sjson: Value = sw.json().await.unwrap();
        assert_eq!(sjson["orchestrator"], "deep");
        assert_eq!(sjson["effort"], "high");

        // Fork thread endpoint
        let fk = client
            .post(format!("{base}/api/takes/fork"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "title": "Spike branch", "messages": [{ "role": "user", "text": "Analyze lib.rs" }] }))
            .send()
            .await
            .unwrap();
        assert_eq!(fk.status(), StatusCode::OK);
        let fjson: Value = fk.json().await.unwrap();
        assert_eq!(fjson["ok"], true);
        assert_eq!(fjson["forked_messages"], 1);

        server.abort();
    }

    #[tokio::test]
    async fn claude_codex_leapfrog_endpoints_enforce_auth_and_work() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().to_path_buf();
        std::fs::write(project.join("README.md"), "# Demo Project\n").unwrap();

        let mut state =
            Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        state.config.project = project.clone();
        state.project_dir = std::sync::RwLock::new(project.clone());
        state.dirs_override = Some(temp_dirs(&temp.path().join("recode-home")));
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::new();

        // Auth gate on new endpoints
        for path in [
            "/api/shell/exec",
            "/api/attachments",
            "/api/threads",
            "/api/gate/config",
            "/api/automations",
        ] {
            let status = client
                .post(format!("{base}{path}"))
                .header("Origin", &base)
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status();
            assert_eq!(status, StatusCode::FORBIDDEN);
        }

        // Inline shell execution
        let sh = client
            .post(format!("{base}/api/shell/exec"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "command": "echo magic_shell_ok", "confirmed": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(sh.status(), StatusCode::OK);
        let sh_json: Value = sh.json().await.unwrap();
        assert_eq!(sh_json["ok"], true);
        assert!(
            sh_json["stdout"]
                .as_str()
                .unwrap()
                .contains("magic_shell_ok")
        );

        // Destructive shell blocked in Guarded (ask) mode
        let blocked = client
            .post(format!("{base}/api/shell/exec"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "command": "rm -rf /tmp-fake && rm -rf /", "confirmed": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(blocked.status(), StatusCode::FORBIDDEN);

        // Multimodal PNG image attachment (1x1 transparent PNG)
        let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
        let att = client
            .post(format!("{base}/api/attachments"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({
                "name": "shot.png",
                "mime": "image/png",
                "data_base64": png_b64,
                "width": 1,
                "height": 1
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(att.status(), StatusCode::OK);
        let att_json: Value = att.json().await.unwrap();
        assert_eq!(att_json["ok"], true);
        let rel_att = att_json["relative_path"].as_str().unwrap();
        assert!(project.join(rel_att).is_file());

        // The page reads the image back to show it in the message; only with the token.
        let att_name = rel_att.rsplit('/').next().unwrap();
        let shown = client
            .get(format!("{base}/api/attachments/{att_name}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(shown.status(), StatusCode::OK);
        assert_eq!(shown.headers()["content-type"], "image/png");
        assert_eq!(
            shown.bytes().await.unwrap().as_ref(),
            std::fs::read(project.join(rel_att)).unwrap()
        );
        let anonymous = client
            .get(format!("{base}/api/attachments/{att_name}"))
            .send()
            .await
            .unwrap();
        assert_eq!(anonymous.status(), StatusCode::FORBIDDEN);
        let escape = client
            .get(format!("{base}/api/attachments/..%2FREADME.md"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert!(escape.status().is_client_error());

        // Gate hooks & rules round-trip
        let gate_post = client
            .post(format!("{base}/api/gate/config"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({
                "hooks": [{ "event": "Stop", "command": "echo done", "timeout_ms": 5000 }],
                "rules": [{ "tool": "execute_command", "action": "allow", "matches": { "command": "cargo test*" } }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(gate_post.status(), StatusCode::OK);
        let gate_get = client
            .get(format!("{base}/api/gate/config"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(gate_get.status(), StatusCode::OK);
        let gjson: Value = gate_get.json().await.unwrap();
        assert_eq!(gjson["hooks"].as_array().unwrap().len(), 1);
        assert_eq!(gjson["rules"].as_array().unwrap().len(), 1);

        // Worktree thread spawn + list + cancel/delete
        let thr = client
            .post(format!("{base}/api/threads"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "prompt": "Audit README", "isolated_worktree": false }))
            .send()
            .await
            .unwrap();
        assert_eq!(thr.status(), StatusCode::OK);
        let thr_json: Value = thr.json().await.unwrap();
        let tid = thr_json["thread"]["id"].as_str().unwrap().to_string();
        let list_thr = client
            .get(format!("{base}/api/threads"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(list_thr.status(), StatusCode::OK);
        assert!(
            !list_thr.json::<Value>().await.unwrap()["threads"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let diff_thr = client
            .get(format!("{base}/api/threads/{tid}/diff"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(diff_thr.status(), StatusCode::OK);
        assert_eq!(diff_thr.json::<Value>().await.unwrap()["ok"], true);
        let del_thr = client
            .delete(format!("{base}/api/threads/{tid}"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(del_thr.status(), StatusCode::OK);

        // Scheduled automations create + run + mark read + delete
        let auto = client
            .post(format!("{base}/api/automations"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({
                "name": "Quick health echo",
                "prompt": "Check files",
                "command": "echo auto_run_ok",
                "interval_minutes": 60
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(auto.status(), StatusCode::OK);
        let aid = auto.json::<Value>().await.unwrap()["automation"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let run = client
            .post(format!("{base}/api/automations/{aid}/run"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(run.status(), StatusCode::OK);
        let rjson: Value = run.json().await.unwrap();
        assert_eq!(rjson["run"]["status"], "ok");
        assert_eq!(rjson["run"]["unread"], true);
        let run_id = rjson["run"]["id"].as_str().unwrap().to_string();
        let rd = client
            .post(format!("{base}/api/automations/runs/{run_id}/read"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(rd.status(), StatusCode::OK);

        // PR status returns graceful JSON even outside git repo
        let pr = client
            .get(format!("{base}/api/changes/pr-status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(pr.status(), StatusCode::OK);
        assert_eq!(pr.json::<Value>().await.unwrap()["ok"], true);

        server.abort();
    }
}
