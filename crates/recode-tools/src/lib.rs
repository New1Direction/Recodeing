//! Project file tools and foreground command execution.
//!
//! # Limits
//! Reads and edits support regular UTF-8 files up to 8 MiB; whole-file writes and edit inputs are
//! limited to 256 KiB. Large edits also have line and match limits. Paths must be inside the project
//! and may not traverse symlinks. The path checks are not an
//! operating-system sandbox and can race concurrent filesystem changes. Commands currently run
//! in the foreground with a bounded timeout; background jobs and many other tools are not built.
//! Multi-file edits use exact matches in existing files and are not atomic. Search uses
//! ignore-aware Rust walking and the C++ regex and glob engines; it is bounded and is not the
//! full `rce_search` interface. File finding can rank a bounded set of glob matches with the C++
//! fuzzy scorer; it does not use the C++ tree walker.

mod command;
mod files;
mod find;
mod search;
mod vm;

pub use command::{Booth, ExecutionOptions, ReadPolicy};
pub use files::{
    PATCH_MAX_DIFF_BYTES, PATCH_MAX_EDITS, PATCH_MAX_FILE_BYTES, PATCH_MAX_INPUT_BYTES,
    PATCH_MAX_REPLACEMENTS, PATCH_PREVIEW_DEFAULT_BYTES, PATCH_PREVIEW_MIN_BYTES,
    PATCH_REVIEW_FORMAT, PreparedCall, prepare, specs,
};
pub use vm::{VmConfig, VmError, run_vm_check};

/// Encode untrusted display text as a JSON string without terminal or bidirectional controls.
pub(crate) fn encode_display_text(text: &str) -> Result<String, String> {
    let encoded = serde_json::to_string(text).map_err(|_| "cannot encode text for display")?;
    let mut escaped = String::new();
    for ch in encoded.chars() {
        if ch.is_control()
            || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            escaped.push_str(&format!("\\u{:04x}", ch as u32));
        } else {
            escaped.push(ch);
        }
    }
    Ok(escaped)
}

pub(crate) fn redact_complete_output(text: &str) -> Result<String, String> {
    let (clean, _) = recode_tape::redact::redact_string(text);
    if !recode_tape::redact::scan(&serde_json::Value::String(clean.clone())).is_empty() {
        return Err("output could not be safely redacted".into());
    }
    Ok(clean)
}
