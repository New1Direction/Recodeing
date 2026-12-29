//! What a live chat's agent starts with besides its provider and model: the mode, how hard the
//! model thinks (`--effort`) and keep rolling (`--until`, `--until-minutes`). The chat keeps them
//! and passes them to every agent process it starts, until the page changes them.
//!
//! `GET /api/orchestrator` reports them. `POST /api/orchestrator` sets any of `orchestrator`,
//! `effort` (`default` leaves it to the connection) and `until` (`null` turns keep rolling off),
//! then restarts the agent process, which resumes the take. A turn that is running is stopped.
//!
//! Limits: nothing saves them; a new dashboard starts with the defaults. The keep-rolling check is
//! a shell command typed in the page. It runs as the person, outside the sandbox, after each reply
//! (see `recode_agent::KeepRolling`). In demo mode no agent runs and the reply only echoes the
//! choices.

use super::{Chat, chats};
use crate::project_switch::RoutingSelectionState;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_core::Effort;
use recode_core::work_mode::WorkMode;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::{ffi::OsString, sync::Arc};

const MAX_BODY_BYTES: usize = 4096;
/// The longest check command the page may set.
pub(crate) const MAX_CHECK_BYTES: usize = 2000;
const DEFAULT_MINUTES: u32 = 120;
const MAX_MINUTES: u32 = 24 * 60;
/// The efforts the page offers. The command line also takes `none` and `minimal`.
const EFFORTS: [Effort; 5] = [
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
];
/// Flags these choices own: any copy in the dashboard's own child arguments is replaced.
const OWN_VALUE_FLAGS: [&str; 3] = ["--effort", "--until", "--until-minutes"];
const OWN_BOOL_FLAGS: [&str; 2] = ["--lock-tests", "--until-sandboxed"];

fn is_false(v: &bool) -> bool {
    !*v
}

/// Keep rolling: the check, how long a turn may keep going, and optional safety locks.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Until {
    pub(crate) command: String,
    pub(crate) minutes: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) lock_tests: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) sandboxed: bool,
}

/// The effort and keep-rolling choices for every agent process the chat starts.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RunChoices {
    /// `None` leaves effort to the connection's default.
    pub(crate) effort: Option<Effort>,
    pub(crate) until: Option<Until>,
}

impl RunChoices {
    /// Puts these choices on an agent process's arguments, replacing any it already had. Values
    /// are joined with `=`, so a check that starts with `-` is not read as a flag.
    pub(crate) fn add_to(&self, args: &mut Vec<OsString>) {
        let mut kept = Vec::with_capacity(args.len() + 3);
        let mut skip_value = false;
        for arg in args.drain(..) {
            if std::mem::take(&mut skip_value) {
                continue;
            }
            let text = arg.to_string_lossy();
            if OWN_VALUE_FLAGS.contains(&text.as_ref()) {
                skip_value = true;
                continue;
            }
            if OWN_BOOL_FLAGS.contains(&text.as_ref())
                || OWN_VALUE_FLAGS
                    .iter()
                    .any(|flag| text.starts_with(&format!("{flag}=")))
            {
                continue;
            }
            kept.push(arg);
        }
        if let Some(effort) = self.effort {
            kept.push(format!("--effort={}", effort.as_str()).into());
        }
        if let Some(until) = &self.until {
            kept.push(format!("--until={}", until.command).into());
            kept.push(format!("--until-minutes={}", until.minutes).into());
            if until.lock_tests {
                kept.push("--lock-tests".into());
            }
            if until.sandboxed {
                kept.push("--until-sandboxed".into());
            }
        }
        *args = kept;
    }

    fn effort_name(&self) -> &'static str {
        self.effort.map_or("default", Effort::as_str)
    }
}

/// A field that may be missing (keep it), `null` (turn it off) or a value.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize)]
struct ChoicesRequest {
    #[serde(default)]
    orchestrator: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default, deserialize_with = "present")]
    until: Option<Value>,
}

/// What a request asks to change; `None` keeps the current value.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Change {
    pub(crate) orchestrator: Option<String>,
    pub(crate) effort: Option<Option<Effort>>,
    pub(crate) until: Option<Option<Until>>,
}

