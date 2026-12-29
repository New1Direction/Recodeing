//! 1-Click Self-Update Status & Channel Detection API (`/api/update/status`,
//! `/api/update/dismiss`, `/api/update/apply`, `/api/update/relaunch`).

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_core::paths::Dirs;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

#[path = "update_exec.rs"]
mod update_exec;

pub(super) const LATEST_RELEASE_URL: &str =
    "https://github.com/New1Direction/Recodeing/releases/latest";
const EXPECTED_TAG_PREFIX: &str = "https://github.com/New1Direction/Recodeing/releases/tag/";
pub(super) const INSTALLER_URL: &str =
    "https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh";
pub(super) const CACHE_FILE_NAME: &str = "update-check.json";
const CHECK_TTL_MS: u64 = 6 * 60 * 60 * 1000;

pub(super) static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static REFRESH_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static INITIAL_TAKE_CONSUMED: AtomicBool = AtomicBool::new(false);

pub(super) struct AtomicFlagGuard<'a>(pub(super) &'a AtomicBool);
impl Drop for AtomicFlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct UpdateCache {
    pub(super) checked_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) latest_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) dismissed_version: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct StatusQuery {
    #[serde(default)]
    refresh: Option<String>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/update/status", get(get_status))
        .route("/api/update/dismiss", post(post_dismiss))
        .route("/api/update/apply", post(update_exec::post_apply))
        .route("/api/update/relaunch", post(update_exec::post_relaunch))
        .route("/api/takes/initial-resume", get(get_initial_resume_take))
}

async fn get_initial_resume_take(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let take_id = if INITIAL_TAKE_CONSUMED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        std::env::var("RECODE_INITIAL_TAKE")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 96
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            })
    } else {
        None
    };
    json_response(&state, StatusCode::OK, json!({ "take_id": take_id }))
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(super) fn resolve_dirs(state: &Shared) -> Option<Dirs> {
    state
        .dirs_override
        .clone()
        .or_else(|| Dirs::from_env().ok())
}

pub(super) fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    let mut parts = trimmed.split('.');
    let major = parse_u64_digits(parts.next()?)?;
    let minor = parse_u64_digits(parts.next()?)?;
    let patch = parse_u64_digits(parts.next()?)?;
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

pub(super) fn is_newer(latest: &str, current: &str) -> bool {
    matches!(
        (parse_semver(latest), parse_semver(current)),
        (Some(l), Some(c)) if l > c
    )
}

pub(super) fn display_version(tag: &str) -> String {
    format!("v{}", tag.trim().trim_start_matches(['v', 'V']))
}

pub(super) fn validate_release_tag(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("release version tag must be 1-64 characters".to_owned());
    }
    let valid_start =
        trimmed.starts_with('v') || trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit());
    let valid_chars = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if !valid_start || !valid_chars {
        return Err(
            "release version tag must start with `v` or a digit and contain only letters, digits, `.`, `-`, or `_`"
                .to_owned(),
        );
    }
    Ok(trimmed.to_owned())
}

fn extract_tag_from_headers(headers: &str) -> Option<String> {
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

pub(super) fn load_cache(path: &Path) -> Option<UpdateCache> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Not a [`recode_ext::state_file::StateFile`]: a damaged cache is no loss, and is written over.
pub(super) fn save_cache(path: &Path, cache: &UpdateCache) {
    let folder = path.parent().unwrap_or(path);
    let saved = std::fs::create_dir_all(folder)
        .and_then(|()| Ok(serde_json::to_vec_pretty(cache)?))
        .and_then(|body| recode_ext::state_file::replace(path, &body, None));
    // Without it Recodeing only asks again.
    if let Err(error) = saved {
        tracing::debug!(%error, "the last answer about updates was not kept");
    }
}

pub(super) fn env_truthy(name: &str) -> bool {
    std::env::var(name).is_ok_and(|raw| {
        let trimmed = raw.trim();
        !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("false") && trimmed != "0"
    })
}

pub(super) fn detect_channel(exe: Option<&Path>) -> &'static str {
    let Some(path) = exe else {
        return "installer";
    };
    let s = path.to_string_lossy();
    if s.contains(".app/Contents/MacOS/") {
        "mac_app"
    } else if s.contains("/Cellar/") || s.contains("/homebrew/") || s.contains("/linuxbrew/") {
        "homebrew"
    } else if s.contains("/Caches/recodeing/")
        || s.contains("/.cache/recodeing/")
        || s.contains("/node_modules/")
    {
        "npm"
    } else if s.contains("/target/debug/") || s.contains("/target/release/") {
        "cargo_dev"
    } else {
        "installer"
    }
}

