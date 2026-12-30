//! A build cache that Go can write in the booth.
//!
//! Go keeps what it compiled in the person's cache folder and cannot work without one. The booth
//! makes that folder read-only, so `go test` failed: with "permission denied", or, when the folder
//! was there and lacked the standard library, with "package testing is not in std", which sends
//! whoever reads it to look for an error in the code. A project gets a cache of its own instead:
//! see [`super::tool_cache`].
//!
//! # Limits
//!
//! - The first Go command in a project compiles the standard library again.
//! - Modules are still read from the person's module folder, and downloading one needs the network.

use super::tool_cache::Tool;
use std::path::PathBuf;

pub(super) const GO: Tool = Tool {
    folder: "go",
    variable: "GOCACHE",
    programs: &["go", "gotestsum"],
    files: &["go.mod", "go.work"],
    usual,
};

/// Where Go keeps its cache when nothing says otherwise.
fn usual(var: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let home = var("HOME").map(PathBuf::from);
    let caches = if cfg!(target_os = "macos") {
        home?.join("Library/Caches")
    } else {
        let named = var("XDG_CACHE_HOME").map(PathBuf::from);
        named.or_else(|| home.map(|home| home.join(".cache")))?
    };
    Some(caches.join("go-build"))
}
