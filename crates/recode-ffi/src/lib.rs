//! Safe Rust access to Recodeing's native C and C++ libraries.
//!
//! # Limits
//! The process, jail, watch, memory and clone wrappers are available on Unix. Only selected native
//! and engine APIs are wrapped. A jail can only enforce the protections supported by the host
//! operating system.

#[cfg(unix)]
mod clone;
mod engine;
#[cfg(unix)]
pub mod fastdb;
pub mod groups;
#[cfg(unix)]
mod jailed;
#[cfg(unix)]
mod memory;
#[cfg(unix)]
mod process;
#[cfg(unix)]
mod watch;

#[cfg(unix)]
pub use clone::{CloneError, CloneLimits, Cloned, clone_tree};
pub use engine::{
    EngineError, FUZZY_MAX_CANDIDATES, FUZZY_MAX_INPUT_BYTES, FUZZY_MAX_QUERY_BYTES,
    FUZZY_MAX_RESULTS, Glob, LocateResult, LocateRung, Match, NearestMatch, Regex, UnifiedDiff,
    diff_unified, diff_unified_with_context, fuzzy_rank_indices, locate, locate_exact,
};
#[cfg(unix)]
pub use jailed::{end_jailed, jailed};
#[cfg(unix)]
pub use memory::{Memory, Pressure, memory};
#[cfg(unix)]
pub use process::{
    DirectoryEntry, DirectoryEntryKind, JailCapabilities, JailPolicy, NativeError, ProcessOptions,
    ProcessResult, Usage, can_hide_reads, can_refuse_servers, clone_open_file_to_dir,
    clone_or_copy_file, file_has_acls, file_has_visible_xattrs, is_ignored, jail_main,
    list_directory, list_directory_prefix, mount_overlayfs, open_child_directory, open_directory,
    open_regular_beneath, probe_jail, reflink_file, register_staged_mount, run, run_cancellable,
    run_streaming, sha256, unmount_overlayfs, unregister_staged_mount, wrap_jail,
    wrap_jail_with_policy, wrap_jail_with_protected,
};
#[cfg(unix)]
pub use watch::{Watch, Woken};