pub(super) fn enclosing_app_bundle(exe: Option<&Path>) -> Option<PathBuf> {
    let path = exe?;
    for ancestor in path.ancestors() {
        if ancestor
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".app"))
            && ancestor.join("Contents/Info.plist").is_file()
        {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

pub(super) fn read_plist_version(app_path: &Path) -> Option<String> {
    let xml = std::fs::read_to_string(app_path.join("Contents/Info.plist")).ok()?;
    let rest = xml.split_once("<key>CFBundleShortVersionString</key>")?.1;
    let after_open = rest.split_once("<string>")?.1;
    let val = after_open.split_once("</string>")?.0.trim();
    (!val.is_empty()).then(|| val.to_owned())
}

pub(super) fn detect_mac_app(
    exe: Option<&Path>,
    home: Option<&Path>,
) -> Option<(PathBuf, Option<String>)> {
    if let Some(bundle) = enclosing_app_bundle(exe) {
        let ver = read_plist_version(&bundle);
        return Some((bundle, ver));
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let mut candidates = Vec::new();
    if let Some(h) = home {
        candidates.push(h.join("Applications/Recodeing.app"));
    }
    candidates.push(PathBuf::from("/Applications/Recodeing.app"));
    for candidate in candidates {
        if candidate.join("Contents/Info.plist").is_file() {
            let ver = read_plist_version(&candidate);
            return Some((candidate, ver));
        }
    }
    None
}

pub(super) async fn fetch_latest_tag_async() -> Result<String, String> {
    if let Ok(test_tag) = std::env::var("RECODE_UPDATE_TEST_LATEST_TAG") {
        let trimmed = test_tag.trim();
        if !trimmed.is_empty() {
            return parse_semver(trimmed)
                .map(|_| display_version(trimmed))
                .ok_or_else(|| format!("invalid RECODE_UPDATE_TEST_LATEST_TAG `{trimmed}`"));
        }
    }
    let out = tokio::time::timeout(
        Duration::from_secs(5),
        Command::from(recode_tape::checkout::curl_command())
            .args([
                "-sSI",
                "--max-time",
                "4",
                "--proto",
                "=https",
                "--tlsv1.2",
                LATEST_RELEASE_URL,
            ])
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| "timed out checking GitHub releases".to_owned())?
    .map_err(|e| format!("failed to run curl: {e}"))?;
    if !out.status.success() {
        return Err(format!("GitHub release check exited with {}", out.status));
    }
    let headers = String::from_utf8_lossy(&out.stdout);
    extract_tag_from_headers(&headers)
        .ok_or_else(|| "GitHub latest release redirect did not include a release tag".to_owned())
}

async fn refresh_cache_now(cache_file: &Path) -> Option<UpdateCache> {
    let existing = load_cache(cache_file);
    match fetch_latest_tag_async().await {
        Ok(tag) => {
            let next = UpdateCache {
                checked_at_ms: now_ms(),
                latest_version: Some(tag),
                dismissed_version: existing.and_then(|c| c.dismissed_version),
            };
            save_cache(cache_file, &next);
            Some(next)
        }
        Err(_) => existing,
    }
}

async fn get_status(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(query): Query<StatusQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let current_raw = env!("CARGO_PKG_VERSION");
    let current = display_version(current_raw);
    let exe = Some(state.config.executable.as_path());
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let channel = detect_channel(exe);
    let force_refresh = query
        .refresh
        .as_deref()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    let cache_file = resolve_dirs(&state).map(|d| d.cache.join(CACHE_FILE_NAME));
    let mut cache = cache_file.as_deref().and_then(load_cache);

    let auto_allowed = (state.config.intro.mode == "live"
        || std::env::var_os("RECODE_UPDATE_TEST_LATEST_TAG").is_some())
        && !env_truthy("CI")
        && !env_truthy("GITHUB_ACTIONS")
        && !env_truthy("RECODE_NO_UPDATE_CHECK");

    if let Some(ref cf) = cache_file {
        if force_refresh {
            cache = refresh_cache_now(cf).await;
        } else if auto_allowed {
            let stale = cache
                .as_ref()
                .is_none_or(|c| now_ms().saturating_sub(c.checked_at_ms) >= CHECK_TTL_MS);
            if stale {
                if cache.is_none() {
                    if let Ok(fresh) =
                        tokio::time::timeout(Duration::from_millis(1200), refresh_cache_now(cf))
                            .await
                    {
                        cache = fresh;
                    }
                } else if REFRESH_IN_PROGRESS
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    let bg_path = cf.clone();
                    tokio::spawn(async move {
                        let _guard = AtomicFlagGuard(&REFRESH_IN_PROGRESS);
                        let _ = refresh_cache_now(&bg_path).await;
                    });
                }
            }
        }
    }

    let latest = cache.as_ref().and_then(|c| c.latest_version.clone());
    let update_available = latest
        .as_deref()
        .is_some_and(|lat| is_newer(lat, current_raw));
    let dismissed = cache
        .as_ref()
        .and_then(|c| c.dismissed_version.as_deref())
        .zip(latest.as_deref())
        .is_some_and(|(d, lat)| parse_semver(d) == parse_semver(lat));

    let mac_app = detect_mac_app(exe, home.as_deref());
    let target_for_app = latest.as_deref().unwrap_or(current_raw);
    let mac_app_outdated = mac_app
        .as_ref()
        .and_then(|(_, ver)| ver.as_deref())
        .is_some_and(|app_ver| is_newer(target_for_app, app_ver));

    let release_url = latest.as_deref().map_or_else(
        || LATEST_RELEASE_URL.to_owned(),
        |tag| format!("{EXPECTED_TAG_PREFIX}{}", display_version(tag)),
    );

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "current_version": current,
            "latest_version": latest,
            "update_available": update_available,
            "dismissed": dismissed,
            "channel": channel,
            "mac_app_path": mac_app.as_ref().map(|(p, _)| p.display().to_string()),
            "mac_app_version": mac_app.as_ref().and_then(|(_, v)| v.as_deref().map(display_version)),
            "mac_app_outdated": mac_app_outdated,
            "updating": UPDATE_IN_PROGRESS.load(Ordering::Acquire),
            "can_one_click_update": true,
            "release_url": release_url,
        }),
    )
}

