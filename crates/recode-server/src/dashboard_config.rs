//! What the launcher tells the dashboard at the start, and why a start can fail.

use recode_core::Coded;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::PathBuf;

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
    /// Models to offer beside those of the connected accounts, which the dashboard reads itself.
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
    /// copies, from `RECODE_UI_DIR` and checked by [`live_ui::ui_dir_from_env`](crate::live_ui::ui_dir_from_env). `None` serves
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
    /// Commands could not be kept from the dashboard.
    #[error(transparent)]
    Servers(#[from] recode_ext::own_servers::ServersError),
}

impl Coded for DashboardError {
    fn code(&self) -> &'static str {
        match self {
            Self::Random => "dashboard_random_unavailable",
            Self::Listener(_) => "dashboard_listener_failed",
            Self::Bots(_) => "dashboard_bots_failed",
            Self::Servers(error) => error.code(),
        }
    }
}
