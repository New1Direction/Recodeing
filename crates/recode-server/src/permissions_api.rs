//! Live session permission tier & browser safety policy API. `network` in it is the current project's own
//! ([`crate::folder_network`]); everything else holds for the whole dashboard.

use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use recode_core::Coded;
use recode_ext::access::{self, Access};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

/// Valid permission gate modes mirroring `recode --gate` and `--full-auto`.
pub(crate) fn valid_gate_mode(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ask" | "guarded" => Some("ask"),
        "dev" | "allowlist" => Some("dev"),
        "workspace" | "auto" | "project" => Some("workspace"),
        "full_auto" | "full-auto" | "sandbox_auto" | "sandbox-auto" => Some("full_auto"),
        "free" | "full" | "unrestricted" => Some("free"),
        _ => None,
    }
}

/// Valid browser action permission policies for Field, the agent browser.
pub(crate) fn valid_browser_policy(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ask" => Some("ask"),
        "allow_read" | "read" => Some("allow_read"),
        "allow_all" | "full" | "allow" => Some("allow_all"),
        "deny" | "off" => Some("deny"),
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct PermissionState {
    pub(crate) gate_mode: String,
    pub(crate) browser_policy: String,
    /// What the person chose for the browser itself, if they did. The level gives it something else at times.
    #[serde(skip)]
    pub(crate) browser_choice: Option<&'static str>,
    pub(crate) full_access_confirmed: bool,
    pub(crate) ultraspeed: bool,
    pub(crate) no_push: bool,
    /// Unplugged mode (`--unplugged`): one tool, a meter after each step, a context the model
    /// may edit. See docs/UNPLUGGED.md.
    pub(crate) unplugged: bool,
}

impl PermissionState {
    pub(crate) fn of_intro(intro: &crate::SessionIntro) -> Self {
        Self::at_start(&intro.gate, &intro.booth)
    }

    /// What the dashboard starts with. No questions (`free`) is Full access only without the sandbox.
    pub(crate) fn at_start(gate: &str, booth: &str) -> Self {
        let resolved = valid_gate_mode(gate).unwrap_or("ask").to_string();
        let full = resolved == "free" && booth == "off";
        Self {
            no_push: resolved == "full_auto",
            gate_mode: resolved,
            browser_policy: if full {
                "allow_all".to_string()
            } else {
                "ask".to_string()
            },
            browser_choice: None,
            full_access_confirmed: full,
            ultraspeed: false,
            unplugged: false,
        }
    }

    /// The agent asks nothing, and its commands stay in the sandbox: the person's settings say so,
    /// and nobody chose Full access here.
    pub(crate) fn free_in_sandbox(&self) -> bool {
        self.gate_mode == "free" && !self.full_access_confirmed
    }
}

pub(crate) fn gate_label_and_desc(mode: &str) -> (&'static str, &'static str) {
    match mode {
        "dev" => (
            "Safe commands",
            "Edits files here and runs known build and test commands. Asks before the rest.",
        ),
        "workspace" => (
            "This project",
            "Works freely in this folder. Commands run in a sandbox and ask before they leave it.",
        ),
        "full_auto" => (
            "On its own",
            "Never asks and never leaves the sandbox. It cannot push to a remote.",
        ),
        "free" => (
            "Full access",
            "Never asks. Commands can change whatever you can change, and use the internet.",
        ),
        _ => ("Ask first", "Asks before every change and every command."),
    }
}

/// What the browser may do at the level `gate`, after the person made this `choice` for the browser itself. What they
/// denied stays denied. What a level opened closes with it.
fn browser_policy_at(gate: &str, choice: Option<&'static str>) -> &'static str {
    match (gate, choice) {
        (_, Some("deny")) => "deny",
        ("free" | "full_auto", _) => "allow_all",
        ("ask", _) | (_, None) => "ask",
        (_, Some(choice)) => choice,
    }
}

fn available_modes_json() -> serde_json::Value {
    json!([
        {
            "id": "ask",
            "label": "Ask first",
            "description": "Asks before every change and every command."
        },
        {
            "id": "dev",
            "label": "Safe commands",
            "description": "Edits files here and runs known build and test commands. Asks before the rest."
        },
        {
            "id": "workspace",
            "label": "This project",
            "description": "Works freely in this folder. Commands run in a sandbox and ask before they leave it."
        },
        {
            "id": "full_auto",
            "label": "On its own",
            "description": "Never asks and never leaves the sandbox. It cannot push to a remote."
        },
        {
            "id": "free",
            "label": "Full access",
            "description": "Never asks. Commands can change whatever you can change, and use the internet."
        }
    ])
}

fn failed(error: &crate::folder_network::NetworkError) -> Response {
    let status = match error {
        crate::folder_network::NetworkError::OtherFolder => StatusCode::CONFLICT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let body = Json(json!({ "error": error.to_string(), "code": error.code() }));
    (status, body).into_response()
}

/// The answer to both requests.
async fn permission_answer(
    state: &Arc<Shared>,
    perm: &PermissionState,
    restarted: bool,
    kept: Option<bool>,
) -> Response {
    let network = match crate::folder_network::shown(state).await {
        Ok(network) => network,
        Err(error) => return failed(&error),
    };
    let mut answer = permission_payload(perm, restarted);
    answer["network"] = network.json();
    if let Some(kept) = kept {
        answer["kept"] = json!(kept);
    }
    Json(answer).into_response()
}

fn permission_payload(perm: &PermissionState, restarted: bool) -> serde_json::Value {
    let (label, description) = if perm.free_in_sandbox() {
        (
            "No questions, in the sandbox",
            "Never asks, as your settings say. Commands run in the sandbox.",
        )
    } else {
        gate_label_and_desc(&perm.gate_mode)
    };
    json!({
        "gate_mode": perm.gate_mode,
        "label": label,
        "description": description,
        "browser_policy": perm.browser_policy,
        "full_access_confirmed": perm.full_access_confirmed,
        "ultraspeed": perm.ultraspeed,
        "no_push": perm.no_push,
        "unplugged": perm.unplugged,
        "restarted": restarted,
        "available_modes": available_modes_json(),
    })
}

pub(crate) async fn get_permissions(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let snapshot = match state.permission_state.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Permission state lock failed." })),
            )
                .into_response();
        }
    };
    permission_answer(&state, &snapshot, false, None).await
}