/// Reads and checks a request. The error is the message for the page.
fn parse_change(value: Value) -> Result<Change, &'static str> {
    let request: ChoicesRequest =
        serde_json::from_value(value).map_err(|_| "Expected orchestrator, effort or until.")?;
    let orchestrator = match request.orchestrator {
        Some(mode) => {
            let mode = mode.trim().to_ascii_lowercase();
            if WorkMode::from_name(&mode).is_none() {
                return Err("Unsupported orchestrator mode.");
            }
            Some(mode)
        }
        None => None,
    };
    let effort = match request.effort.as_deref().map(str::trim) {
        None => None,
        Some(name) if name.eq_ignore_ascii_case("default") => Some(None),
        Some(name) => match Effort::parse(name).filter(|level| EFFORTS.contains(level)) {
            Some(level) => Some(Some(level)),
            None => return Err("Effort must be default, low, medium, high, xhigh or max."),
        },
    };
    let until = match request.until {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(parse_until(value)?)),
    };
    let change = Change {
        orchestrator,
        effort,
        until,
    };
    if change == Change::default() {
        return Err("Expected orchestrator, effort or until.");
    }
    Ok(change)
}

fn parse_until(value: Value) -> Result<Until, &'static str> {
    let command = value
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if command.is_empty() {
        return Err("Keep rolling needs a check command.");
    }
    if command.len() > MAX_CHECK_BYTES || command.contains('\0') {
        return Err("The check command is too long or has a NUL byte.");
    }
    let minutes = match value.get("minutes") {
        None | Some(Value::Null) => DEFAULT_MINUTES,
        Some(minutes) => minutes
            .as_u64()
            .and_then(|m| u32::try_from(m).ok())
            .filter(|m| (1..=MAX_MINUTES).contains(m))
            .ok_or("Minutes must be a whole number from 1 to 1440.")?,
    };
    let lock_tests = value
        .get("lock_tests")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let sandboxed = value
        .get("sandboxed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(Until {
        command: command.to_string(),
        minutes,
        lock_tests,
        sandboxed,
    })
}

fn view(orchestrator: &str, choices: &RunChoices) -> Value {
    json!({
        "orchestrator": orchestrator,
        "effort": choices.effort_name(),
        "until": choices.until,
    })
}

impl Chat {
    /// The chat's mode, effort and keep-rolling choices, as the page reads them.
    pub(crate) async fn choices_view(&self) -> Value {
        let guard = self.inner.lock().await;
        view(&guard.orchestrator, &guard.choices)
    }

    /// The models that the chat's agent works with.
    pub(crate) async fn models(&self) -> RoutingSelectionState {
        let guard = self.inner.lock().await;
        RoutingSelectionState {
            provider: guard.provider.clone(),
            model: guard.model.clone(),
            subagent_provider: guard.subagent_provider.clone(),
            subagent_model: guard.subagent_model.clone(),
            ..RoutingSelectionState::default()
        }
    }

    /// The provider and model for helper agents, from the next start of the agent on.
    pub(crate) async fn set_helper(&self, (provider, model): crate::project_switch::Helper) {
        let mut guard = self.inner.lock().await;
        guard.subagent_provider = provider;
        guard.subagent_model = model;
    }

    /// The saved conversation that is open, and whether the agent is at work in it.
    pub(crate) async fn open_conversation(&self) -> (Option<String>, bool) {
        let guard = self.inner.lock().await;
        (guard.active_take_id.clone(), guard.active_turn)
    }

    /// Applies `change` and restarts the agent process with it. Returns the resumed take and
    /// the choices now in force.
    pub(crate) async fn change_choices(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        change: Change,
    ) -> Result<(Option<String>, Value), &'static str> {
        let resume_id = self.restart_with(shared, move |guard| {
            if let Some(mode) = change.orchestrator {
                guard.orchestrator = mode;
            }
            if let Some(effort) = change.effort {
                guard.choices.effort = effort;
            }
            if let Some(until) = change.until {
                guard.choices.until = until;
            }
        });
        Ok((resume_id.await?, self.choices_view().await))
    }
}

/// Whether a helper that is not the main model reviews what a turn changed. It does, unless the
/// person started the dashboard with `RECODE_SECOND_EAR` set to a word for no.
pub(super) fn review_wanted() -> bool {
    let set = std::env::var("RECODE_SECOND_EAR").unwrap_or_default();
    let no = ["0", "false", "no", "off", "n", "f"];
    !no.contains(&set.trim().to_ascii_lowercase().as_str())
}

fn bad_request(state: &Shared, message: &str) -> Response {
    json_response(
        state,
        StatusCode::BAD_REQUEST,
        json!({ "error": "bad_request", "message": message }),
    )
}

pub(crate) fn routes() -> axum::Router<Arc<Shared>> {
    axum::Router::new().route(
        "/api/orchestrator",
        axum::routing::get(current).post(switch),
    )
}

