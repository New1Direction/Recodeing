//! Workspace switcher, onboarding readiness check, and `dogu` MCP Code Mode integration.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_core::paths::Dirs;
use recode_ext::{secrets, settings};
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 8 * 1024;
const MAX_RECENT_WORKSPACES: usize = 12;

/// Blocking. Puts `opened` first in the person's list of recent projects, and `before`, the one that
/// was open until now, second. It is their own list only: a project's list never gets copied into it.
pub(crate) fn keep_as_recent(dirs: &Dirs, opened: &str, before: Option<&str>) {
    let before = before.filter(|before| *before != opened);
    let saved = settings::change_settings(&dirs.settings_file(), |held| {
        let known = held["ui"]["recent_workspaces"].as_array();
        let known = known.into_iter().flatten().filter_map(Value::as_str);
        let known = known.filter(|project| *project != opened && Some(*project) != before);
        let recent: Vec<&str> = std::iter::once(opened)
            .chain(before.filter(|before| Path::new(before).is_dir()))
            .chain(known)
            .take(MAX_RECENT_WORKSPACES)
            .collect();
        vec![(vec!["ui", "recent_workspaces"], Some(json!(recent)))]
    });
    if let Err(error) = saved {
        tracing::warn!("the list of recent projects was not saved: {error}");
    }
}
const DOGU_INSTALL_CMD: &str =
    "curl -fsSL https://raw.githubusercontent.com/New1Direction/dogu/main/install.sh | sh";

#[derive(Debug, Deserialize)]
struct SwitchWorkspaceRequest {
    path: String,
}

#[derive(Debug, Deserialize)]
struct DoguToggleRequest {
    enabled: bool,
    #[serde(default)]
    sync: Option<bool>,
}

fn dir_display_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

pub(crate) async fn get_workspaces(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let current = state.current_project();
    let dirs_opt = state.resolve_dirs();

    let loaded = tokio::task::spawn_blocking(move || {
        // Recent workspaces and the dogu switch are the person's own: a project file decides
        // neither.
        let loaded = dirs_opt
            .as_ref()
            .and_then(|d| settings::load(d, None, None).ok());
        let recent = loaded
            .as_ref()
            .map(|l| l.merged_untrusted().ui.recent_workspaces.clone())
            .unwrap_or_default();
        let dogu_enabled = loaded.as_ref().is_some_and(|l| {
            l.merged_untrusted()
                .mcp
                .servers
                .get("dogu")
                .is_some_and(|srv| !srv.disabled)
        });
        let dogu_bin = which::which("dogu").ok();
        let installed_clis: Vec<&'static str> = ["claude", "codex"]
            .into_iter()
            .filter(|name| which::which(name).is_ok())
            .collect();
        let has_provider_key = [
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "DEEPSEEK_API_KEY",
            "OPENROUTER_API_KEY",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
        ]
        .into_iter()
        .any(|k| secrets::resolve(dirs_opt.as_ref(), k).is_some())
            // A stored ChatGPT plan sign-in or enabled Claude plan counts as a connected provider too.
            || dirs_opt.as_ref().is_some_and(|dirs| {
                recode_llm::chatgpt::AuthStore::new(dirs.chatgpt_auth_file())
                    .load()
                    .is_ok_and(|record| record.usable_tokens().is_ok())
                    || recode_llm::claude_agent::StateStore::new(dirs.claude_agent_state_file())
                        .load()
                        .is_ok_and(|state| state.enabled)
                    || recode_llm::gemini_agent::StateStore::new(dirs.gemini_agent_state_file())
                        .load()
                        .is_ok_and(|state| state.enabled)
            });

        (
            recent,
            dogu_enabled,
            dogu_bin,
            installed_clis,
            has_provider_key,
        )
    })
    .await;

    let Ok((recent_raw, dogu_enabled, dogu_bin, installed_clis, has_provider_key)) = loaded else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "workspaces_unavailable", "message": "Could not inspect workspaces." }),
        );
    };

    let current_str = current.to_string_lossy().into_owned();
    let mut recent = vec![json!({
        "path": current_str,
        "name": dir_display_name(&current),
        "current": true,
        "exists": true,
    })];
    for p in recent_raw {
        let trimmed = p.trim();
        if trimmed.is_empty() || trimmed == current_str {
            continue;
        }
        let pb = PathBuf::from(trimmed);
        let exists = pb.is_dir();
        recent.push(json!({
            "path": trimmed,
            "name": dir_display_name(&pb),
            "current": false,
            "exists": exists,
        }));
    }

    let needs_setup = !has_provider_key && installed_clis.is_empty();
    let native_picker = cfg!(target_os = "macos")
        || which::which("zenity").is_ok()
        || which::which("kdialog").is_ok();

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "current": current_str,
            "current_name": dir_display_name(&current),
            "native_picker": native_picker,
            "recent": recent,
            "onboarding": {
                "has_provider_key": has_provider_key,
                "installed_clis": installed_clis,
                "needs_setup": needs_setup,
            },
            "dogu": {
                "installed": dogu_bin.is_some(),
                "enabled": dogu_enabled,
                "binary_path": dogu_bin.map(|p| p.to_string_lossy().into_owned()),
                "install_cmd": DOGU_INSTALL_CMD,
            }
        }),
    )
}

