//! What a swarm run is started with.

use recode_core::config::{GateMode, ToolSettings};
use recode_core::paths::Dirs;
use recode_core::{CancellationToken, Provider};
use recode_store::Store;
use std::path::PathBuf;
use std::sync::Arc;

/// Providers for the four roles. They may all point to the same provider.
pub struct SwarmProviders {
    pub investigator: Arc<dyn Provider>,
    pub test_scout: Arc<dyn Provider>,
    pub builder: Arc<dyn Provider>,
    pub reviewer: Arc<dyn Provider>,
}

impl SwarmProviders {
    pub fn single(provider: Arc<dyn Provider>) -> Self {
        Self {
            investigator: provider.clone(),
            test_scout: provider.clone(),
            builder: provider.clone(),
            reviewer: provider,
        }
    }
}

/// Settings for one swarm run. The workspace parent must already exist outside the project.
pub struct SwarmOptions {
    pub project: PathBuf,
    pub home: PathBuf,
    pub workspace_parent: PathBuf,
    pub model: String,
    pub gate_mode: GateMode,
    /// `tools` of the settings: what they switch off no role has.
    pub tools: ToolSettings,
    pub store: Option<Arc<Store>>,
    /// Whether the turns in `store` are recorded for the debugger.
    pub is_recording: bool,
    /// Optional user config and initial guidance; mention expansion is disabled by the agent.
    pub dirs: Option<Dirs>,
    /// An explicitly requested check, or `None` to run no commands.
    pub check: Option<SwarmCheck>,
    /// Shared across all roles; absent preserves the per-role limits only.
    pub budget: Option<Arc<crate::budget::RunBudget>>,
    /// Ask the builder to consider one reviewer report, then review the resulting changes again.
    pub review_repair: bool,
    /// Allow swarm roles to request bounded local worker batches with temporary snapshots.
    pub local_workers: bool,
    /// Request interruption of role turns and the optional check; in-flight effects are not undone.
    pub cancel: Option<CancellationToken>,
}

impl SwarmOptions {
    /// A run on a copy of `project` in `workspace_parent`, asking before each change, with nothing else chosen.
    pub fn new(project: PathBuf, workspace_parent: PathBuf, model: impl Into<String>) -> Self {
        Self {
            project,
            home: workspace_parent.clone(),
            workspace_parent,
            model: model.into(),
            gate_mode: GateMode::Ask,
            tools: ToolSettings::default(),
            store: None,
            is_recording: false,
            dirs: None,
            check: None,
            budget: None,
            review_repair: false,
            local_workers: false,
            cancel: None,
        }
    }
}

/// A user-requested foreground command. The sandbox is always required.
pub struct SwarmCheck {
    pub command: String,
    pub launcher: Option<PathBuf>,
    pub timeout_ms: u64,
    pub vm: Option<Arc<dyn recode_tools::TestRoom>>,
}
