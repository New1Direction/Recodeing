//! Safe Rust access to Recodeing's native C and C++ libraries.
//!
//! # Limits
//! The process and jail wrappers are available on Unix. Only selected native and engine APIs are
//! wrapped. A jail can only enforce the protections supported by the host operating system.

mod engine;
#[cfg(unix)]
mod process;

pub use engine::{
    EngineError, Glob, LocateResult, LocateRung, Match, NearestMatch, Regex, UnifiedDiff,
    diff_unified, locate, locate_exact,
};
#[cfg(unix)]
pub use process::{
    JailCapabilities, NativeError, ProcessOptions, ProcessResult, file_has_visible_xattrs,
    jail_main, open_directory, open_regular_beneath, probe_jail, run, run_cancellable, sha256,
    wrap_jail, wrap_jail_with_protected,
};
