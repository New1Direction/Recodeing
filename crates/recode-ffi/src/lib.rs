//! Safe Rust access to Recodeing's native C and C++ libraries.
//!
//! # Limits
//! The process and jail wrappers are available on Unix. Other native and engine APIs are not yet
//! wrapped. A jail can only enforce the protections supported by the host operating system.

mod engine;
#[cfg(unix)]
mod process;

pub use engine::{EngineError, Match, Regex, locate_exact};
#[cfg(unix)]
pub use process::{NativeError, ProcessOptions, ProcessResult, jail_main, run, sha256, wrap_jail};
