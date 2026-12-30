//! "Gemini plan" (`gemini-agent`) endpoints for the Models panel: probe the user's local
//! `gemini` CLI (`gemini` Google sign-in), persist non-secret connection state
//! (`gemini-agent.json`), and clear it on disconnect.
//!
//! | Route | What it does |
//! | --- | --- |
//! | `GET /api/providers/gemini-agent/status` | `idle`, `connected`, or why it is not: the last probe error, or a saved state that cannot be read |
//! | `POST /api/providers/gemini-agent/connect` | Zero-token version & login probe; stores non-secret state |
//!
//! # Limits
//!
//! - `GET /status` reads `gemini-agent.json` only and never starts `gemini`. A plan that is connected is
//!   asked for its models again by `model_lists_api`.
//! - Never reads `~/.gemini/oauth_creds.json` and never stores any token or secret.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_llm::connect::Choice;
use recode_llm::gemini_agent::probe::validate_probe;
use recode_llm::gemini_agent::{
    GeminiAgentConfig, GeminiAgentError, GeminiAgentState, StateStore, probe,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The dashboard's side of the `gemini-agent` connection.
#[derive(Default)]
pub(crate) struct GeminiAgentManager {
    executable_override: Option<PathBuf>,
    gemini_home_override: Option<PathBuf>,
    last_error: Mutex<Option<(String, String)>>,
}

impl GeminiAgentManager {
    #[cfg(test)]
    pub(crate) fn with_test_paths(executable: PathBuf, gemini_home: PathBuf) -> Self {
        Self {
            executable_override: Some(executable),
            gemini_home_override: Some(gemini_home),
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
        StateStore::new(dirs.gemini_agent_state_file())
            .clear()
            .map_err(|err| err.to_string())
    }
}

fn plain_probe_error(err: &GeminiAgentError) -> (&'static str, &'static str, StatusCode, String) {
    match err {
        GeminiAgentError::MissingExecutable => (
            "gemini_missing",
            "missing",
            StatusCode::BAD_REQUEST,
            "Gemini CLI (`gemini`) was not found on PATH. Install with `npm install -g @google/gemini-cli` and run `gemini` in a terminal to sign in with Google.".to_string(),
        ),
        GeminiAgentError::NotLoggedIn => (
            "not_logged_in",
            "logged_out",
            StatusCode::BAD_REQUEST,
            "Gemini CLI is not signed in with a Google account. Run `gemini` in a terminal, choose \"Login with Google\", then click Connect again.".to_string(),
        ),
        GeminiAgentError::ApiKeyAuthOnly => (
            "api_key_auth_only",
            "api_key_only",
            StatusCode::BAD_REQUEST,
            "Gemini CLI is set to API-key auth only. Run `gemini` and switch `/auth` to \"Login with Google\", or paste an API key under Gemini instead.".to_string(),
        ),
        other => (
            "probe_failed",
            "failed",
            StatusCode::BAD_GATEWAY,
            other.to_string(),
        ),
    }
}

/// `GET /api/providers/gemini-agent/status`
pub(crate) async fn status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let dirs_opt = state.resolve_dirs();
    let stored = tokio::task::spawn_blocking(move || {
        dirs_opt.map(|d| StateStore::new(d.gemini_agent_state_file()).load())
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
                "auth_type": saved.account.auth_type,
                "subscription_type": saved.account.subscription_type,
                "models": saved.models,
            }),
        );
    }
    if let Some((err_state, message)) = state.gemini_agent.last_error() {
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
        tracing::warn!(%error, "the saved Gemini plan connection cannot be read");
        let message = "What was saved about your Gemini plan cannot be read, so it counts as not \
                       connected. Connect again to save it anew.";
        let answer = json!({ "state": "failed", "message": message });
        return json_response(&state, StatusCode::OK, answer);
    }
    json_response(&state, StatusCode::OK, json!({ "state": "idle" }))
}