/// `GET /api/orchestrator`.
pub(crate) async fn current(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let body = match chats::asked_for(&state, &headers) {
        Some(chat) => chat.choices_view().await,
        None if state.live_manager.is_some() => return chats::chat_closed(&state),
        None => {
            let effort = state
                .effort
                .lock()
                .map(|guard| guard.clone())
                .unwrap_or_else(|_| "default".into());
            json!({ "orchestrator": "smart", "effort": effort, "until": Value::Null })
        }
    };
    json_response(&state, StatusCode::OK, body)
}

/// `POST /api/orchestrator`.
pub(crate) async fn switch(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return bad_request(&state, "Request body too large.");
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return bad_request(&state, "Request body must be UTF-8 JSON.");
    };
    let Ok(parsed) = recode_line::parse_unique_json(text) else {
        return bad_request(&state, "Malformed JSON request.");
    };
    let change = match parse_change(parsed) {
        Ok(change) => change,
        Err(message) => return bad_request(&state, message),
    };
    let Some(manager) = state.live_manager.clone() else {
        // Demo mode: no agent runs, so the choices are only echoed.
        let mut echo = RunChoices::default();
        if let Some(effort) = change.effort {
            echo.effort = effort;
            if let Ok(mut guard) = state.effort.lock() {
                *guard = echo.effort_name().to_string();
            }
        }
        echo.until = change.until.flatten();
        let mode = change.orchestrator.as_deref().unwrap_or("smart");
        let mut body = view(mode, &echo);
        body["effort"] = json!(state.effort.lock().map(|g| g.clone()).ok());
        body["take_id"] = Value::Null;
        body["mode"] = json!(state.config.intro.mode);
        return json_response(&state, StatusCode::OK, body);
    };
    let Some(chat) = manager.asked_for(&headers) else {
        return chats::chat_closed(&state);
    };
    match chat.change_choices(&state, change).await {
        Ok((take_id, mut body)) => {
            body["take_id"] = json!(take_id);
            json_response(&state, StatusCode::OK, body)
        }
        Err(message) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "switch_failed", "message": message }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn a_chosen_effort_and_check_reach_the_agent_arguments() {
        let mut built = args(&[
            "--live-input",
            "--effort",
            "low",
            "--until=old",
            "--lock-tests",
            "--until-sandboxed",
        ]);
        RunChoices {
            effort: Some(Effort::High),
            until: Some(Until {
                command: "-x cargo test".into(),
                minutes: 30,
                lock_tests: true,
                sandboxed: true,
            }),
        }
        .add_to(&mut built);
        assert_eq!(
            built,
            args(&[
                "--live-input",
                "--effort=high",
                "--until=-x cargo test",
                "--until-minutes=30",
                "--lock-tests",
                "--until-sandboxed",
            ])
        );
        RunChoices::default().add_to(&mut built);
        assert_eq!(built, args(&["--live-input"]));
    }

    #[test]
    fn a_request_changes_only_what_it_names() {
        let change = parse_change(json!({ "effort": "xhigh" })).unwrap();
        assert_eq!(change.effort, Some(Some(Effort::Xhigh)));
        assert_eq!((change.orchestrator, change.until), (None, None));

        let change = parse_change(json!({ "effort": "default", "until": null })).unwrap();
        assert_eq!(change.effort, Some(None));
        assert_eq!(change.until, Some(None));

        let change = parse_change(json!({ "until": { "command": " make test " } })).unwrap();
        let until = change.until.flatten().unwrap();
        assert_eq!((until.command.as_str(), until.minutes), ("make test", 120));
    }

    #[test]
    fn a_bad_request_is_refused_with_a_reason() {
        for (body, reason) in [
            (json!({}), "Expected orchestrator, effort or until."),
            (
                json!({ "wrong": "plan" }),
                "Expected orchestrator, effort or until.",
            ),
            (
                json!({ "orchestrator": "" }),
                "Unsupported orchestrator mode.",
            ),
            (
                json!({ "effort": "minimal" }),
                "Effort must be default, low, medium, high, xhigh or max.",
            ),
            (
                json!({ "until": { "command": "  " } }),
                "Keep rolling needs a check command.",
            ),
            (
                json!({ "until": { "command": "true", "minutes": 0 } }),
                "Minutes must be a whole number from 1 to 1440.",
            ),
            (
                json!({ "until": { "command": "x".repeat(MAX_CHECK_BYTES + 1) } }),
                "The check command is too long or has a NUL byte.",
            ),
        ] {
            assert_eq!(parse_change(body.clone()).unwrap_err(), reason, "{body}");
        }
    }
}
