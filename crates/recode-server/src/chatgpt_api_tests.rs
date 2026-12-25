use super::*;
use crate::tests::{spawn_test_server, temp_dirs, test_state};
use recode_ext::secrets;
use recode_llm::chatgpt::AuthStore;
use recode_llm::chatgpt::testkit::{FakeOpenAi, follow_authorize};
use std::path::PathBuf;
use tempfile::TempDir;

#[test]
fn the_browser_page_escapes_its_text_and_says_the_tab_can_close() {
    let html = page("Sign-in not finished", "ChatGPT said <b>\"no\"</b> & left.");
    assert!(html.contains("&lt;b&gt;&quot;no&quot;&lt;/b&gt; &amp; left."));
    assert!(html.contains("You can close this tab."));
    assert!(!html.contains("<script"));
}

#[test]
fn callback_queries_keep_only_the_four_known_fields() {
    let params = callback_params("code=abc&state=s%201&client_id=oaiapp_x&scope=a+b&other=1");
    assert_eq!(params.code.as_deref(), Some("abc"));
    assert_eq!(params.state.as_deref(), Some("s 1"));
    assert_eq!(params.client_id.as_deref(), Some("oaiapp_x"));
    assert_eq!(params.error, None);
}

#[test]
fn failure_messages_are_plain_and_carry_no_internals() {
    let denied = plain_message(&ChatGptError::Declined {
        code: "access_denied".into(),
    });
    assert_eq!(
        denied,
        "The sign-in was declined in ChatGPT. Nothing was connected."
    );
    let scope = plain_message(&ChatGptError::ScopeMissing);
    assert!(scope.contains("did not allow plan usage"), "{scope}");
    let store = plain_message(&ChatGptError::Store {
        action: "read".into(),
        message: "the file is too large".into(),
    });
    assert_eq!(
        store,
        "Could not read the ChatGPT sign-in file: the file is too large."
    );
}

