//! The terminal UI: prompt editor, board, meter, mix view.

mod access;
pub mod bridge;
mod chrome;
mod error;
pub(crate) mod file_copy;
pub mod headless;
mod input_edit;
mod markdown;
mod model_list;
mod model_picker;
pub mod monitor;
mod palette;
pub mod render;
mod rewind_picker;
mod riff_menu;
pub mod runtime;
pub mod sanitize;
pub mod state;
mod transcript;
mod work_mode;

pub use access::{AccessHook, AccessNow};
pub use model_list::{ModelListHook, TuiModels};
pub use runtime::{TuiError, leave_screen, run};

/// One switchable provider + model entry shown in `/model`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TuiModelOption {
    pub provider: String,
    pub model: String,
    pub label: String,
}

/// What a conversation goes on with after `/model`.
pub struct SwitchedModel {
    pub provider: std::sync::Arc<dyn recode_core::Provider>,
    pub connection: String,
    pub model: String,
    /// Why the next start does not know of it, if it does not.
    pub not_saved: Option<String>,
}

/// Result of resolving and building a live provider backend for `/model`.
pub type TuiModelSwitchOutcome = Result<SwitchedModel, String>;

type SwitchFn =
    dyn Fn(&str, &str, &[TuiModelOption]) -> TuiModelSwitchOutcome + Send + Sync + 'static;

/// Cloneable callback hook allowing `recode-tui` to build new provider backends on `/model`.
#[derive(Clone, Default)]
pub struct ModelSwitchHook(Option<std::sync::Arc<SwitchFn>>);

impl ModelSwitchHook {
    pub fn new<F>(f: F) -> Self
    where
        F: Fn(&str, &str, &[TuiModelOption]) -> TuiModelSwitchOutcome + Send + Sync + 'static,
    {
        Self(Some(std::sync::Arc::new(f)))
    }

    pub fn switch(
        &self,
        target: &str,
        current_provider: &str,
        available: &[TuiModelOption],
    ) -> Option<TuiModelSwitchOutcome> {
        self.0
            .as_ref()
            .map(|f| f(target, current_provider, available))
    }
}

impl std::fmt::Debug for ModelSwitchHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "ModelSwitchHook(Some)"
        } else {
            "ModelSwitchHook(None)"
        })
    }
}

pub use rewind_picker::{REWIND_POINTS_SHOWN, RewindRequest, RewindTo, TuiRewindPoint};

/// One saved project conversation (`Take`) entry shown in `/resume`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TuiTakeOption {
    pub id: String,
    pub title: String,
    pub model: String,
    pub message_count: u64,
}

/// Live Keep Rolling check configuration toggled via `/until`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TuiUntilSpec {
    pub command: String,
    pub minutes: u64,
    pub lock_tests: bool,
    pub sandboxed: bool,
}

type TeleportFn = dyn Fn(&str, &str, &str) -> Result<String, String> + Send + Sync + 'static;

/// Cloneable callback hook allowing `/web` in `recode-tui` to teleport the active `Take` into
/// Web / Desktop Studio.
#[derive(Clone, Default)]
pub struct WebTeleportHook(Option<std::sync::Arc<TeleportFn>>);

impl WebTeleportHook {
    pub fn new<F>(f: F) -> Self
    where
        F: Fn(&str, &str, &str) -> Result<String, String> + Send + Sync + 'static,
    {
        Self(Some(std::sync::Arc::new(f)))
    }

    pub fn teleport(
        &self,
        take_id: &str,
        provider: &str,
        model: &str,
    ) -> Option<Result<String, String>> {
        self.0.as_ref().map(|f| f(take_id, provider, model))
    }
}

impl std::fmt::Debug for WebTeleportHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "WebTeleportHook(Some)"
        } else {
            "WebTeleportHook(None)"
        })
    }
}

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
    /// Connected models offered by the interactive `/model` picker.
    pub available_models: Vec<TuiModelOption>,
    /// Where the picker reads its rows again.
    pub model_list: ModelListHook,
    /// Live provider factory invoked when the user switches models via `/model`.
    pub model_switcher: ModelSwitchHook,
    /// Changes what the agent may do without asking, on `/access`.
    pub access: AccessHook,
    /// Live Studio launcher invoked when the user runs `/web` (`/studio`).
    pub web_teleporter: WebTeleportHook,
    /// Whether this program has the dashboard, so that advice may send a person there.
    pub has_dashboard: bool,
    /// Cancelled when the program is asked to end: the turn stops, and the screen closes.
    pub stop: recode_core::CancellationToken,
}
