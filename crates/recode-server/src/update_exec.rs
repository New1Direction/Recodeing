//! 1-Click Self-Update Installer Execution & Server Hot-Relaunch (`/api/update/apply`,
//! `/api/update/relaunch`).

use super::{
    AtomicFlagGuard, CACHE_FILE_NAME, INSTALLER_URL, UPDATE_IN_PROGRESS, UpdateCache,
    detect_channel, detect_mac_app, display_version, enclosing_app_bundle, env_truthy, now_ms,
    parse_semver, resolve_dirs, save_cache, validate_release_tag,
};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 8 * 1024;

#[derive(Debug, Deserialize, Default)]
struct ApplyUpdateReq {
    #[serde(default)]
    version: Option<String>,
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

async fn download_or_copy_installer(dest: &Path) -> Result<(), String> {
    if let Ok(local_script) = std::env::var("RECODE_UPDATE_TEST_INSTALLER") {
        let trimmed = local_script.trim();
        if !trimmed.is_empty() {
            std::fs::copy(trimmed, dest)
                .map_err(|e| format!("cannot copy test installer `{trimmed}`: {e}"))?;
            return Ok(());
        }
    }
    let status = tokio::time::timeout(
        Duration::from_secs(30),
        Command::new("curl")
            .args(["-fsSL", "--proto", "=https", "--tlsv1.2", "-o"])
            .arg(dest)
            .arg(INSTALLER_URL)
            .stdin(Stdio::null())
            .status(),
    )
    .await
    .map_err(|_| "timed out downloading Recodeing installer".to_owned())?
    .map_err(|e| format!("cannot run curl to download installer: {e}"))?;
    if !status.success() {
        return Err(format!("installer download failed ({status})"));
    }
    Ok(())
}

async fn probe_binary_version(bin: &Path) -> Option<String> {
    let out = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new(bin)
            .arg("--version")
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let tok = text
        .split_whitespace()
        .find(|part| parse_semver(part).is_some())?;
    Some(display_version(tok))
}

pub(super) async fn post_apply(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "request payload too large" }),
        );
    }
    let req: ApplyUpdateReq = if body.is_empty() {
        ApplyUpdateReq::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": format!("invalid JSON: {e}") }),
                );
            }
        }
    };
    let validated_version = match req.version.as_deref() {
        Some(raw) if !raw.trim().is_empty() => match validate_release_tag(raw) {
            Ok(tag) => Some(tag),
            Err(msg) => {
                return json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": msg }));
            }
        },
        _ => None,
    };

    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({ "error": "An update is already running." }),
        );
    }
    let _guard = AtomicFlagGuard(&UPDATE_IN_PROGRESS);

    let previous_version = display_version(env!("CARGO_PKG_VERSION"));
    let exe = state.config.executable.as_path();
    let channel = detect_channel(Some(exe));
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));

    let mac_app = detect_mac_app(Some(exe), Some(&home));
    let app_parent_dir = mac_app
        .as_ref()
        .and_then(|(bundle, _)| bundle.parent().map(Path::to_path_buf))
        .filter(|dir| dir.is_dir() && is_dir_writable(dir))
        .unwrap_or_else(|| home.join("Applications"));

    let cli_install_dir = if channel == "installer"
        && let Some(parent) = exe.parent()
        && is_dir_writable(parent)
    {
        parent.to_path_buf()
    } else {
        home.join(".local/bin")
    };

    let temp = match recode_tools::private_tempdir("recode-1click-update-", None) {
        Ok(t) => t,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": format!("cannot create temporary update folder: {e}") }),
            );
        }
    };

    let mut combined_log = String::new();
    let mut updated_bin_path = cli_install_dir.join("recode");

    if channel == "homebrew" && validated_version.is_none() {
        let brew_out = match tokio::time::timeout(
            Duration::from_secs(180),
            Command::new("brew")
                .args(["upgrade", "recode"])
                .stdin(Stdio::null())
                .output(),
        )
        .await
        {
            Ok(Ok(out)) => out,
            Ok(Err(e)) => {
                return json_response(
                    &state,
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": format!("failed to invoke `brew upgrade recode`: {e}") }),
                );
            }
            Err(_) => {
                return json_response(
                    &state,
                    StatusCode::GATEWAY_TIMEOUT,
                    json!({ "error": "`brew upgrade recode` timed out after 180s" }),
                );
            }
        };
        combined_log.push_str(&String::from_utf8_lossy(&brew_out.stdout));
        combined_log.push_str(&String::from_utf8_lossy(&brew_out.stderr));
        if !brew_out.status.success() && !combined_log.contains("already installed") {
            return json_response(
                &state,
                StatusCode::BAD_GATEWAY,
                json!({
                    "error": format!("`brew upgrade recode` failed ({})", brew_out.status),
                    "log": combined_log.trim(),
                }),
            );
        }
        updated_bin_path = PathBuf::from("recode");

        if cfg!(target_os = "macos") && mac_app.is_some() {
            let script = temp.path().join("install.sh");
            let scratch_bin = temp.path().join("scratch-bin");
            let _ = std::fs::create_dir_all(&scratch_bin);
            if download_or_copy_installer(&script).await.is_ok()
                && let Ok(Ok(app_out)) = tokio::time::timeout(
                    Duration::from_secs(180),
                    Command::new("sh")
                        .arg(&script)
                        .env("RECODE_INSTALL_DIR", &scratch_bin)
                        .env("RECODE_APP_DIR", &app_parent_dir)
                        .env("RECODE_NO_MODIFY_PATH", "1")
                        .stdin(Stdio::null())
                        .output(),
                )
                .await
            {
                combined_log.push('\n');
                combined_log.push_str(&String::from_utf8_lossy(&app_out.stdout));
            }
        }
    } else {
        let script = temp.path().join("install.sh");
        if let Err(err) = download_or_copy_installer(&script).await {
            return json_response(&state, StatusCode::BAD_GATEWAY, json!({ "error": err }));
        }
        let mut cmd = Command::new("sh");
        cmd.arg(&script)
            .env("RECODE_INSTALL_DIR", &cli_install_dir)
            .env("RECODE_APP_DIR", &app_parent_dir)
            .env("RECODE_NO_MODIFY_PATH", "1")
            .stdin(Stdio::null());
        if let Some(ref tag) = validated_version {
            cmd.env("RECODE_VERSION", tag);
        }
        let out = match tokio::time::timeout(Duration::from_secs(180), cmd.output()).await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => {
                return json_response(
                    &state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": format!("cannot run installer script: {e}") }),
                );
            }
            Err(_) => {
                return json_response(
                    &state,
                    StatusCode::GATEWAY_TIMEOUT,
                    json!({ "error": "installer timed out after 180s" }),
                );
            }
        };
        combined_log.push_str(&String::from_utf8_lossy(&out.stdout));
        combined_log.push_str(&String::from_utf8_lossy(&out.stderr));
        if !out.status.success() {
            return json_response(
                &state,
                StatusCode::BAD_GATEWAY,
                json!({
                    "error": format!("Recodeing installer exited with {}", out.status),
                    "log": combined_log.trim(),
                }),
            );
        }
    }

    let updated_mac_app = app_parent_dir.join("Recodeing.app");
    let has_updated_mac_app = updated_mac_app.join("Contents/Info.plist").is_file();
    if channel == "mac_app" && has_updated_mac_app {
        updated_bin_path = updated_mac_app.join("Contents/MacOS/recode");
    }

    let installed_version = probe_binary_version(&updated_bin_path)
        .await
        .or_else(|| validated_version.as_deref().map(display_version))
        .unwrap_or_else(|| previous_version.clone());

    if let Some(dirs) = resolve_dirs(&state) {
        let cf = dirs.cache.join(CACHE_FILE_NAME);
        let next = UpdateCache {
            checked_at_ms: now_ms(),
            latest_version: Some(installed_version.clone()),
            dismissed_version: None,
        };
        save_cache(&cf, &next);
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "previous_version": previous_version,
            "installed_version": installed_version,
            "channel": channel,
            "updated_bin_path": updated_bin_path.display().to_string(),
            "updated_mac_app": has_updated_mac_app,
            "mac_app_path": has_updated_mac_app.then(|| updated_mac_app.display().to_string()),
            "can_relaunch_server": state.config.intro.mode == "live",
            "log": combined_log.trim(),
        }),
    )
}

