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

pub mod browser;
mod command;
pub mod computer_use;
mod files;
mod find;
pub mod folder_copies;
mod graph;
mod graph_cache;
mod held_folder;
mod impact;
mod installed;
pub mod live_stream;
mod page_files;
mod parallel;
mod project_files;
mod read;
pub mod sandbox;
mod search;
mod symbols;
#[cfg(feature = "vm-room")]
mod vm;

pub use command::{
    BOOTH_UNAVAILABLE, Booth, EnvAllow, EnvSecrets, ExecutionOptions, ReadPolicy, TestRoom,
    command_environment,
};
pub use files::project_path::{PathRefused, check_in_place, check_place, temporary_folder};
pub use files::{
    PATCH_MAX_DIFF_BYTES, PATCH_MAX_EDITS, PATCH_MAX_FILE_BYTES, PATCH_MAX_INPUT_BYTES,
    PATCH_MAX_REPLACEMENTS, PATCH_PREVIEW_DEFAULT_BYTES, PATCH_PREVIEW_MIN_BYTES,
    PATCH_REVIEW_FORMAT, PreparedCall, detect_valid_image, hash_file_for_patch, prepare,
    prepare_with_direct_patch, specs,
};
pub use files::{project_file, read_bytes, remove_file, write_bytes};
pub use graph::{CodeGraph, GraphEdge, GraphNode, build_code_graph};
pub use held_folder::HeldFolder;
pub use impact::{ImpactReport, SymbolLocation, analyze_impact};
pub use installed::{installed_program, safe_path_env};
pub use page_files::{NoFile, PageFiles};
pub use project_files::{FilesWanted, ProjectFile, ProjectFiles, project_files};
#[cfg(feature = "vm-room")]
pub use vm::{VmConfig, VmError};

/// Create a private working folder inside Recodeing's own data directory (`Dirs::work_dir`),
/// outside the system temp folder where sandboxed commands may write.
pub(crate) fn work_folder(prefix: &str) -> std::io::Result<tempfile::TempDir> {
    let dirs = recode_core::paths::Dirs::from_env().map_err(std::io::Error::other)?;
    recode_gate::work_folder(&dirs.work_dir(), prefix)
}

/// Verify `root` and `cwd` have not been replaced by symlinks and resolve to the same directory.
#[cfg(all(feature = "vm-room", target_os = "linux", target_arch = "x86_64"))]
pub(crate) fn verified_same_dir(
    root: &std::path::Path,
    cwd: &std::path::Path,
) -> std::io::Result<std::path::PathBuf> {
    check_in_place(root).map_err(std::io::Error::other)?;
    check_in_place(cwd).map_err(std::io::Error::other)?;
    let root = root.canonicalize()?;
    if cwd.canonicalize()? != root {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "cwd differs from project root",
        ));
    }
    Ok(root)
}

/// Create a temporary directory that only its owner can enter, list or change.
///
/// `tempfile` creates directories with the process default, which a common umask leaves readable
/// by other local users. On Unix this requests mode `0700` at creation, so there is no window in
/// which the directory is wider. With no `parent`, the system temporary directory is used.
///
/// # Limits
/// On other platforms the platform default applies. This does not protect against the same user,
/// an administrator, or a parent directory that others can replace.
pub fn private_tempdir(
    prefix: &str,
    parent: Option<&std::path::Path>,
) -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    match parent {
        Some(parent) => builder.tempdir_in(parent),
        None => builder.tempdir(),
    }
}

#[cfg(all(test, unix))]
mod private_tempdir_tests {
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn directories_are_owner_only_whatever_the_parent_allows() {
        let parent = tempfile::tempdir().unwrap();
        std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let inside = super::private_tempdir("recode-test-", Some(parent.path())).unwrap();
        assert_eq!(mode(inside.path()), 0o700);
        assert!(inside.path().starts_with(parent.path()));
        let system = super::private_tempdir("recode-test-", None).unwrap();
        assert_eq!(mode(system.path()), 0o700);
    }
}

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
    let (clean, findings) = recode_tape::redact::redact_string_cow(text);
    if !findings.is_empty()
        && recode_tape::redact::has_value_findings(clean.as_ref())
        && !recode_tape::redact::redact_string_cow(clean.as_ref())
            .1
            .is_empty()
    {
        return Err("output could not be safely redacted".into());
    }
    Ok(clean.into_owned())
}
