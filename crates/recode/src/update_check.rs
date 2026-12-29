//! Non-blocking cached update checks (`HEAD` to GitHub `releases/latest`).

use anyhow::{Context, Result, bail};
use recode_core::paths::Dirs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const LATEST_RELEASE_URL: &str =
    "https://github.com/New1Direction/Recodeing/releases/latest";
const EXPECTED_TAG_PREFIX: &str = "https://github.com/New1Direction/Recodeing/releases/tag/";
const CHECK_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const CACHE_FILE_NAME: &str = "update-check.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InstallMethod {
    Homebrew,
    Npm,
    Installer,
    CargoOrDev,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UpdateCache {
    pub checked_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed_version: Option<String>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(crate) fn cache_path(dirs: &Dirs) -> PathBuf {
    dirs.cache.join(CACHE_FILE_NAME)
}

pub(crate) fn detect_install_method(exe: Option<&Path>) -> InstallMethod {
    let Some(path) = exe else {
        return InstallMethod::Installer;
    };
    let s = path.to_string_lossy();
    if s.contains("/Cellar/") || s.contains("/homebrew/") || s.contains("/linuxbrew/") {
        InstallMethod::Homebrew
    } else if s.contains("/Caches/recodeing/")
        || s.contains("/.cache/recodeing/")
        || s.contains("/node_modules/")
    {
        InstallMethod::Npm
    } else if s.contains("/target/debug/") || s.contains("/target/release/") {
        InstallMethod::CargoOrDev
    } else {
        InstallMethod::Installer
    }
}

pub(crate) fn upgrade_command(method: InstallMethod) -> &'static str {
    match method {
        InstallMethod::Homebrew => "brew upgrade recode",
        InstallMethod::Npm => "npx recodeing@latest",
        InstallMethod::Installer | InstallMethod::CargoOrDev => "recode update",
    }
}

pub(crate) fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    let mut parts = trimmed.split('.');
    let major: u64 = parse_u64_digits(parts.next()?)?;
    let minor: u64 = parse_u64_digits(parts.next()?)?;
    let patch: u64 = parse_u64_digits(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn parse_u64_digits(seg: &str) -> Option<u64> {
    if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    seg.parse().ok()
}

pub(crate) fn is_newer(latest: &str, current: &str) -> bool {
    matches!(
        (parse_semver(latest), parse_semver(current)),
        (Some(l), Some(c)) if l > c
    )
}

fn display_version(tag: &str) -> String {
    format!("v{}", tag.trim().trim_start_matches(['v', 'V']))
}

pub(crate) fn extract_tag_from_headers(headers: &str) -> Option<String> {
    for line in headers.lines() {
        let trimmed = line.trim();
        let Some((name, val)) = trimmed.split_once(':') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("location") {
            continue;
        }
        let loc = val.trim();
        let candidate = loc
            .strip_prefix(EXPECTED_TAG_PREFIX)
            .or_else(|| loc.strip_prefix("/New1Direction/Recodeing/releases/tag/"))?;
        let tag = candidate
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim()
            .trim_end_matches('/');
        if parse_semver(tag).is_some() {
            return Some(display_version(tag));
        }
    }
    None
}

pub(crate) fn format_update_notice(current: &str, latest: &str, method: InstallMethod) -> String {
    format!(
        "Update available: {} -> {} — run '{}' (or 'recode update --dismiss' to skip)",
        display_version(current),
        display_version(latest),
        upgrade_command(method),
    )
}

fn env_truthy(name: &str) -> bool {
    std::env::var(name).is_ok_and(|raw| {
        let trimmed = raw.trim();
        !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("false") && trimmed != "0"
    })
}

pub(crate) fn should_auto_check(
    settings_enabled: bool,
    is_interactive: bool,
    is_mock_or_demo: bool,
) -> bool {
    if !settings_enabled || !is_interactive || is_mock_or_demo {
        return false;
    }
    !env_truthy("CI") && !env_truthy("GITHUB_ACTIONS") && !env_truthy("RECODE_NO_UPDATE_CHECK")
}

pub(crate) fn load_cache(path: &Path) -> Option<UpdateCache> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn save_cache(path: &Path, cache: &UpdateCache) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create cache directory {}", parent.display()))?;
    }
    let body = serde_json::to_vec_pretty(cache)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(CACHE_FILE_NAME);
    let tmp = path.with_file_name(format!("{file_name}.tmp.{}.{nanos}", std::process::id()));
    std::fs::write(&tmp, body)
        .with_context(|| format!("cannot write temporary update cache {}", tmp.display()))?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("cannot save update cache {}", path.display()));
    }
    Ok(())
}

