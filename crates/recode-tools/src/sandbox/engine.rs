//! Installing the sandbox engine, `unkernel`, into Recodeing's sandbox runtime folder. The version
//! is pinned, the same one the dashboard builds against, and npm runs none of the package's
//! install scripts, so setting up the sandbox runs no code from the registry outside the VM worker.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

/// The `unkernel` release the sandbox worker is written for. Keep it equal to the dashboard's
/// (`crates/recode-server/ui/package.json`).
pub(super) const UNKERNEL_VERSION: &str = "0.3.0-261129-61519ce";

/// Install the pinned `unkernel` into `runtime_dir` unless that version is already there. A
/// different installed version, such as an unpinned one from an earlier Recodeing, is replaced.
pub(super) fn ensure_installed(
    npm_bin: &Path,
    node_bin: &Path,
    runtime_dir: &Path,
) -> Result<(), String> {
    let installed_pkg = runtime_dir.join("node_modules/unkernel/package.json");
    if is_installed(&installed_pkg) {
        return Ok(());
    }
    static INSTALL_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = INSTALL_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| "Sandbox setup lock interrupted.".to_string())?;
    if is_installed(&installed_pkg) {
        return Ok(());
    }
    let package = format!("unkernel@{UNKERNEL_VERSION}");
    let mut cmd = Command::new(npm_bin);
    cmd.args([
        "install",
        "--no-audit",
        "--no-fund",
        "--ignore-scripts",
        "--save-exact",
        "--loglevel=error",
        package.as_str(),
    ])
    .current_dir(runtime_dir)
    .stdin(Stdio::null());
    if let Some(node_dir) = node_bin.parent() {
        let existing = std::env::var_os("PATH").unwrap_or_default();
        let paths = std::iter::once(node_dir.to_path_buf()).chain(std::env::split_paths(&existing));
        if let Ok(joined) = std::env::join_paths(paths.collect::<Vec<PathBuf>>()) {
            cmd.env("PATH", joined);
        }
    }
    let out = cmd
        .output()
        .map_err(|err| format!("Failed to install sandbox engine (`unkernel`): {err}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "Could not set up the Linux sandbox engine (internet needed on first setup): {}",
            stderr.trim()
        ));
    }
    Ok(())
}

/// Whether `package_json` is the manifest of the pinned `unkernel`.
fn is_installed(package_json: &Path) -> bool {
    std::fs::read_to_string(package_json)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|manifest| {
            manifest["name"] == "unkernel" && manifest["version"] == UNKERNEL_VERSION
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pinned_version_counts_as_installed() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("package.json");
        assert!(!is_installed(&manifest), "nothing installed");
        std::fs::write(&manifest, r#"{"name":"unkernel","version":"0.4.0"}"#).unwrap();
        assert!(!is_installed(&manifest), "another version");
        let pinned = format!(r#"{{"name":"unkernel","version":"{UNKERNEL_VERSION}"}}"#);
        std::fs::write(&manifest, pinned).unwrap();
        assert!(is_installed(&manifest));
    }

    #[test]
    fn the_pin_matches_the_dashboards_unkernel() {
        let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("../recode-server/ui/package.json");
        let text = std::fs::read_to_string(ui).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            manifest["optionalDependencies"]["unkernel"],
            UNKERNEL_VERSION
        );
    }
}
