//! Project file tools and foreground command execution.
//!
//! # Limits
//! Only regular UTF-8 files up to 256 KiB are supported. Paths must be inside the project and
//! may not traverse symlinks. The path checks are not an operating-system sandbox and can race
//! concurrent filesystem changes. Commands currently run in the foreground with a bounded timeout;
//! background jobs, multi-file patching and many other tools are not built. Search uses
//! ignore-aware Rust walking and the C++ regex engine; it is bounded and is not the full
//! `rce_search` interface.

mod command;
mod files;
mod search;
mod vm;

pub use command::{Booth, ExecutionOptions, ReadPolicy};
pub use files::{PreparedCall, prepare, specs};
pub use vm::{VmConfig, VmError, run_vm_check};
