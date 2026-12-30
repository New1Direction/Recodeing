//! "Claude plan" (`claude-agent`) endpoints for the Models panel: probe the user's local
//! `claude` CLI (`claude auth login`), persist non-secret connection state (`claude-agent.json`),
//! and clear it on disconnect.
//!
//! | Route | What it does |
//! | --- | --- |
//! | `GET /api/providers/claude-agent/status` | `idle`, `connected`, or why it is not: the last probe error, or a saved state that cannot be read |
//! | `POST /api/providers/claude-agent/connect` | Zero-token `initialize` probe; stores non-secret state |
//!
//! # Limits
//!
//! - `GET /status` reads `claude-agent.json` only and never starts `claude`. A plan that is connected is
//!   asked for its models again by `model_lists_api`.
//! - Never reads `~/.claude/.credentials.json` and never stores any token or secret.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_llm::claude_agent::probe::validate_probe;
use recode_llm::claude_agent::{
    ClaudeAgentConfig, ClaudeAgentError, ClaudeAgentState, StateStore, probe,
};
use recode_llm::connect::Choice;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The dashboard's side of the `claude-agent` connection.
#[derive(Default)]
pub(crate) struct ClaudeAgentManager {
    executable_override: Option<PathBuf>,
    last_error: Mutex<Option<(String, String)>>,
}

impl ClaudeAgentManager {
    #[cfg(test)]
    pub(crate) fn with_executable(path: PathBuf) -> Self {
        Self {
            executable_override: Some(path),
            last_error: Mutex::new(None),
        }
    }

    /// The program to run instead of the one on `PATH`. Only tests have one.
    pub(crate) fn program(&self) -> Option<&Path> {
        self.executable_override.as_deref()
    }

    fn set_last_error(&self, err: Option<(String, String)>) {
        if let Ok(mut guard) = self.last_error.lock() {
            *guard = err;
        }
    }

    fn last_error(&self) -> Option<(String, String)> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    pub(crate) fn disconnect(&self, state: &Shared) -> Result<(), String> {
        self.set_last_error(None);
        let dirs = state
            .resolve_dirs()
            .ok_or_else(|| "User directories are unavailable.".to_string())?;
        StateStore::new(dirs.claude_agent_state_file())
            .clear()
            .map_err(|err| err.to_string())
    }
}

fn plain_probe_error(err: &ClaudeAgentError) -> (&'static str, &'static str, StatusCode, String) {
    match err {
        ClaudeAgentError::MissingExecutable => (
            "claude_missing",
            "missing",
            StatusCode::BAD_REQUEST,
            "Claude Code CLI (`claude`) was not found on PATH. Install Claude Code and run `claude auth login` in a terminal.".to_string(),
        ),
        ClaudeAgentError::OutdatedVersion { found, minimum } => (
            "claude_outdated",
            "outdated",
            StatusCode::BAD_REQUEST,
            format!(
                "Claude Code {found} is too old; {minimum} or later is required. Run `claude update` in a terminal."
            ),
        ),
        ClaudeAgentError::NotLoggedIn => (
            "not_logged_in",
            "logged_out",
            StatusCode::BAD_REQUEST,
            "Claude Code is not signed in. Run `claude auth login` in a terminal, then click Connect again.".to_string(),
        ),
        other => (
            "probe_failed",
            "failed",
            StatusCode::BAD_GATEWAY,
            other.to_string(),
        ),
    }
}