/// Opens a native OS directory chooser on the local host (macOS `osascript` `choose folder`, or
/// Linux `zenity`/`kdialog`) and returns `{ cancelled, path }` so the person can switch workspaces
/// in one click even when running `recode dashboard` in a browser outside `Recodeing.app`.
pub(crate) async fn pick_workspace(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = Command::new("/usr/bin/osascript");
        c.args([
            "-e",
            "POSIX path of (choose folder with prompt \"Choose a project folder to open in Recodeing:\")",
        ]);
        c
    } else if which::which("zenity").is_ok() {
        let mut c = Command::new("zenity");
        c.args([
            "--file-selection",
            "--directory",
            "--title=Choose a project folder",
        ]);
        c
    } else if which::which("kdialog").is_ok() {
        let mut c = Command::new("kdialog");
        c.args(["--getexistingdirectory", "."]);
        c
    } else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "picker_unavailable", "message": "No native folder picker available on this system; paste a folder path below." }),
        );
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let Ok(child) = cmd.spawn() else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "picker_failed", "message": "Could not open native folder picker." }),
        );
    };

    let Ok(Ok(out)) =
        tokio::time::timeout(Duration::from_secs(120), child.wait_with_output()).await
    else {
        return json_response(&state, StatusCode::OK, json!({ "cancelled": true }));
    };

    if !out.status.success() {
        return json_response(&state, StatusCode::OK, json!({ "cancelled": true }));
    }

    let chosen = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if chosen.is_empty() {
        return json_response(&state, StatusCode::OK, json!({ "cancelled": true }));
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({ "cancelled": false, "path": chosen }),
    )
}

/// The dashboard's file and command endpoints are rooted at the workspace, so the filesystem
/// root, the home directory and anything that contains the home directory are refused.
fn is_too_broad_workspace(canonical: &Path, home: Option<&Path>) -> bool {
    canonical.parent().is_none() || home.is_some_and(|home| home.starts_with(canonical))
}

pub(crate) async fn switch_workspace(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body too large." }),
        );
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
        );
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Malformed JSON request." }),
        );
    };
    let Ok(req) = serde_json::from_value::<SwitchWorkspaceRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing workspace path." }),
        );
    };
    let raw = req.path.trim();
    if raw.is_empty() || raw.len() > 1024 || raw.chars().any(char::is_control) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid workspace directory path." }),
        );
    }
    let candidate = PathBuf::from(raw);
    let Ok(canonical) = std::fs::canonicalize(&candidate) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "not_found", "message": "Directory does not exist." }),
        );
    };
    if !canonical.is_dir() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "not_directory", "message": "Path must be a directory." }),
        );
    }

    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|h| std::fs::canonicalize(h).ok());
    if is_too_broad_workspace(&canonical, home.as_deref()) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({
                "error": "too_broad",
                "message": "Choose a project folder, not your home directory or a folder that contains it."
            }),
        );
    }

    let canonical_str = canonical.to_string_lossy().into_owned();
    let prev = state.current_project();
    let prev_str = prev.to_string_lossy().into_owned();
    let dirs_opt = state.resolve_dirs();

    let _ = tokio::task::spawn_blocking(move || {
        let Some(dirs) = dirs_opt else {
            return;
        };
        keep_as_recent(&dirs, &canonical_str, Some(&prev_str));
    })
    .await;

    crate::project_switch::open_project(&state, canonical).await;

    get_workspaces(State(state), headers).await
}

pub(crate) async fn toggle_dogu(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body too large." }),
        );
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
        );
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Malformed JSON request." }),
        );
    };
    let Ok(req) = serde_json::from_value::<DoguToggleRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid dogu toggle payload." }),
        );
    };

    if req.enabled && which::which("dogu").is_err() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({
                "error": "dogu_not_installed",
                "message": format!("`dogu` was not found in PATH. Install it first: {DOGU_INSTALL_CMD}"),
                "install_cmd": DOGU_INSTALL_CMD,
            }),
        );
    }

    let dirs_opt = state.resolve_dirs();
    let enabled = req.enabled;
    let saved = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dirs = dirs_opt.ok_or_else(|| "User directories are unavailable.".to_string())?;
        let file = dirs.settings_file();
        let entry: Option<Value> = if enabled {
            Some(json!({
                "command": "dogu",
                "args": ["serve"],
                "deferred": true,
            }))
        } else {
            None
        };
        settings::write_setting(&file, &["mcp", "servers", "dogu"], entry.as_ref())
            .map_err(|e| format!("Could not update settings: {e}"))
    })
    .await;

    match saved {
        Ok(Ok(())) => {}
        Ok(Err(msg)) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "dogu_config_failed", "message": msg }),
            );
        }
        Err(_) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "dogu_config_failed", "message": "Could not update dogu settings." }),
            );
        }
    }

    if enabled && req.sync.unwrap_or(false) {
        let project = state.current_project();
        if let Ok(mut child) = Command::new("dogu")
            .arg("sync")
            .current_dir(project)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        {
            let _ = tokio::time::timeout(Duration::from_secs(15), child.wait()).await;
            let _ = redact_string("dogu sync attempted");
        }
    }

    get_workspaces(State(state), headers).await
}

#[cfg(test)]
mod tests {
    use super::is_too_broad_workspace;
    use std::path::Path;

    #[test]
    fn root_home_and_folders_containing_home_are_refused_as_workspaces() {
        let home = Some(Path::new("/Users/someone"));
        assert!(is_too_broad_workspace(Path::new("/"), home));
        assert!(is_too_broad_workspace(Path::new("/Users/someone"), home));
        assert!(is_too_broad_workspace(Path::new("/Users"), home));
        assert!(!is_too_broad_workspace(
            Path::new("/Users/someone/code/app"),
            home
        ));
        assert!(!is_too_broad_workspace(Path::new("/tmp/project"), home));
        // Without a known home directory, only the filesystem root is refused.
        assert!(is_too_broad_workspace(Path::new("/"), None));
        assert!(!is_too_broad_workspace(Path::new("/tmp/project"), None));
    }
}
