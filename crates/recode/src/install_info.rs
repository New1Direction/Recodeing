//! Where the Mac app is installed and which version it is, for the readiness report and
//! `recode update`, which warn when the app and the CLI differ.

use crate::terminal_safe;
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

/// Extract a `<string>` value for `<key>` from a macOS `Info.plist`.
pub(crate) fn read_plist_string(plist_xml: &str, key: &str) -> Option<String> {
    let needle = format!("<key>{key}</key>");
    let (_, after_key) = plist_xml.split_once(&needle)?;
    let (_, after_open) = after_key.split_once("<string>")?;
    let (value, _) = after_open.split_once("</string>")?;
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(crate) fn macos_app_version(app_path: &Path) -> Option<String> {
    let xml = std::fs::read_to_string(app_path.join("Contents/Info.plist")).ok()?;
    read_plist_string(&xml, "CFBundleShortVersionString")
}

pub(crate) fn print_local_install_summary(cli_version: &str, exe: Option<&Path>) {
    let mac_app = if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        find_installed_macos_app(home.as_deref()).map(|path| {
            let version = macos_app_version(&path);
            (path, version)
        })
    } else {
        None
    };
    for line in format_install_lines(
        cli_version,
        exe,
        mac_app
            .as_ref()
            .map(|(path, version)| (path.as_path(), version.as_deref())),
    ) {
        println!("{line}");
    }
}

fn has_command_on_path(bin: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| dir.join(bin).is_file())
}

pub(crate) fn print_channel_and_deploy_readiness(exe: Option<&Path>) {
    let method = crate::update_check::detect_install_method(exe);
    let channel = match method {
        crate::update_check::InstallMethod::Homebrew => "Homebrew (`brew upgrade recode`)",
        crate::update_check::InstallMethod::Npm => "npm / npx (`npx recodeing@latest`)",
        crate::update_check::InstallMethod::CargoOrDev => "Cargo / workspace build",
        crate::update_check::InstallMethod::Installer => {
            "Direct verified installer (`recode update`)"
        }
    };
    println!("Install channel: {channel}");
    if let Some(distro) = detect_wsl_environment() {
        println!(
            "Windows WSL2 runtime: {} (full Linux kernel bwrap/Landlock Booth sandbox enabled)",
            terminal_safe(&distro)
        );
    }
    let mut deploy_clis = Vec::new();
    for (bin, label) in [
        ("gh", "GitHub Pages (`gh`)"),
        ("wrangler", "Cloudflare Pages (`wrangler`)"),
        ("vercel", "Vercel (`vercel`)"),
    ] {
        if has_command_on_path(bin) {
            deploy_clis.push(label);
        }
    }
    if deploy_clis.is_empty() {
        println!(
            "Ship public deploy CLIs: none on PATH (install `gh`, `wrangler`, or `vercel` for 1-click public URLs)."
        );
    } else {
        println!("Ship public deploy CLIs: {}", deploy_clis.join(", "));
    }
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

pub(crate) fn detect_wsl_distro_from(
    env_distro: Option<&str>,
    proc_version: Option<&str>,
) -> Option<String> {
    if let Some(d) = env_distro.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(d.to_owned());
    }
    let ver = proc_version?.to_ascii_lowercase();
    if ver.contains("microsoft") || ver.contains("wsl") {
        return Some("WSL2".to_owned());
    }
    None
}

pub(crate) fn detect_wsl_environment() -> Option<String> {
    let env_distro = std::env::var("WSL_DISTRO_NAME").ok();
    let proc_ver = std::fs::read_to_string("/proc/version").ok();
    detect_wsl_distro_from(env_distro.as_deref(), proc_ver.as_deref())
}

#[cfg(test)]
mod wsl_tests {
    use super::detect_wsl_distro_from;

    #[test]
    fn detects_wsl_distro_from_env_or_proc_version() {
        assert_eq!(
            detect_wsl_distro_from(Some("Ubuntu-24.04"), None).as_deref(),
            Some("Ubuntu-24.04")
        );
        assert_eq!(
            detect_wsl_distro_from(
                None,
                Some("Linux version 5.15.167.4-microsoft-standard-WSL2 (root@build)")
            )
            .as_deref(),
            Some("WSL2")
        );
        assert_eq!(
            detect_wsl_distro_from(None, Some("Darwin Kernel Version 24.1.0")),
            None
        );
    }
}
