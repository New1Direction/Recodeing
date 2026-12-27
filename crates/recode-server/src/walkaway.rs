//! Recodeing "Walk Away" Edition subsystem facade.
//!
//! Re-exports the loopback `orbd` egress proxy, zero-config local CLI/auth detector,
//! Git worktree finish line, authoritative `recode-kernel` executor, persistent manager,
//! and HTTP/SSE router.

#[path = "walkaway_api.rs"]
pub mod api;
#[path = "walkaway_check.rs"]
mod check;
#[path = "walkaway_claim.rs"]
mod claim;
#[path = "walkaway_cli.rs"]
mod cli;
#[path = "egress_proxy.rs"]
pub mod egress_proxy;
#[path = "walkaway_exec.rs"]
pub mod exec;
#[path = "walkaway_git.rs"]
pub mod git;
#[path = "walkaway_handle.rs"]
pub mod handle;
#[path = "walkaway_leash.rs"]
mod leash;
#[path = "walkaway_level.rs"]
mod level;
#[path = "walkaway_lines.rs"]
mod lines;
#[path = "walkaway_meter.rs"]
mod meter;
#[path = "walkaway_ops.rs"]
mod ops;
#[path = "walkaway_persist.rs"]
mod persist;
#[path = "walkaway_race.rs"]
mod race;
#[path = "walkaway_runtime.rs"]
pub mod runtime;

pub use crate::provider_detect::{
    DetectedLocalProvider, ProviderDetectionReport, detect_local_providers,
    detect_local_providers_with,
};
pub(crate) use api::router;
pub use cli::agent_command;
pub use egress_proxy::EgressProxyHandle;
pub use exec::FixtureConfig;
pub use git::{FinishLineRequest, FinishLineResult, WorktreeDiffSummary};
pub use handle::{
    LaunchWalkAwayRequest, MAX_RING_BYTES, MAX_RING_LINES, RaceArmSpec, WalkAwayRunDetail,
    WalkAwayRunView,
};
pub use runtime::WalkAwayManager;
pub(crate) use runtime::saved_runs_file;

use crate::provider_detect::Detector;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The manager of a dashboard, which knows the `recode` program that runs tests in the sandbox.
pub(crate) fn manager(
    data_dir: Option<PathBuf>,
    recode: &Path,
    detector: Arc<Detector>,
) -> Arc<WalkAwayManager> {
    let mut manager = WalkAwayManager::open(data_dir);
    manager.detector = detector;
    manager.launcher = Some(recode.to_path_buf());
    Arc::new(manager)
}
