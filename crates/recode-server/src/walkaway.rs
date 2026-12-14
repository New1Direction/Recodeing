//! Recodeing "Walk Away" Edition subsystem facade.
//!
//! Re-exports the loopback `orbd` egress proxy, zero-config local CLI/auth detector,
//! Git worktree finish line, authoritative `recode-kernel` executor, persistent manager,
//! and HTTP/SSE router.

#[path = "walkaway_api.rs"]
pub mod api;
#[path = "egress_proxy.rs"]
pub mod egress_proxy;
#[path = "walkaway_exec.rs"]
pub mod exec;
#[path = "walkaway_git.rs"]
pub mod git;
#[path = "walkaway_handle.rs"]
pub mod handle;
#[path = "walkaway_ops.rs"]
mod ops;
#[path = "walkaway_persist.rs"]
mod persist;
#[path = "provider_detect.rs"]
pub mod provider_detect;
#[path = "walkaway_runtime.rs"]
pub mod runtime;

pub(crate) use api::router;
pub use egress_proxy::EgressProxyHandle;
pub use exec::FixtureConfig;
pub use git::{FinishLineRequest, FinishLineResult, WorktreeDiffSummary};
pub use handle::{
    LaunchWalkAwayRequest, MAX_RING_BYTES, MAX_RING_LINES, RaceArmSpec, WalkAwayRunDetail,
    WalkAwayRunView,
};
pub use provider_detect::{
    DetectedLocalProvider, ProviderDetectionReport, detect_local_providers,
    detect_local_providers_with,
};
pub use runtime::WalkAwayManager;
