//! Where the Mac app is installed and which version it is, for the readiness report and
//! `recode update`, which warn when the app and the CLI differ.

use crate::{dashboard, terminal_safe};
use std::path::{Path, PathBuf};

pub(crate) fn find_installed_macos_app_in(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates
        .iter()
        .find(|candidate| candidate.join("Contents/Info.plist").is_file())
        .cloned()
}

pub(crate) fn find_installed_macos_app(home: Option<&Path>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(home) = home {
        candidates.push(home.join("Applications/Recodeing.app"));
    }
    candidates.push(PathBuf::from("/Applications/Recodeing.app"));
    find_installed_macos_app_in(&candidates)
}

pub(crate) fn macos_app_version(app_path: &Path) -> Option<String> {
    let xml = std::fs::read_to_string(app_path.join("Contents/Info.plist")).ok()?;
    dashboard::read_plist_string(&xml, "CFBundleShortVersionString")
}

pub(crate) fn format_install_lines(
    cli_version: &str,
    cli_path: Option<&Path>,
    mac_app: Option<(&Path, Option<&str>)>,
) -> Vec<String> {
    let mut lines = Vec::new();
    match cli_path {
        Some(path) => lines.push(format!(
            "Recode CLI: v{cli_version} ({})",
            terminal_safe(&path.display().to_string())
        )),
        None => lines.push(format!("Recode CLI: v{cli_version}")),
    }
    if let Some((app_path, app_ver)) = mac_app {
        let safe_app = terminal_safe(&app_path.display().to_string());
        match app_ver {
            Some(ver) => {
                let safe_ver = terminal_safe(ver);
                lines.push(format!("Mac app: Recodeing.app v{safe_ver} ({safe_app})"));
                if ver != cli_version {
                    lines.push(format!(
                        "Warning: CLI (v{cli_version}) and Recodeing.app (v{safe_ver}) have different versions. Re-run the installer so both match."
                    ));
                }
            }
            None => lines.push(format!(
                "Mac app: Recodeing.app ({safe_app}; version unknown)"
            )),
        }
    }
    lines
}