/// A new folder for the installer, which runs outside the sandbox. No command of an agent can change it there.
fn folder_for_installer() -> Result<tempfile::TempDir> {
    let dirs = Dirs::from_env().context("cannot find Recodeing's folder")?;
    let made = recode_gate::work_folder(&dirs.work_dir(), "recode-update-");
    made.context("cannot create a folder for the update")
}

pub(crate) fn fetch_latest_release_tag(timeout_secs: u64) -> Result<String> {
    let timeout_str = timeout_secs.clamp(1, 30).to_string();
    let output = recode_tape::checkout::curl_command()
        .args([
            "-sSI",
            "--max-time",
            &timeout_str,
            "--proto",
            "=https",
            "--tlsv1.2",
            LATEST_RELEASE_URL,
        ])
        .output()
        .context("cannot run `curl` to check for updates")?;
    if !output.status.success() {
        bail!(
            "update check request failed (exit status {})",
            output.status
        );
    }
    let headers = String::from_utf8_lossy(&output.stdout);
    extract_tag_from_headers(&headers)
        .context("GitHub latest release redirect did not include a release version tag")
}

pub(crate) fn record_latest(dirs: &Dirs, latest: &str) {
    let path = cache_path(dirs);
    let mut cache = load_cache(&path).unwrap_or_default();
    cache.checked_at_ms = now_ms();
    cache.latest_version = Some(display_version(latest));
    let _ = save_cache(&path, &cache);
}

pub(crate) fn check_on_startup(
    dirs: &Dirs,
    current: &str,
    exe: Option<&Path>,
    settings_enabled: bool,
    is_interactive: bool,
    is_mock_or_demo: bool,
) -> Option<String> {
    if !should_auto_check(settings_enabled, is_interactive, is_mock_or_demo) {
        return None;
    }
    let path = cache_path(dirs);
    let cache = load_cache(&path);
    let now = now_ms();
    let stale = cache
        .as_ref()
        .is_none_or(|c| now.saturating_sub(c.checked_at_ms) >= CHECK_TTL_MS);

    if stale {
        let refresh_path = path.clone();
        let existing_dismissed = cache.as_ref().and_then(|c| c.dismissed_version.clone());
        let existing_latest = cache.as_ref().and_then(|c| c.latest_version.clone());
        let _ = std::thread::Builder::new()
            .name("recode-update-check".into())
            .spawn(move || {
                let refreshed = match fetch_latest_release_tag(2) {
                    Ok(tag) => Some(tag),
                    Err(_) => existing_latest,
                };
                let next = UpdateCache {
                    checked_at_ms: now_ms(),
                    latest_version: refreshed,
                    dismissed_version: existing_dismissed,
                };
                let _ = save_cache(&refresh_path, &next);
            });
    }

    let cached = cache?;
    let latest = cached.latest_version.as_deref()?;
    if !is_newer(latest, current) {
        return None;
    }
    if cached
        .dismissed_version
        .as_deref()
        .is_some_and(|d| parse_semver(d) == parse_semver(latest))
    {
        return None;
    }
    let method = detect_install_method(exe);
    Some(format_update_notice(current, latest, method))
}

pub(crate) fn dismiss_latest(dirs: &Dirs, current: &str) -> Result<Option<String>> {
    let path = cache_path(dirs);
    let mut cache = load_cache(&path).unwrap_or_default();
    if cache.latest_version.is_none()
        && let Ok(tag) = fetch_latest_release_tag(4)
    {
        cache.checked_at_ms = now_ms();
        cache.latest_version = Some(tag);
    }
    let Some(latest) = cache.latest_version.clone() else {
        return Ok(None);
    };
    if !is_newer(&latest, current) {
        return Ok(None);
    }
    cache.dismissed_version = Some(latest.clone());
    save_cache(&path, &cache)?;
    Ok(Some(latest))
}