#[derive(Deserialize)]
pub(crate) struct UpdatePermissionRequest {
    gate_mode: Option<String>,
    browser_policy: Option<String>,
    #[serde(default)]
    confirm_full_access: bool,
    ultraspeed: Option<bool>,
    no_push: Option<bool>,
    unplugged: Option<bool>,
    /// `folder_on` or `folder_off`: whether commands in this project may use the network.
    network: Option<String>,
    /// The project that `network` is for, as the answer to a request named it.
    network_folder: Option<String>,
}

pub(crate) async fn set_permissions(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<UpdatePermissionRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let requested_gate = match body.gate_mode.as_deref() {
        Some(raw) => match valid_gate_mode(raw) {
            Some(norm) => Some(norm),
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Unsupported gate_mode (use `ask`, `dev`, `workspace`, `full_auto`, or `free`)." })),
                )
                    .into_response();
            }
        },
        None => None,
    };

    if requested_gate == Some("free") && !body.confirm_full_access {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "Full access requires explicit confirmation (`confirm_full_access: true`)."
            })),
        )
            .into_response();
    }

    let requested_browser = match body.browser_policy.as_deref() {
        Some(raw) => match valid_browser_policy(raw) {
            Some(norm) => Some(norm),
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Unsupported browser_policy (use `ask`, `allow_read`, `allow_all`, or `deny`)." })),
                )
                    .into_response();
            }
        },
        None => None,
    };

    let network_changed = match body.network.as_deref() {
        None => false,
        Some(raw) => {
            let Some(allowed) = crate::folder_network::valid_choice(raw) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(
                        json!({ "error": "Unsupported network (use `folder_on` or `folder_off`)." }),
                    ),
                )
                    .into_response();
            };
            let Some(folder) = body.network_folder.as_deref() else {
                let error = "Say which folder the network is for (`network_folder`).";
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))).into_response();
            };
            if state.config.intro.mode != "live" {
                let error = "The demo keeps no answer about the network.";
                return (StatusCode::CONFLICT, Json(json!({ "error": error }))).into_response();
            }
            match crate::folder_network::keep(&state, folder, allowed).await {
                Ok(changed) => changed,
                Err(error) => return failed(&error),
            }
        }
    };

    let (snapshot, session_flags_changed) = match state.permission_state.lock() {
        Ok(mut guard) => {
            let mut changed = false;
            if let Some(gate) = requested_gate {
                if requested_browser.is_none() {
                    guard.browser_policy = browser_policy_at(gate, guard.browser_choice).to_owned();
                    // Whoever goes back to being asked is asked about the browser at the next level too.
                    guard.browser_choice = guard
                        .browser_choice
                        .filter(|choice| gate != "ask" || *choice == "deny");
                }
                if guard.gate_mode != gate || guard.free_in_sandbox() {
                    guard.gate_mode = gate.to_string();
                    changed = true;
                }
                guard.full_access_confirmed = gate == "free";
                if gate == "full_auto" {
                    guard.no_push = true;
                }
            }
            if let Some(ultraspeed) = body.ultraspeed
                && guard.ultraspeed != ultraspeed
            {
                guard.ultraspeed = ultraspeed;
                changed = true;
            }
            if let Some(unplugged) = body.unplugged
                && guard.unplugged != unplugged
            {
                guard.unplugged = unplugged;
                changed = true;
            }
            if let Some(no_push) = body.no_push {
                let effective_no_push = no_push || guard.gate_mode == "full_auto";
                if guard.no_push != effective_no_push {
                    guard.no_push = effective_no_push;
                    changed = true;
                }
            }
            if let Some(policy) = requested_browser {
                guard.browser_policy = policy.to_string();
                guard.browser_choice = Some(policy);
            }
            (guard.clone(), changed)
        }
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Permission state lock failed." })),
            )
                .into_response();
        }
    };

    let mut restarted = false;
    // An agent reads the folder's answer when it starts.
    if (session_flags_changed || network_changed)
        && let Some(manager) = state.live_manager.as_ref()
    {
        if let Err(err) = manager
            .update_session_flags(
                &state,
                (!snapshot.free_in_sandbox()).then(|| snapshot.gate_mode.clone()),
                snapshot.ultraspeed,
                snapshot.no_push,
                snapshot.unplugged,
            )
            .await
        {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": err })),
            )
                .into_response();
        }
        restarted = true;
    }

    let kept = match requested_gate {
        Some(gate) => keep(&state, gate).await,
        None => false,
    };
    permission_answer(&state, &snapshot, restarted, Some(kept)).await
}