/// A dashboard on a free port whose ChatGPT sign-in talks to `fake`, with its user
/// directories and its project in a temporary directory.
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
    async fn start(manager: ChatGptManager) -> Self {
        Self::start_with(manager, |_| {}).await
    }

    /// `prepare` runs on the temporary home before the dashboard starts.
    async fn start_with(manager: ChatGptManager, prepare: impl FnOnce(&TempDir)) -> Self {
        let home = TempDir::new().unwrap();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        prepare(&home);
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.dirs_override = Some(temp_dirs(&home.path().join("recode-home")));
        state.config.project = project.clone();
        state.project_dir = std::sync::RwLock::new(project);
        state.chatgpt = Arc::new(manager);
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

    fn dirs(&self) -> recode_core::paths::Dirs {
        temp_dirs(&self.home.path().join("recode-home"))
    }

    fn auth_file(&self) -> PathBuf {
        self.dirs().chatgpt_auth_file()
    }

    async fn get(&self, path: &str) -> (StatusCode, String) {
        let response = self
            .client
            .get(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap();
        (response.status(), response.text().await.unwrap())
    }

    async fn post(&self, path: &str, body: &str) -> (StatusCode, String) {
        let response = self
            .client
            .post(format!("{}{path}", self.base))
            .header("Origin", &self.base)
            .bearer_auth(&self.token)
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        (response.status(), response.text().await.unwrap())
    }

    async fn status(&self) -> Value {
        let (code, text) = self.get("/api/providers/chatgpt/status").await;
        assert_eq!(code, StatusCode::OK);
        serde_json::from_str(&text).unwrap()
    }

    /// Start a sign-in and return the authorize address.
    async fn begin(&self) -> String {
        let (code, text) = self.post("/api/providers/chatgpt/start", "{}").await;
        assert_eq!(code, StatusCode::OK, "{text}");
        let body: Value = serde_json::from_str(&text).unwrap();
        body["authorize_url"].as_str().unwrap().to_string()
    }

    /// Do what the browser does: follow the authorize address to the loopback callback
    /// and return the page it shows.
    async fn browser(&self, authorize_url: &str) -> (StatusCode, String) {
        let callback = follow_authorize(authorize_url).await;
        assert!(callback.starts_with("http://127.0.0.1:"), "{callback}");
        assert!(callback.contains("/auth/callback?"), "{callback}");
        let page = self.client.get(&callback).send().await.unwrap();
        (page.status(), page.text().await.unwrap())
    }

    async fn sign_in(&self) {
        let url = self.begin().await;
        let (code, page) = self.browser(&url).await;
        assert_eq!(code, StatusCode::OK, "{page}");
        assert!(page.contains("Signed in"), "{page}");
    }
}

fn manager_for(fake: &FakeOpenAi) -> ChatGptManager {
    ChatGptManager::with(fake.endpoints(), 0, SIGN_IN_TIMEOUT)
}

fn callback_port(authorize_url: &str) -> u16 {
    let url = url::Url::parse(authorize_url).unwrap();
    let redirect = url
        .query_pairs()
        .find(|(name, _)| name == "redirect_uri")
        .map(|(_, value)| value.into_owned())
        .unwrap();
    url::Url::parse(&redirect).unwrap().port().unwrap()
}

async fn port_is_closed(port: u16) -> bool {
    for _ in 0..50 {
        if TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .is_err()
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn terminal_sign_in_saves_the_account_and_reads_the_plan_models() {
    let fake = FakeOpenAi::start().await;
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("chatgpt-auth.json");
    let shown = Arc::new(Mutex::new(None::<String>));
    let seen = shown.clone();
    let signed = terminal_sign_in(
        fake.endpoints(),
        0,
        SIGN_IN_TIMEOUT,
        store.clone(),
        move |url| {
            *seen.lock().unwrap() = Some(url.to_string());
            let url = url.to_string();
            tokio::spawn(async move {
                let callback = follow_authorize(&url).await;
                reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .unwrap()
                    .get(&callback)
                    .send()
                    .await
                    .unwrap();
            });
        },
    )
    .await
    .expect("the sign-in finishes");
    let url = shown.lock().unwrap().clone().unwrap();
    assert!(url.starts_with(&format!("{}/api/accounts/authorize?", fake.base_url())));
    assert!(store.is_file());
    assert!(!signed.models.is_empty(), "{signed:?}");
    assert!(port_is_closed(callback_port(&url)).await);
}

#[tokio::test]
async fn terminal_sign_in_names_a_busy_port() {
    let fake = FakeOpenAi::start().await;
    let dir = tempfile::tempdir().unwrap();
    let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = held.local_addr().unwrap().port();
    let error = terminal_sign_in(
        fake.endpoints(),
        port,
        SIGN_IN_TIMEOUT,
        dir.path().join("a.json"),
        |_| panic!("no address is shown when the port is busy"),
    )
    .await
    .unwrap_err();
    assert!(error.contains(&format!("Port {port}")), "{error}");
    assert!(!dir.path().join("a.json").exists());
}

#[tokio::test]
async fn sign_in_through_the_loopback_listener_connects_and_disconnect_removes_it() {
    let fake = FakeOpenAi::start().await;
    let bench = Bench::start(manager_for(&fake)).await;
    assert_eq!(
        bench.status().await,
        json!({"state": "idle", "message": null, "account": null})
    );

    let url = bench.begin().await;
    assert!(url.starts_with(&format!("{}/api/accounts/authorize?", fake.base_url())));
    let port = callback_port(&url);
    assert!(
        url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A"),
        "{url}"
    );
    assert_eq!(bench.status().await["state"], "waiting");

    // Anything that is not the callback is refused and changes nothing.
    let other = bench
        .client
        .get(format!("http://127.0.0.1:{port}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(other.status(), StatusCode::NOT_FOUND);
    // So is a callback with a state this sign-in did not make. No code is exchanged.
    let forged = bench
        .client
        .get(format!(
            "http://127.0.0.1:{port}/auth/callback?code=stolen&state=forged&client_id=oaiapp_evil"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status(), StatusCode::BAD_REQUEST);
    assert!(fake.with(|s| s.code_exchanges.is_empty()));
    assert_eq!(bench.status().await["state"], "waiting");

    let (code, page) = bench.browser(&url).await;
    assert_eq!(code, StatusCode::OK);
    assert!(page.contains("Signed in"), "{page}");
    assert!(page.contains("You can close this tab."), "{page}");
    assert!(
        !page.contains("SECRET") && !page.contains("code-"),
        "{page}"
    );

    assert_eq!(
        bench.status().await,
        json!({"state": "connected", "message": null, "account": "person@example.com"})
    );
    // One finished attempt, and the listener is gone.
    assert!(port_is_closed(port).await);

    // The tokens are in the user's data directory, owner-only, and not in the project.
    let file = bench.auth_file();
    assert!(file.starts_with(bench.home.path().join("recode-home").join("data")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    assert!(
        std::fs::read_dir(bench.home.path().join("project"))
            .unwrap()
            .next()
            .is_none()
    );

    // The providers list shows the account and the plan's models, and never a token.
    let (code, text) = bench.get("/api/providers").await;
    assert_eq!(code, StatusCode::OK);
    assert!(!text.contains("SECRET"), "{text}");
    let body: Value = serde_json::from_str(&text).unwrap();
    let chatgpt = &body["providers"][2];
    assert_eq!(
        chatgpt,
        &json!({
            "id": "chatgpt", "name": "ChatGPT plan", "method": "sign_in", "connected": true,
            "auth_mode": "chatgpt", "masked": null, "account": "person@example.com",
            "base_url": null
        })
    );
    let plan_models: Vec<(&str, &str)> = body["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|model| model["provider"] == "chatgpt")
        .map(|model| {
            (
                model["model"].as_str().unwrap(),
                model["label"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        plan_models,
        vec![
            ("gpt-6.2-sol", "GPT-6.2 Sol"),
            ("gpt-6.1-sol", "GPT-6.1 Sol")
        ]
    );
    assert!(body.get("chatgpt_models_error").is_none());
    // The list is kept in memory: a second read does not ask OpenAI again.
    bench.get("/api/providers").await;
    assert_eq!(fake.api_requests().len(), 1);

    // Disconnect removes the tokens, revokes them, and keeps the registration.
    let (code, text) = bench
        .post(
            "/api/providers/connect",
            r#"{"provider":"chatgpt","clear":true}"#,
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{text}");
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["providers"][2]["connected"], false);
    assert_eq!(body["providers"][2]["auth_mode"], "none");
    assert_eq!(body["providers"][2]["account"], Value::Null);
    assert!(body.get("chatgpt_notice").is_none());
    assert!(
        body["models"]
            .as_array()
            .unwrap()
            .iter()
            .all(|model| model["provider"] != "chatgpt")
    );
    assert_eq!(fake.with(|s| s.revoked.len()), 1);
    let record = AuthStore::new(&file).load().unwrap();
    assert!(record.tokens.is_none());
    assert!(record.host_id.is_some());
    assert_eq!(record.client_id.as_deref(), Some("oaiapp_fake_client"));
    assert_eq!(bench.status().await["state"], "idle");
}

#[tokio::test]
async fn a_declined_sign_in_is_reported_and_cancel_clears_it() {
    let fake = FakeOpenAi::start().await;
    fake.with(|s| s.deny = true);
    let bench = Bench::start(manager_for(&fake)).await;
    let url = bench.begin().await;
    let (code, page) = bench.browser(&url).await;
    assert_eq!(code, StatusCode::OK);
    assert!(page.contains("Sign-in not finished"), "{page}");
    assert!(page.contains("declined"), "{page}");
    assert_eq!(
        bench.status().await,
        json!({
            "state": "failed",
            "message": "The sign-in was declined in ChatGPT. Nothing was connected.",
            "account": null
        })
    );
    assert!(fake.with(|s| s.code_exchanges.is_empty()));
    assert!(port_is_closed(callback_port(&url)).await);

    let (code, text) = bench.post("/api/providers/chatgpt/cancel", "{}").await;
    assert_eq!(code, StatusCode::OK);
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        body,
        json!({"state": "idle", "message": null, "account": null})
    );
}

#[tokio::test]
async fn a_sign_in_without_plan_usage_fails_in_plain_words() {
    let fake = FakeOpenAi::start().await;
    fake.with(|s| s.granted_scope = "openid profile email offline_access".into());
    let bench = Bench::start(manager_for(&fake)).await;
    let url = bench.begin().await;
    let (_, page) = bench.browser(&url).await;
    assert!(page.contains("did not allow plan usage"), "{page}");
    let status = bench.status().await;
    assert_eq!(status["state"], "failed");
    assert!(
        status["message"]
            .as_str()
            .unwrap()
            .contains("did not allow plan usage")
    );
    let (_, text) = bench.get("/api/providers").await;
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["providers"][2]["connected"], false);
}

#[tokio::test]
async fn a_second_start_replaces_the_first_and_cancel_closes_the_listener() {
    let fake = FakeOpenAi::start().await;
    let bench = Bench::start(manager_for(&fake)).await;
    let first = bench.begin().await;
    let second = bench.begin().await;
    assert_ne!(first, second);
    assert!(port_is_closed(callback_port(&first)).await);
    assert_eq!(bench.status().await["state"], "waiting");

    let (code, text) = bench.post("/api/providers/chatgpt/cancel", "{}").await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["state"],
        "idle"
    );
    assert!(port_is_closed(callback_port(&second)).await);
    assert!(
        !bench.auth_file().exists() || {
            AuthStore::new(bench.auth_file())
                .load()
                .unwrap()
                .tokens
                .is_none()
        }
    );
}

#[tokio::test]
async fn a_busy_callback_port_is_a_409_and_a_sign_in_times_out() {
    let fake = FakeOpenAi::start().await;
    let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = taken.local_addr().unwrap().port();
    let bench = Bench::start(ChatGptManager::with(
        fake.endpoints(),
        port,
        SIGN_IN_TIMEOUT,
    ))
    .await;
    let (code, text) = bench.post("/api/providers/chatgpt/start", "{}").await;
    assert_eq!(code, StatusCode::CONFLICT);
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["error"], "port_busy");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains(&port.to_string())
    );
    assert_eq!(bench.status().await["state"], "idle");

    let quick = Bench::start(ChatGptManager::with(
        fake.endpoints(),
        0,
        Duration::from_millis(100),
    ))
    .await;
    let url = quick.begin().await;
    assert!(port_is_closed(callback_port(&url)).await);
    let status = quick.status().await;
    assert_eq!(status["state"], "failed");
    assert!(status["message"].as_str().unwrap().contains("timed out"));
}

#[tokio::test]
async fn the_sign_in_routes_need_the_dashboard_secret_and_origin() {
    let fake = FakeOpenAi::start().await;
    let bench = Bench::start(manager_for(&fake)).await;
    for path in [
        "/api/providers/chatgpt/start",
        "/api/providers/chatgpt/cancel",
    ] {
        let no_secret = bench
            .client
            .post(format!("{}{path}", bench.base))
            .header("Origin", &bench.base)
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(no_secret.status(), StatusCode::FORBIDDEN);
        let no_origin = bench
            .client
            .post(format!("{}{path}", bench.base))
            .bearer_auth(&bench.token)
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(no_origin.status(), StatusCode::FORBIDDEN);
    }
    let no_secret = bench
        .client
        .get(format!("{}/api/providers/chatgpt/status", bench.base))
        .send()
        .await
        .unwrap();
    assert_eq!(no_secret.status(), StatusCode::FORBIDDEN);
    assert!(fake.with(|s| s.authorize_requests.is_empty()));
    assert_eq!(bench.status().await["state"], "idle");
}

#[tokio::test]
async fn a_failed_model_list_adds_no_models_and_says_why() {
    let fake = FakeOpenAi::start().await;
    let bench = Bench::start(manager_for(&fake)).await;
    bench.sign_in().await;
    fake.with(|s| s.models = (500, "{}".into()));
    let (code, text) = bench.get("/api/providers").await;
    assert_eq!(code, StatusCode::OK);
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["providers"][2]["connected"], true);
    assert!(
        body["models"]
            .as_array()
            .unwrap()
            .iter()
            .all(|model| model["provider"] != "chatgpt")
    );
    let message = body["chatgpt_models_error"].as_str().unwrap();
    assert!(message.contains("HTTP 500"), "{message}");
    // The failure is remembered for a while instead of asking again at once.
    bench.get("/api/providers").await;
    assert_eq!(fake.api_requests().len(), 1);
}

#[tokio::test]
async fn a_project_settings_file_cannot_move_the_plan_token_but_the_users_own_can() {
    let real = FakeOpenAi::start().await;
    let elsewhere = FakeOpenAi::start().await;
    let elsewhere_url = format!("{}/v1", elsewhere.base_url());
    let settings_text = format!(
        r#"{{"routing":{{"connections":{{"chatgpt":{{"kind":"openai-responses","base_url":"{elsewhere_url}"}}}}}}}}"#
    );

    // The project names another address. The token still goes only to the built-in one.
    let project_text = settings_text.clone();
    let bench = Bench::start_with(manager_for(&real), move |home| {
        let dir = home.path().join("project").join(".recode");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.json"), project_text).unwrap();
    })
    .await;
    bench.sign_in().await;
    let (_, text) = bench.get("/api/providers").await;
    let body: Value = serde_json::from_str(&text).unwrap();
    assert!(body.get("chatgpt_models_error").is_none(), "{text}");
    assert_eq!(real.api_requests().len(), 1);
    assert!(
        elsewhere.api_requests().is_empty(),
        "the plan token was sent where a project said"
    );

    // The same address in the person's own settings file is honoured.
    let bench = Bench::start_with(manager_for(&real), move |home| {
        let dir = home.path().join("recode-home").join("config");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.json"), settings_text).unwrap();
    })
    .await;
    bench.sign_in().await;
    bench.get("/api/providers").await;
    let sent = elsewhere.api_requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path, "/v1/models");
}

#[tokio::test]
async fn the_providers_list_has_the_agreed_shape_and_gemini_connects_like_the_others() {
    let fake = FakeOpenAi::start().await;
    let bench = Bench::start(manager_for(&fake)).await;
    let dirs = bench.dirs();
    // A token an older version stored. It is still removed by `clear`.
    secrets::set(
        &dirs,
        "ANTHROPIC_AUTH_TOKEN",
        Some("old-subscription-token-123456"),
    )
    .unwrap();

    let (code, text) = bench.get("/api/providers").await;
    assert_eq!(code, StatusCode::OK);
    let body: Value = serde_json::from_str(&text).unwrap();
    let providers = body["providers"].as_array().unwrap();
    let shape: Vec<(&str, &str, &str)> = providers
        .iter()
        .map(|p| {
            (
                p["id"].as_str().unwrap(),
                p["name"].as_str().unwrap(),
                p["method"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![
            ("anthropic", "Claude", "api_key"),
            ("claude-agent", "Claude plan", "claude_cli"),
            ("chatgpt", "ChatGPT plan", "sign_in"),
            ("openai", "OpenAI API", "api_key"),
            ("deepseek", "DeepSeek", "api_key"),
            ("openrouter", "OpenRouter", "api_key"),
            ("gemini", "Gemini", "api_key"),
            ("gemini-agent", "Gemini plan", "gemini_cli"),
            ("local", "Local server", "endpoint"),
        ]
    );
    for provider in providers {
        let keys: Vec<&str> = provider
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "id",
                "name",
                "method",
                "connected",
                "auth_mode",
                "masked",
                "account",
                "base_url"
            ]
        );
        assert!(matches!(
            provider["auth_mode"].as_str().unwrap(),
            "api_key"
                | "claude_agent"
                | "gemini_agent"
                | "chatgpt"
                | "endpoint"
                | "default"
                | "none"
        ));
    }
    let catalog: Vec<&str> = body["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|model| model["provider"] == "anthropic")
        .map(|model| model["model"].as_str().unwrap())
        .collect();
    assert_eq!(
        catalog,
        vec![
            "claude-opus-5-6",
            "claude-sonnet-5-6",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5"
        ]
    );
    assert!(
        body["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|model| model["provider"] == "gemini")
    );

    // Gemini takes a key like the others.
    let (code, text) = bench
        .post(
            "/api/providers/connect",
            r#"{"provider":"gemini","token":"gemini-key-abcdefghijklmnop"}"#,
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{text}");
    assert!(!text.contains("gemini-key-abcdefghijklmnop"));
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["providers"][6]["id"], "gemini");
    assert_eq!(body["providers"][6]["connected"], true);
    assert_eq!(body["providers"][6]["auth_mode"], "api_key");
    assert_eq!(
        secrets::load(&dirs)
            .get("GEMINI_API_KEY")
            .map(String::as_str),
        Some("gemini-key-abcdefghijklmnop")
    );
    // Gemini may lead and may run sub-agents.
    let (code, _) = bench
            .post(
                "/api/orchestrator/models",
                r#"{"provider":"gemini","model":"gemini-2.5-pro","subagent_provider":"chatgpt","subagent_model":"gpt-6.1-sol"}"#,
            )
            .await;
    assert_eq!(code, StatusCode::OK);

    // A pasted token is always stored as the API key; there is no subscription mode.
    let (code, _) = bench
            .post(
                "/api/providers/connect",
                r#"{"provider":"anthropic","auth_mode":"subscription","token":"sk-ant-pasted-0123456789"}"#,
            )
            .await;
    assert_eq!(code, StatusCode::OK);
    let stored = secrets::load(&dirs);
    assert_eq!(
        stored.get("ANTHROPIC_API_KEY").map(String::as_str),
        Some("sk-ant-pasted-0123456789")
    );
    assert_eq!(
        stored.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
        Some("old-subscription-token-123456")
    );

    // Clearing removes the key and the old token, and clearing Gemini removes its key.
    for provider in ["anthropic", "gemini"] {
        let (code, _) = bench
            .post(
                "/api/providers/connect",
                &format!(r#"{{"provider":"{provider}","clear":true}}"#),
            )
            .await;
        assert_eq!(code, StatusCode::OK);
    }
    let stored = secrets::load(&dirs);
    for name in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "GEMINI_API_KEY",
    ] {
        assert!(!stored.contains_key(name), "{name} is still stored");
    }

    // ChatGPT takes no key and no address.
    let (code, text) = bench
        .post(
            "/api/providers/connect",
            r#"{"provider":"chatgpt","token":"sk-not-a-plan"}"#,
        )
        .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{text}");
    let (code, _) = bench
        .post(
            "/api/providers/connect",
            r#"{"provider":"chatgpt","base_url":"https://evil.example"}"#,
        )
        .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert!(!bench.auth_file().exists());
}