/// `POST /api/providers/gemini-agent/connect`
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
    let config = GeminiAgentConfig {
        executable: state.gemini_agent.executable_override.clone(),
        cwd: Some(state.current_project()),
        gemini_home: state.gemini_agent.gemini_home_override.clone(),
        ..GeminiAgentConfig::default()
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
            let saved = GeminiAgentState {
                format: String::new(),
                enabled: true,
                version: res.version.clone(),
                account: res.account.clone(),
                models: res.models.clone(),
            };
            let state_path = dirs.gemini_agent_state_file();
            let save_res =
                tokio::task::spawn_blocking(move || StateStore::new(state_path).save(&saved)).await;

            match save_res {
                Ok(Ok(())) => {
                    state.gemini_agent.set_last_error(None);
                    state.model_lists.was_answered(Choice::GeminiAgent);
                    json_response(
                        &state,
                        StatusCode::OK,
                        json!({
                            "state": "connected",
                            "version": res.version,
                            "account": res.account.display_account(),
                            "auth_type": res.account.auth_type,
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
                        "message": "Could not save Gemini plan state.",
                    }),
                ),
            }
        }
        Err(err) => {
            let (code, err_state, http_status, message) = plain_probe_error(&err);
            state
                .gemini_agent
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
    use recode_llm::gemini_agent::testkit::{FakeGemini, FakeScenario};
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
        async fn start(executable: PathBuf, gemini_home: PathBuf) -> Self {
            let home = TempDir::new().unwrap();
            let project = home.path().join("project");
            std::fs::create_dir_all(&project).unwrap();
            let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
            state.dirs_override = Some(temp_dirs(&home.path().join("recode-home")));
            state.config.project = project.clone();
            state.project_dir = std::sync::RwLock::new(project);
            state.gemini_agent =
                Arc::new(GeminiAgentManager::with_test_paths(executable, gemini_home));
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
        let fake = FakeGemini::new(FakeScenario::default());
        let bench = Bench::start(fake.path().to_path_buf(), fake.gemini_home().to_path_buf()).await;

        let (code, status) = bench.get("/api/providers/gemini-agent/status").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(status["state"], "idle");

        let (code, body) = bench
            .post("/api/providers/gemini-agent/connect", "{}")
            .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "connected");
        assert_eq!(body["account"], "person@gmail.com");

        let (code, providers_body) = bench.get("/api/providers").await;
        assert_eq!(code, StatusCode::OK);
        let gp = providers_body["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "gemini-agent")
            .unwrap();
        assert_eq!(gp["connected"], true);
        assert_eq!(gp["method"], "gemini_cli");
        assert_eq!(gp["auth_mode"], "gemini_agent");
        assert_eq!(gp["account"], "person@gmail.com");

        let gp_models: Vec<&str> = providers_body["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["provider"] == "gemini-agent")
            .map(|m| m["model"].as_str().unwrap())
            .collect();
        assert!(gp_models.contains(&"gemini-4-neon"));
        assert!(gp_models.contains(&"gemini-4-hydrogen"));

        // Pasting a token or base_url is rejected.
        let (code, _) = bench
            .post(
                "/api/providers/connect",
                r#"{"provider":"gemini-agent","token":"AIza-not-allowed"}"#,
            )
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);

        // Disconnecting clears state.
        let (code, cleared) = bench
            .post(
                "/api/providers/connect",
                r#"{"provider":"gemini-agent","clear":true}"#,
            )
            .await;
        assert_eq!(code, StatusCode::OK);
        let gp_after = cleared["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "gemini-agent")
            .unwrap();
        assert_eq!(gp_after["connected"], false);
        assert!(
            !bench
                .home
                .path()
                .join("recode-home/data/gemini-agent.json")
                .exists()
        );
    }

    #[tokio::test]
    async fn connect_reports_logged_out_api_key_only_and_missing() {
        let fake = FakeGemini::new(FakeScenario {
            logged_in: false,
            email: None,
            auth_type: None,
            ..FakeScenario::default()
        });
        let bench = Bench::start(fake.path().to_path_buf(), fake.gemini_home().to_path_buf()).await;
        let (code, body) = bench
            .post("/api/providers/gemini-agent/connect", "{}")
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert_eq!(body["state"], "logged_out");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("Login with Google")
        );

        fake.set_scenario(FakeScenario {
            logged_in: false,
            email: None,
            auth_type: Some("gemini-api-key".into()),
            ..FakeScenario::default()
        });
        let (code, body) = bench
            .post("/api/providers/gemini-agent/connect", "{}")
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert_eq!(body["state"], "api_key_only");

        let missing_bench = Bench::start(
            PathBuf::from("/nonexistent/gemini"),
            fake.gemini_home().to_path_buf(),
        )
        .await;
        let (code, body) = missing_bench
            .post("/api/providers/gemini-agent/connect", "{}")
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert_eq!(body["state"], "missing");
    }

    #[tokio::test]
    async fn a_saved_connection_that_cannot_be_read_is_not_called_idle() {
        let nowhere = PathBuf::from("/nowhere/gemini");
        let bench = Bench::start(nowhere.clone(), nowhere).await;
        let data = bench.home.path().join("recode-home/data");
        std::fs::create_dir_all(&data).unwrap();
        let file = data.join("gemini-agent.json");
        std::fs::write(&file, "{\"enabled\": true, ").unwrap();

        let (code, status) = bench.get("/api/providers/gemini-agent/status").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(status["state"], "failed", "{status}");
        let message = status["message"].as_str().unwrap();
        assert!(message.contains("cannot be read"), "{message}");

        std::fs::remove_file(&file).unwrap();
        let (_, status) = bench.get("/api/providers/gemini-agent/status").await;
        assert_eq!(status["state"], "idle");
    }
}
