//! The terminal UI: prompt editor, board, meter, mix view.

pub mod bridge;
mod chrome;
mod error;
pub mod headless;
mod markdown;
pub mod monitor;
mod palette;
pub mod render;
mod riff_menu;
pub mod runtime;
pub mod sanitize;
pub mod state;
mod transcript;

pub use runtime::{TuiError, run};

/// Configuration for running the interactive terminal UI.
#[derive(Clone, Debug)]
pub struct TuiConfig {
    pub model: String,
    pub provider: String,
    pub gate_mode: String,
    /// The command booth's mode (`off`, `auto` or `required`), shown on screen.
    pub booth: Option<String>,
    /// What commands in the booth may reach when that is more than nothing (`allow`, `loopback`).
    pub network: Option<String>,
    pub show_thinking: bool,
    pub initial_context: Option<String>,
    pub startup_notices: Vec<String>,
    pub theme: recode_core::theme::ThemePack,
    pub available_themes: Vec<recode_core::theme::ThemePack>,
    pub checklist_path: Option<std::path::PathBuf>,
    pub mcp_socket: Option<std::path::PathBuf>,
    /// Unplugged mode is on (`--unplugged`); the screen says so wherever the gate is shown.
    pub unplugged: bool,
}