pub(crate) const INSTALLER_URL: &str =
    "https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh";

pub(crate) fn validate_release_tag(tag: &str) -> Result<&str> {
    let trimmed = tag.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        bail!("release version tag must be 1-64 characters");
    }
    let valid_start =
        trimmed.starts_with('v') || trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit());
    let valid_chars = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if !valid_start || !valid_chars {
        bail!(
            "release version tag must start with `v` or a digit and contain only letters, digits, `.`, `-`, or `_`"
        );
    }
    Ok(trimmed)
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".recode-write-probe-{}", std::process::id()));
    if std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&probe)
        .is_ok()
    {
        let _ = std::fs::remove_file(&probe);
        true
    } else {
        false
    }
}

pub(crate) fn run_update(version: Option<String>, check: bool, dismiss: bool) -> Result<()> {
    let current = env!("CARGO_PKG_VERSION");
    if dismiss {
        let dirs = Dirs::from_env().context("cannot resolve Recodeing directories")?;
        match dismiss_latest(&dirs, current)? {
            Some(tag) => println!("Dismissed update notifications for {tag}."),
            None => println!("No newer release found to dismiss (installed: v{current})."),
        }
        return Ok(());
    }

    let exe = std::env::current_exe().ok();
    let method = detect_install_method(exe.as_deref());
    crate::install_info::print_local_install_summary(current, exe.as_deref());
    let validated = match version.as_deref() {
        Some(tag) => Some(validate_release_tag(tag)?.to_string()),
        None => None,
    };
    let target = validated.as_deref().unwrap_or("latest");
    if check {
        println!("Target release: {target}");
        if version.is_none() {
            match fetch_latest_release_tag(5) {
                Ok(latest) => {
                    if let Ok(dirs) = Dirs::from_env() {
                        record_latest(&dirs, &latest);
                    }
                    if is_newer(&latest, current) {
                        println!("{}", format_update_notice(current, &latest, method));
                    } else {
                        println!("Up to date (v{current}).");
                    }
                }
                Err(err) => {
                    println!("Could not check latest GitHub release: {err}");
                }
            }
        }
        println!("Installer: {INSTALLER_URL}");
        println!("Update command: `{}`.", upgrade_command(method));
        return Ok(());
    }

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let existing_mac_app = if cfg!(target_os = "macos") {
        crate::install_info::find_installed_macos_app(home.as_deref())
    } else {
        None
    };
    let app_dir_override = existing_mac_app
        .as_ref()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .filter(|dir| dir.is_dir() && is_dir_writable(dir));

    if version.is_none() && method == InstallMethod::Homebrew {
        println!("Updating Recodeing via Homebrew (`brew upgrade recode`)...");
        let brew_status = std::process::Command::new("brew")
            .args(["upgrade", "recode"])
            .status()
            .context("cannot run `brew upgrade recode`")?;
        if !brew_status.success() {
            bail!("`brew upgrade recode` failed (exit status {brew_status})");
        }
        if let Some(ref app_dir) = app_dir_override {
            let temp = folder_for_installer()?;
            let script = temp.path().join("install.sh");
            let scratch_bin = temp.path().join("scratch-bin");
            let _ = std::fs::create_dir_all(&scratch_bin);
            if recode_tape::checkout::curl_command()
                .args(["-fsSL", "--proto", "=https", "--tlsv1.2", "-o"])
                .arg(&script)
                .arg(INSTALLER_URL)
                .status()
                .is_ok_and(|s| s.success())
            {
                let _ = std::process::Command::new("sh")
                    .arg(&script)
                    .env("RECODE_INSTALL_DIR", &scratch_bin)
                    .env("RECODE_APP_DIR", app_dir)
                    .env("RECODE_NO_MODIFY_PATH", "1")
                    .status();
            }
        }
        return Ok(());
    }

    let temp = folder_for_installer()?;
    let script = temp.path().join("install.sh");
    if let Ok(local_script) = std::env::var("RECODE_UPDATE_TEST_INSTALLER")
        && !local_script.trim().is_empty()
    {
        let trimmed = local_script.trim();
        std::fs::copy(trimmed, &script)
            .with_context(|| format!("cannot copy test installer `{trimmed}`"))?;
    } else {
        let dl_status = recode_tape::checkout::curl_command()
            .args(["-fsSL", "--proto", "=https", "--tlsv1.2", "-o"])
            .arg(&script)
            .arg(INSTALLER_URL)
            .status()
            .context("cannot run `curl` to download the Recodeing installer")?;
        if !dl_status.success() {
            bail!("could not download {INSTALLER_URL} (exit status {dl_status})");
        }
    }

    let mut run_cmd = std::process::Command::new("sh");
    run_cmd.arg(&script);
    if let Some(tag) = &validated {
        run_cmd.env("RECODE_VERSION", tag);
    }
    if let Some(ref app_dir) = app_dir_override {
        run_cmd.env("RECODE_APP_DIR", app_dir);
    }
    let install_status = run_cmd
        .status()
        .context("cannot run the Recodeing installer script")?;
    if !install_status.success() {
        bail!("Recodeing installer failed (exit status {install_status})");
    }
    if let Ok(dirs) = Dirs::from_env() {
        let cf = cache_path(&dirs);
        let mut cache = load_cache(&cf).unwrap_or_default();
        cache.dismissed_version = None;
        let _ = save_cache(&cf, &cache);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison_ignore_prereleases() {
        assert_eq!(parse_semver("0.9.5"), Some((0, 9, 5)));
        assert_eq!(parse_semver(" v0.10.0 "), Some((0, 10, 0)));
        assert_eq!(parse_semver("v1.0.0-rc1"), None);
        assert_eq!(parse_semver("0.9"), None);

        assert!(is_newer("v0.9.6", "0.9.5"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(!is_newer("v0.9.5", "0.9.5"));
        assert!(!is_newer("v0.9.4", "0.9.5"));
        assert!(!is_newer("v1.0.0-rc1", "0.9.5"));
    }

    #[test]
    fn extract_tag_reads_redirect_location_safely() {
        let hdr = "HTTP/2 302 \r\nLocation: https://github.com/New1Direction/Recodeing/releases/tag/v0.9.6\r\n";
        assert_eq!(extract_tag_from_headers(hdr).as_deref(), Some("v0.9.6"));

        let pre = "HTTP/2 302\r\nlocation: https://github.com/New1Direction/Recodeing/releases/tag/v0.9.7-beta1\r\n";
        assert_eq!(extract_tag_from_headers(pre), None);
    }

    #[test]
    fn install_method_detection_and_notice_format_match_install_channel() {
        assert_eq!(
            detect_install_method(Some(Path::new(
                "/opt/homebrew/Cellar/recode/0.9.5/bin/recode"
            ))),
            InstallMethod::Homebrew
        );
        assert_eq!(
            detect_install_method(Some(Path::new("/Users/me/.local/bin/recode"))),
            InstallMethod::Installer
        );
        assert_eq!(
            detect_install_method(Some(Path::new("/repo/target/debug/recode"))),
            InstallMethod::CargoOrDev
        );

        let brew_msg = format_update_notice("0.9.5", "v0.9.6", InstallMethod::Homebrew);
        assert!(brew_msg.contains("v0.9.5 -> v0.9.6"));
        assert!(brew_msg.contains("brew upgrade recode"));

        let sh_msg = format_update_notice("v0.9.5", "0.9.6", InstallMethod::Installer);
        assert!(sh_msg.contains("recode update"));
    }

    #[test]
    fn should_auto_check_respects_gates() {
        assert!(!should_auto_check(false, true, false));
        assert!(!should_auto_check(true, false, false));
        assert!(!should_auto_check(true, true, true));
    }

    #[test]
    fn cache_round_trips_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cache/update-check.json");
        let cache = UpdateCache {
            checked_at_ms: 123_456,
            latest_version: Some("v0.9.6".into()),
            dismissed_version: Some("v0.9.5".into()),
        };
        save_cache(&path, &cache).unwrap();
        assert_eq!(load_cache(&path), Some(cache));
    }
}