/// `GET /api/providers/claude-agent/status`
pub(crate) async fn status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let dirs_opt = state.resolve_dirs();
    let stored = tokio::task::spawn_blocking(move || {
        dirs_opt.map(|d| StateStore::new(d.claude_agent_state_file()).load())
    })
    .await
    .ok()
    .flatten();

    if let Some(Ok(saved)) = &stored
        && saved.enabled
    {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "state": "connected",
                "version": saved.version,
                "account": saved.account.display_account(),
                "subscription_type": saved.account.subscription_type,
                "models": saved.models,
            }),
        );
    }
    if let Some((err_state, message)) = state.claude_agent.last_error() {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "state": err_state,
                "message": message,
            }),
        );
    }
    if let Some(Err(error)) = stored {
        // Not "idle": the person did connect, and must be told why that is gone.
        tracing::warn!(%error, "the saved Claude plan connection cannot be read");
        let message = "What was saved about your Claude plan cannot be read, so it counts as not \
                       connected. Connect again to save it anew.";
        let answer = json!({ "state": "failed", "message": message });
        return json_response(&state, StatusCode::OK, answer);
    }
    json_response(&state, StatusCode::OK, json!({ "state": "idle" }))
}

/// `POST /api/providers/claude-agent/connect`
pub(crate) async fn connect(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(dirs) = state.resolve_dirs() else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "error": "dirs_unavailable",
                "state": "failed",
                "message": "User directories are unavailable.",
            }),
        );
    };
    let config = ClaudeAgentConfig {
        executable: state.claude_agent.executable_override.clone(),
        cwd: Some(state.current_project()),
        ..ClaudeAgentConfig::default()
    };

    let probed = match probe(&config).await {
        Ok(res) => match validate_probe(&res) {
            Ok(()) => Ok(res),
            Err(err) => Err(err),
        },
        Err(err) => Err(err),
    };

    match probed {
        Ok(res) => {
            let saved = ClaudeAgentState {
                format: String::new(),
                enabled: true,
                version: res.version.clone(),
                account: res.account.clone(),
                models: res.models.clone(),
            };
            let state_path = dirs.claude_agent_state_file();
            let save_res =
                tokio::task::spawn_blocking(move || StateStore::new(state_path).save(&saved)).await;

            match save_res {
                Ok(Ok(())) => {
                    state.claude_agent.set_last_error(None);
                    state.model_lists.was_answered(Choice::ClaudeAgent);
                    json_response(
                        &state,
                        StatusCode::OK,
                        json!({
                            "state": "connected",
                            "version": res.version,
                            "account": res.account.display_account(),
                            "subscription_type": res.account.subscription_type,
                            "models": res.models,
                        }),
                    )
                }
                _ => json_response(
                    &state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({
                        "error": "state_save_failed",
                        "state": "failed",
                        "message": "Could not save Claude plan state.",
                    }),
                ),
            }
        }
        Err(err) => {
            let (code, err_state, http_status, message) = plain_probe_error(&err);
            state
                .claude_agent
                .set_last_error(Some((err_state.to_string(), message.clone())));
            json_response(
                &state,
                http_status,
                json!({
                    "error": code,
                    "state": err_state,
                    "message": message,
                }),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use recode_llm::claude_agent::testkit::{FakeClaude, FakeScenario};
    use serde_json::Value;
    use tempfile::TempDir;
    use tokio::task::JoinHandle;

    struct Bench {
        base: String,
        token: String,
        home: TempDir,
        client: reqwest::Client,
        server: JoinHandle<()>,
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    impl Bench {
        async fn start(executable: PathBuf) -> Self {
            let home = TempDir::new().unwrap();
            let project = home.path().join("project");
            std::fs::create_dir_all(&project).unwrap();
            let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
            state.dirs_override = Some(temp_dirs(&home.path().join("recode-home")));
            state.config.project = project.clone();
            state.project_dir = std::sync::RwLock::new(project);
            state.claude_agent = Arc::new(ClaudeAgentManager::with_executable(executable));
            let (base, token, server) = spawn_test_server(state).await;
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            Self {
                base,
                token,
                home,
                client,
                server,
            }
        }

        async fn get(&self, path: &str) -> (StatusCode, Value) {
            let res = self
                .client
                .get(format!("{}{path}", self.base))
                .bearer_auth(&self.token)
                .send()
                .await
                .unwrap();
            let status = res.status();
            let body = res.json::<Value>().await.unwrap();
            (status, body)
        }

        async fn post(&self, path: &str, body: &str) -> (StatusCode, Value) {
            let res = self
                .client
                .post(format!("{}{path}", self.base))
                .header("Origin", &self.base)
                .bearer_auth(&self.token)
                .body(body.to_string())
                .send()
                .await
                .unwrap();
            let status = res.status();
            let val = res.json::<Value>().await.unwrap();
            (status, val)
        }
    }

    #[tokio::test]
    async fn connect_ready_lists_models_and_disconnect_clears_state() {
        let fake = FakeClaude::new(FakeScenario::default());
        let bench = Bench::start(fake.path().to_path_buf()).await;

        let (code, status) = bench.get("/api/providers/claude-agent/status").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(status["state"], "idle");

        let (code, body) = bench
            .post("/api/providers/claude-agent/connect", "{}")
            .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "connected");
        assert_eq!(body["account"], "person@example.com");

        let (code, providers_body) = bench.get("/api/providers").await;
        assert_eq!(code, StatusCode::OK);
        let cp = providers_body["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "claude-agent")
            .unwrap();
        assert_eq!(cp["connected"], true);
        assert_eq!(cp["method"], "claude_cli");
        assert_eq!(cp["auth_mode"], "claude_agent");
        assert_eq!(cp["account"], "person@example.com");

        let cp_models: Vec<&str> = providers_body["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["provider"] == "claude-agent")
            .map(|m| m["model"].as_str().unwrap())
            .collect();
        assert!(cp_models.contains(&"opus"));
        assert!(cp_models.contains(&"sonnet"));
        assert!(!cp_models.contains(&"default"));

        // Pasting a token or base_url is rejected.
        let (code, _) = bench
            .post(
                "/api/providers/connect",
                r#"{"provider":"claude-agent","token":"sk-ant-not-allowed"}"#,
            )
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);

        // Disconnecting clears state.
        let (code, cleared) = bench
            .post(
                "/api/providers/connect",
                r#"{"provider":"claude-agent","clear":true}"#,
            )
            .await;
        assert_eq!(code, StatusCode::OK);
        let cp_after = cleared["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "claude-agent")
            .unwrap();
        assert_eq!(cp_after["connected"], false);
        assert!(
            !bench
                .home
                .path()
                .join("recode-home/data/claude-agent.json")
                .exists()
        );
    }

    #[tokio::test]
    async fn connect_reports_logged_out_outdated_and_missing() {
        let fake = FakeClaude::new(FakeScenario {
            logged_in: false,
            ..FakeScenario::default()
        });
        let bench = Bench::start(fake.path().to_path_buf()).await;
        let (code, body) = bench
            .post("/api/providers/claude-agent/connect", "{}")
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert_eq!(body["state"], "logged_out");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("claude auth login")
        );

        fake.set_scenario(FakeScenario {
            version: "2.1.100".into(),
            ..FakeScenario::default()
        });
        let (code, body) = bench
            .post("/api/providers/claude-agent/connect", "{}")
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert_eq!(body["state"], "outdated");
        assert!(body["message"].as_str().unwrap().contains("claude update"));

        let missing_bench = Bench::start(PathBuf::from("/nonexistent/claude")).await;
        let (code, body) = missing_bench
            .post("/api/providers/claude-agent/connect", "{}")
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert_eq!(body["state"], "missing");
    }

    #[tokio::test]
    async fn a_saved_connection_that_cannot_be_read_is_not_called_idle() {
        let bench = Bench::start(PathBuf::from("/nowhere/claude")).await;
        let data = bench.home.path().join("recode-home/data");
        std::fs::create_dir_all(&data).unwrap();
        let file = data.join("claude-agent.json");
        std::fs::write(&file, "{\"enabled\": true, ").unwrap();

        let (code, status) = bench.get("/api/providers/claude-agent/status").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(status["state"], "failed", "{status}");
        let message = status["message"].as_str().unwrap();
        assert!(message.contains("cannot be read"), "{message}");

        std::fs::remove_file(&file).unwrap();
        let (_, status) = bench.get("/api/providers/claude-agent/status").await;
        assert_eq!(status["state"], "idle");
    }
}