async fn post_dismiss(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let Some(dirs) = resolve_dirs(&state) else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "cannot resolve cache directory" }),
        );
    };
    let cf = dirs.cache.join(CACHE_FILE_NAME);
    let mut cache = load_cache(&cf).unwrap_or_default();
    if cache.latest_version.is_none()
        && let Ok(tag) = fetch_latest_tag_async().await
    {
        cache.checked_at_ms = now_ms();
        cache.latest_version = Some(tag);
    }
    cache.dismissed_version = cache.latest_version.clone();
    save_cache(&cf, &cache);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "dismissed_version": cache.dismissed_version,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_and_tag_validation_handle_edges() {
        assert!(is_newer("v1.11.0", "1.10.0"));
        assert!(!is_newer("v1.10.0", "1.10.0"));
        assert!(!is_newer("v1.11.0-rc1", "1.10.0"));
        assert_eq!(validate_release_tag("v1.10.0").as_deref(), Ok("v1.10.0"));
        assert!(validate_release_tag("../bad").is_err());
        assert!(validate_release_tag("v1.0.0;rm").is_err());
    }

    #[test]
    fn detect_channel_and_enclosing_bundle_classify_paths() {
        assert_eq!(
            detect_channel(Some(Path::new(
                "/Users/alex/Applications/Recodeing.app/Contents/MacOS/recode"
            ))),
            "mac_app"
        );
        assert_eq!(
            detect_channel(Some(Path::new(
                "/opt/homebrew/Cellar/recode/1.9.0/bin/recode"
            ))),
            "homebrew"
        );
        assert_eq!(
            detect_channel(Some(Path::new("/Users/alex/.local/bin/recode"))),
            "installer"
        );

        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("Recodeing.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            "<plist><dict><key>CFBundleShortVersionString</key><string>1.9.0</string></dict></plist>",
        )
        .unwrap();
        let exe = app.join("Contents/MacOS/recode");
        assert_eq!(
            enclosing_app_bundle(Some(&exe)).as_deref(),
            Some(app.as_path())
        );
        assert_eq!(read_plist_version(&app).as_deref(), Some("1.9.0"));
    }
}