/// Keep the chosen level for the next start, here and in the terminal. `dev` and `full_auto` have no
/// place in the settings file, and the demo keeps nothing: those last until the dashboard stops.
async fn keep(state: &Arc<Shared>, gate: &str) -> bool {
    if gate == "full_auto" || state.config.intro.mode != "live" {
        return false;
    }
    let (Some(access), Some(dirs)) = (Access::parse(gate), state.resolve_dirs()) else {
        return false;
    };
    let kept = tokio::task::spawn_blocking(move || access::remember(&dirs, access)).await;
    matches!(kept, Ok(Ok(())))
}

fn gate_presets_json() -> serde_json::Value {
    json!({
        "hooks": [
            {
                "id": "cargo-check-stop",
                "label": "Run cargo check before finish",
                "event": "Stop",
                "matcher": "",
                "command": "cargo check --quiet || exit 2"
            },
            {
                "id": "format-on-write",
                "label": "Auto-format Rust after file edit",
                "event": "PostToolUse",
                "matcher": "write_file|patch",
                "command": "cargo fmt"
            }
        ],
        "rules": [
            {
                "id": "allow-cargo-test",
                "label": "Allow cargo test",
                "tool": "execute_command",
                "action": "allow",
                "command_glob": "cargo test*"
            },
            {
                "id": "block-rm-rf",
                "label": "Block recursive rm -rf",
                "tool": "execute_command",
                "action": "reject",
                "command_glob": "*rm -rf*",
                "message": "Blocked by workspace safety rule"
            }
        ]
    })
}

fn project_settings_path(project: &std::path::Path) -> std::path::PathBuf {
    project.join(".recode").join("settings.json")
}

