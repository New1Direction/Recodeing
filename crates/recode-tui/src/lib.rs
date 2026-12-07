//! The terminal UI: prompt editor, board, meter, mix view.

pub mod bridge;
pub mod headless;
pub mod monitor;
pub mod render;
pub mod runtime;
pub mod sanitize;
pub mod state;

pub use runtime::{TuiError, run};

/// Configuration for running the interactive terminal UI.
#[derive(Clone, Debug)]
pub struct TuiConfig {
    pub model: String,
    pub provider: String,
    pub gate_mode: String,
    pub show_thinking: bool,
    pub initial_context: Option<String>,
    pub startup_notices: Vec<String>,
    pub theme: recode_core::theme::ThemePack,
    pub available_themes: Vec<recode_core::theme::ThemePack>,
    pub checklist_path: Option<std::path::PathBuf>,
    pub mcp_socket: Option<std::path::PathBuf>,
}
