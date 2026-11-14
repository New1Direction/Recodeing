//! Project file tools and foreground command execution.
//!
//! # Limits
//! Reads and edits support regular UTF-8 files up to 8 MiB; whole-file writes and edit inputs are
//! limited to 256 KiB. Large edits also have line and match limits. Paths must be inside the project
//! and may not traverse symlinks. The path checks are not an
//! operating-system sandbox and can race concurrent filesystem changes. Commands currently run
//! in the foreground with a bounded timeout; background jobs, multi-file patching and many other
//! tools are not built. Search uses
//! ignore-aware Rust walking and the C++ regex and glob engines; it is bounded and is not the
//! full `rce_search` interface. File finding supports globs, not fuzzy queries.

mod command;
mod files;
mod find;
mod search;
mod vm;

pub use command::{Booth, ExecutionOptions, ReadPolicy};
pub use files::{PreparedCall, prepare, specs};
pub use vm::{VmConfig, VmError, run_vm_check};

pub(crate) fn redact_complete_output(text: &str) -> Result<String, String> {
    let (clean, _) = recode_tape::redact::redact_string(text);
    if !recode_tape::redact::scan(&serde_json::Value::String(clean.clone())).is_empty() {
        return Err("output could not be safely redacted".into());
    }
    Ok(clean)
}