fn write_relaunch_token_file(dir: &Path, token: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!(
        "relaunch-{}-{}.recode-relaunch-token",
        std::process::id(),
        now_ms()
    ));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        f.write_all(format!("{token}\n").as_bytes())?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&path, format!("{token}\n"))?;
    }
    Ok(path)
}

fn resolve_relaunch_binary(state: &Shared) -> PathBuf {
    let exe = state.config.executable.as_path();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(bundle) = enclosing_app_bundle(Some(exe)) {
        let bundled = bundle.join("Contents/MacOS/recode");
        if bundled.is_file() {
            return bundled;
        }
    }
    if let Some(ref h) = home {
        let local_bin = h.join(".local/bin/recode");
        if detect_channel(Some(exe)) == "installer" && local_bin.is_file() {
            return local_bin;
        }
    }
    if exe.is_file() {
        return exe.to_path_buf();
    }
    PathBuf::from("recode")
}

pub(super) async fn post_relaunch(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    if state.config.intro.mode != "live" && !env_truthy("RECODE_UPDATE_ALLOW_TEST_RELAUNCH") {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({
                "error": "Automatic server relaunch is disabled in offline demo mode. Open Recodeing again to run the updated binary."
            }),
        );
    }

    let Some(port_str) = state.host.rsplit(':').next() else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "cannot determine current listener port" }),
        );
    };
    let Ok(port) = port_str.parse::<u16>() else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "invalid listener port" }),
        );
    };

    let cache_dir = resolve_dirs(&state)
        .map(|d| d.cache)
        .unwrap_or_else(std::env::temp_dir);
    let existing_token_file = std::env::var_os("RECODE_TOKEN_FILE").filter(|v| !v.is_empty());
    let token_file = match existing_token_file {
        Some(p) => PathBuf::from(p),
        None => match write_relaunch_token_file(&cache_dir, &state.token) {
            Ok(p) => p,
            Err(e) => {
                return json_response(
                    &state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": format!("cannot stage relaunch token: {e}") }),
                );
            }
        },
    };

    let project = state
        .project_dir
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| state.config.project.clone());
    let (provider, model) = state
        .routing_state
        .lock()
        .map(|g| (g.provider.clone(), g.model.clone()))
        .unwrap_or_else(|_| {
            (
                state.config.intro.provider.clone(),
                state.config.intro.model.clone(),
            )
        });

    let new_bin = resolve_relaunch_binary(&state);
    let old_pid = std::process::id().to_string();
    let port_arg = port.to_string();
    let project_arg = project.display().to_string();

    let mut helper = std::process::Command::new("/bin/sh");
    helper
        .arg("-c")
        .arg("sleep 0.2; kill -INT \"$1\" 2>/dev/null || true; i=0; while kill -0 \"$1\" 2>/dev/null && [ \"$i\" -lt 50 ]; do sleep 0.1; i=$((i+1)); done; shift; bin=\"$1\"; shift; exec \"$bin\" \"$@\"")
        .arg("recode-relaunch")
        .arg(&old_pid)
        .arg(&new_bin)
        .arg("dashboard")
        .arg("--port")
        .arg(&port_arg)
        .arg("--project")
        .arg(&project_arg);
    if let Some(ref p) = provider
        && !p.trim().is_empty()
    {
        helper.arg("--provider").arg(p);
    }
    if let Some(ref m) = model
        && !m.trim().is_empty()
    {
        helper.arg("--model").arg(m);
    }
    helper
        .current_dir(&project)
        .env("RECODE_TOKEN_FILE", &token_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if let Err(e) = helper.spawn() {
        let _ = std::fs::remove_file(&token_file);
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": format!("cannot spawn relaunch helper: {e}") }),
        );
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "relaunching": true,
            "port": port,
        }),
    )
}