pub(crate) async fn get_gate_config(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let path = project_settings_path(&project);
    let dirs = state.resolve_dirs();
    let (hooks, rules, trust) = match tokio::task::spawn_blocking(move || {
        let (hooks, rules) = crate::project_settings::project_gate(dirs.as_ref(), &project);
        let trust = crate::project_settings::report(dirs.as_ref(), &project);
        (hooks, rules, trust)
    })
    .await
    {
        Ok(found) => found,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Could not read the gate settings." })),
            )
                .into_response();
        }
    };
    Json(json!({
        "ok": true,
        "path": path.display().to_string(),
        "hooks": hooks,
        "rules": rules,
        "settings_trust": trust.json(),
        "settings_digest": trust.digest,
        "presets": gate_presets_json(),
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct UpdateGateConfigRequest {
    #[serde(default)]
    hooks: Vec<recode_core::config::Hook>,
    #[serde(default)]
    rules: Vec<recode_core::config::GateRule>,
    /// The person said yes to trusting the settings file the editor showed them.
    #[serde(default)]
    acknowledge_untrusted: bool,
    /// The `settings_digest` of the file the editor showed; `None` when there was none.
    #[serde(default)]
    settings_digest: Option<String>,
}

pub(crate) async fn set_gate_config(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<UpdateGateConfigRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.hooks.len() > 32 || body.rules.len() > 64 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Too many hooks (max 32) or rules (max 64)." })),
        )
            .into_response();
    }
    for h in &body.hooks {
        if !matches!(
            h.event.as_str(),
            "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "Stop"
        ) || h.command.trim().is_empty()
        {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Invalid hook event or empty command." })),
            )
                .into_response();
        }
    }
    for r in &body.rules {
        if r.tool.trim().is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Gate rule requires a tool pattern." })),
            )
                .into_response();
        }
    }

    let project = state.current_project();
    let path = project_settings_path(&project);
    let dirs = state.resolve_dirs();
    let saved = tokio::task::spawn_blocking(move || {
        let save = crate::project_settings::GateSave {
            hooks: &body.hooks,
            rules: &body.rules,
            acknowledge_untrusted: body.acknowledge_untrusted,
            settings_digest: body.settings_digest.as_deref(),
        };
        let outcome = crate::project_settings::save_gate(dirs.as_ref(), &project, &save, || {
            write_project_gate(&project, &body.hooks, &body.rules)
        });
        (body, outcome)
    })
    .await;
    let (body, outcome) = match saved {
        Ok(done) => done,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Could not save the gate settings." })),
            )
                .into_response();
        }
    };
    match outcome {
        Ok(crate::project_settings::SaveOutcome::Saved(trust)) => Json(json!({
            "ok": true,
            "path": path.display().to_string(),
            "hooks": body.hooks,
            "rules": body.rules,
            "settings_trust": trust.json(),
            "settings_digest": trust.digest,
        }))
        .into_response(),
        Ok(crate::project_settings::SaveOutcome::NeedsAcknowledgement(trust)) => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": trust.notice.clone().unwrap_or_else(|| "Trust this project's settings before saving hooks or allow rules.".into()),
                "needs_acknowledgement": true,
                "settings_trust": trust.json(),
                "settings_digest": trust.digest,
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed writing settings.json: {err}") })),
        )
            .into_response(),
    }
}

/// Write the editor's hooks and rules into the project settings file. `.recode` or the file may
/// have arrived with the project as a symlink; never write through one. `write_setting` edits
/// only the two gate keys and keeps the rest of the file, comments included, or refuses a file
/// it cannot parse.
fn write_project_gate(
    project: &std::path::Path,
    hooks: &[recode_core::config::Hook],
    rules: &[recode_core::config::GateRule],
) -> Result<(), String> {
    let path = project_settings_path(project);
    let relative = std::path::Path::new(".recode").join("settings.json");
    crate::project_fs::create_project_dir(project, std::path::Path::new(".recode"))
        .and_then(|_| crate::project_fs::check_no_symlink(project, &relative))
        .and_then(|_| {
            recode_ext::settings::change_settings(&path, |_| {
                vec![
                    (vec!["gate", "hooks"], Some(json!(hooks))),
                    (vec!["gate", "rules"], Some(json!(rules))),
                ]
            })
            .map_err(|err| err.to_string())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hooks the dashboard offers do what their labels say: only status 2 sends the agent back,
    /// with what the program wrote to standard error.
    #[cfg(unix)]
    #[test]
    fn the_offered_hooks_say_no_when_their_program_fails() {
        use std::os::unix::fs::PermissionsExt;
        let bin = tempfile::tempdir().unwrap();
        let cargo = bin.path().join("cargo");
        let presets = gate_presets_json();
        for (status, expected) in [(0, 0), (101, 2)] {
            let script = format!("#!/bin/sh\necho \"error in $1\" >&2\nexit {status}\n");
            std::fs::write(&cargo, script).unwrap();
            std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
            let stop = presets["hooks"][0]["command"].as_str().unwrap();
            let output = std::process::Command::new("/bin/sh")
                .args(["-c", stop])
                .env("PATH", bin.path())
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(expected));
            assert_eq!(output.stderr, b"error in check\n");
        }
        // It formats. With `--check` it would only complain, in words that are not JSON.
        assert_eq!(presets["hooks"][1]["command"], "cargo fmt");
    }
}
