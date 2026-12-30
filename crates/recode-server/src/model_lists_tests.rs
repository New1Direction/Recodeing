//! The models of the connected accounts stay current by themselves. The accounts are the fake
//! `claude` and a server on this machine; nothing reaches another host or a real home.

use super::*;
use crate::chatgpt_api::ChatGptManager;
use crate::claude_agent_api::ClaudeAgentManager;
use crate::session_socket::ready_now;
use crate::tests::{serve_test_state, temp_dirs, test_state};
use axum::Router;
use axum::routing::{MethodRouter, get};
use recode_core::paths::Dirs;
use recode_llm::chatgpt::testkit::{FakeOpenAi, follow_authorize};
use recode_llm::chatgpt::{AuthRecord, AuthStore, Endpoints, TokenSet};
use recode_llm::claude_agent::testkit::{FakeClaude, FakeScenario};
use recode_llm::claude_agent::{ClaudeAgentConfig, ClaudeAgentState, StateStore, probe};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

/// What `wait` brings. A broken rule fails the test then, instead of keeping it waiting.
async fn soon<T>(missing: &str, wait: impl Future<Output = T>) -> T {
    let waited = tokio::time::timeout(Duration::from_secs(10), wait).await;
    waited.expect(missing)
}

/// A live dashboard with a home of its own.
struct Bench {
    home: TempDir,
    state: Shared,
}

impl Bench {
    fn new() -> Self {
        let home = TempDir::new().unwrap();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let mut state = Arc::try_unwrap(test_state("live", None)).ok().unwrap();
        state.dirs_override = Some(temp_dirs(&home.path().join("recode-home")));
        state.config.project = project.clone();
        state.project_dir = std::sync::RwLock::new(project);
        state.model_lists = ModelLists::for_mode("live");
        Self { home, state }
    }

    fn dirs(&self) -> Dirs {
        temp_dirs(&self.home.path().join("recode-home"))
    }

    /// A Claude plan as it was connected on 1 December, and a `claude` that was updated since.
    async fn with_the_plan_of_december() -> (Self, FakeClaude) {
        let mut bench = Self::new();
        let old = FakeClaude::new(FakeScenario::default());
        let config = ClaudeAgentConfig {
            executable: Some(old.path().to_path_buf()),
            ..ClaudeAgentConfig::default()
        };
        let said = probe(&config).await.unwrap();
        let state = ClaudeAgentState {
            enabled: true,
            version: said.version,
            account: said.account,
            models: said.models,
            ..ClaudeAgentState::default()
        };
        StateStore::new(bench.dirs().claude_agent_state_file())
            .save(&state)
            .unwrap();
        let updated = FakeClaude::new(FakeScenario::updated());
        let manager = ClaudeAgentManager::with_executable(updated.path().to_path_buf());
        bench.state.claude_agent = Arc::new(manager);
        (bench, updated)
    }

    async fn serve(self) -> Page {
        let (state, base, server) = serve_test_state(self.state).await;
        Page {
            state,
            base,
            token: "secret".into(),
            server,
            _home: self.home,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
        }
    }
}

/// The page of such a dashboard.
struct Page {
    state: Arc<Shared>,
    base: String,
    token: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
    _home: TempDir,
}

impl Drop for Page {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Page {
    async fn providers(&self) -> Value {
        let ask = self.client.get(format!("{}/api/providers", self.base));
        let answer = ask.bearer_auth(&self.token).send().await.unwrap();
        answer.json().await.unwrap()
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let ask = self.client.post(format!("{}{path}", self.base));
        let ask = ask.header("Origin", &self.base).bearer_auth(&self.token);
        let answer = ask.body(body.to_string()).send().await.unwrap();
        (answer.status(), answer.json().await.unwrap())
    }

    /// Waits until every account that is to be asked is asked, or waits for its turn.
    async fn until_looked_up(&self) {
        let lists = &self.state.model_lists;
        let mut ended = lists.ended.subscribe();
        let looked_up = async {
            while lists.asks().starting > 0 {
                ended.changed().await.unwrap();
            }
        };
        soon("the accounts were not looked up", looked_up).await;
    }

    /// The providers when no ask is running any more.
    async fn settled(&self) -> Value {
        for _ in 0..400 {
            let providers = self.providers().await;
            let asking = |provider: &Value| provider["list"]["asking"] == true;
            if !providers["providers"]
                .as_array()
                .unwrap()
                .iter()
                .any(asking)
            {
                return providers;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the ask did not end");
    }
}

fn labels(providers: &Value, id: &str) -> Vec<String> {
    let models = providers["models"].as_array().unwrap().iter();
    let of_this = models.filter(|model| model["provider"] == id);
    of_this
        .map(|model| model["label"].as_str().unwrap().to_owned())
        .collect()
}

fn list<'a>(providers: &'a Value, id: &str) -> &'a Value {
    let all = providers["providers"].as_array().unwrap();
    &all.iter().find(|provider| provider["id"] == id).unwrap()["list"]
}

/// A provider that lists `models` with a status of `code`, and how often it was asked.
async fn provider(code: StatusCode, models: Value) -> (String, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    let answer = move || {
        count.fetch_add(1, Ordering::SeqCst);
        std::future::ready((code, models.to_string()))
    };
    (serve_models(get(answer)).await, asked)
}

/// The address of a server on this machine that has a list of models and nothing else.
async fn serve_models(list: MethodRouter) -> String {
    let app = Router::new().route("/v1/models", list);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    address
}

/// A provider that holds its list back.
struct Held {
    address: String,
    /// Whether it was asked.
    asked: watch::Receiver<bool>,
    /// Lets it answer.
    release: watch::Sender<bool>,
}

impl Held {
    async fn with(models: Value) -> Self {
        let (was_asked, asked) = watch::channel(false);
        let (release, held) = watch::channel(false);
        let was_asked = Arc::new(was_asked);
        let answer = move || {
            let (was_asked, mut held) = (Arc::clone(&was_asked), held.clone());
            let models = models.to_string();
            async move {
                was_asked.send_replace(true);
                let _ = held.wait_for(|open| *open).await;
                models
            }
        };
        Self {
            address: serve_models(get(answer)).await,
            asked,
            release,
        }
    }

    async fn until_asked(&mut self) {
        let asked = self.asked.wait_for(|asked| *asked);
        soon("it was not asked", asked).await.unwrap();
    }
}

/// Stores a ChatGPT sign-in that is good for another hour.
fn sign_in_to_chatgpt(dirs: &Dirs) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let tokens = TokenSet {
        access_token: "access-for-tests".into(),
        refresh_token: "refresh-for-tests".into(),
        scope: "openid offline_access chatgpt.tokens.use.direct".into(),
        subject: "user-1".into(),
        email: None,
        expires_at: now.as_secs() + 3600,
        earliest_refresh_at: None,
        saved_at: now.as_secs(),
    };
    let record = AuthRecord {
        format: String::new(),
        host_id: Some("urn:uuid:00000000-0000-4000-8000-000000000000".into()),
        client_id: Some("oaiapp_test".into()),
        tokens: Some(tokens),
    };
    let store = AuthStore::new(dirs.chatgpt_auth_file());
    store.save(&record).unwrap();
}

#[tokio::test]
async fn a_plan_that_was_connected_long_ago_lists_the_models_of_now() {
    let (bench, claude) = Bench::with_the_plan_of_december().await;
    let page = bench.serve().await;
    // The first answer does not wait: it has what was saved, and says that an ask is running.
    let first = page.providers().await;
    assert_eq!(first["providers"][1]["id"], "claude-agent");
    assert_eq!(list(&first, "claude-agent")["asking"], true);
    let now = page.settled().await;
    for name in ["Opus 5.6", "Sonnet 5.6", "Fable 5.2"] {
        assert!(
            labels(&now, "claude-agent").contains(&name.to_owned()),
            "{now}"
        );
    }
    let status = list(&now, "claude-agent");
    assert!(
        status["asked_at"]
            .as_u64()
            .is_some_and(|at| at > 1_700_000_000)
    );
    assert_eq!(status["answered_at"], status["asked_at"]);
    assert_eq!(status["problem"], Value::Null);
    // Ten minutes have not gone by, so the page's next questions ask nobody.
    page.providers().await;
    page.settled().await;
    assert_eq!(claude.recorded_runs().len(), 1);
    // Then the next one asks again, by the clock on the wall: the computer may have slept.
    let long_ago = SystemTime::now() - Duration::from_secs(11 * 60);
    page.state.model_lists.asks().last_round = Some(long_ago);
    assert_eq!(
        list(&page.providers().await, "claude-agent")["asking"],
        true
    );
    page.settled().await;
    assert_eq!(claude.recorded_runs().len(), 2);
}

/// What an answer says about an ask belongs to the models beside it. An ask that ends while the answer is
/// put together is told as running, so the page reads again. Told as ended, the old models would stay.
#[tokio::test]
async fn an_ask_that_ends_during_an_answer_is_told_as_running() {
    let (mut bench, _claude) = Bench::with_the_plan_of_december().await;
    // ChatGPT's own list is read after the saved ones. This one is held until Claude has answered.
    let mut slow = Held::with(json!({ "models": [] })).await;
    sign_in_to_chatgpt(&bench.dirs());
    let endpoints = Endpoints::at(&slow.address, &slow.address);
    bench.state.chatgpt = Arc::new(ChatGptManager::with(endpoints, 0, Duration::from_secs(5)));
    let state = Arc::new(bench.state);

    assert!(state.model_lists.begin(Choice::ClaudeAgent, false));
    let page = Arc::clone(&state);
    let answer =
        tokio::spawn(async move { providers_response(&page, &HeaderMap::new(), None).await });
    slow.until_asked().await;
    assert!(!state.model_lists.end(Choice::ClaudeAgent, Ok(())));
    slow.release.send_replace(true);

    let body = answer.await.unwrap().into_body();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let told: Value = serde_json::from_slice(&body).unwrap();
    assert!(labels(&told, "claude-agent").contains(&"Opus 5.5".into()));
    assert_eq!(list(&told, "claude-agent")["asking"], true, "{told}");
}

#[tokio::test]
async fn the_model_in_use_keeps_its_name_and_has_one_row() {
    let (bench, _claude) = Bench::with_the_plan_of_december().await;
    let chats = bench.state.live_manager.as_ref().unwrap();
    let fable = "claude-fable-5-2";
    chats
        .open_take_for_test("claude-agent", fable, "take-1")
        .await;
    let page = bench.serve().await;
    page.providers().await;
    let now = page.settled().await;
    let fable: Vec<&Value> = now["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|model| model["label"] == "Fable 5.2")
        .collect();
    assert_eq!(fable.len(), 1, "{now}");
    assert_eq!(fable[0]["model"], "claude-fable-5-2");
    assert_eq!(now["orchestrator_model"], "claude-fable-5-2");
    let first = &now["available_models"][0];
    assert_eq!(
        (&first["model"], &first["label"]),
        (&json!("claude-fable-5-2"), &json!("Fable 5.2"))
    );
    let others = now["available_models"].as_array().unwrap().iter().skip(1);
    assert_eq!(
        others.filter(|model| model["label"] == "Fable 5.2").count(),
        0
    );
}

/// A key that is saved is asked with at once, and `POST /api/models/refresh` waits for the answer.
#[tokio::test]
async fn a_new_key_and_the_refresh_button_ask_at_once() {
    let (address, asked) = provider(
        StatusCode::OK,
        json!({ "data": [{ "id": "deepseek-v9", "created": 1_900_000_000 }] }),
    )
    .await;
    let page = Bench::new().serve().await;
    page.settled().await;
    assert!(!labels(&page.providers().await, "deepseek").contains(&"deepseek-v9".into()));
    let key = json!({ "provider": "deepseek", "token": "sk-test", "base_url": address });
    let (code, connected) = page.post("/api/providers/connect", key).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(list(&connected, "deepseek")["asking"], true);
    let now = page.settled().await;
    assert!(
        labels(&now, "deepseek").contains(&"deepseek-v9".into()),
        "{now}"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    let (code, refreshed) = page.post("/api/models/refresh", json!({})).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    assert_eq!(list(&refreshed, "deepseek")["asking"], false);

    let (_, gone) = page
        .post(
            "/api/providers/connect",
            json!({ "provider": "deepseek", "clear": true }),
        )
        .await;
    assert!(
        !labels(&gone, "deepseek").contains(&"deepseek-v9".into()),
        "{gone}"
    );
}

/// A wrong address can take long to fail. The right one, saved meanwhile, is asked too, and the page is not
/// told about the wrong one any more.
#[tokio::test]
async fn a_key_that_is_saved_during_an_ask_is_asked_as_well() {
    for disconnect_first in [false, true] {
        let mut wrong = Held::with(json!("not a list")).await;
        let (right, asked) =
            provider(StatusCode::OK, json!({ "data": [{ "id": "deepseek-v9" }] })).await;
        let page = Bench::new().serve().await;
        page.settled().await;
        let key = |address: &str| json!({ "provider": "deepseek", "token": "sk-test", "base_url": address });
        page.post("/api/providers/connect", key(&wrong.address))
            .await;
        wrong.until_asked().await;
        if disconnect_first {
            let clear = json!({ "provider": "deepseek", "clear": true });
            page.post("/api/providers/connect", clear).await;
        }
        page.post("/api/providers/connect", key(&right)).await;
        page.until_looked_up().await;
        wrong.release.send_replace(true);
        let now = page.settled().await;
        assert!(
            labels(&now, "deepseek").contains(&"deepseek-v9".into()),
            "disconnect first: {disconnect_first}. {now}"
        );
        assert_eq!(list(&now, "deepseek")["problem"], Value::Null);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }
}

/// A finished sign-in asks that account at once: the list of the one before it does not stay.
#[tokio::test]
async fn a_new_chatgpt_sign_in_asks_for_its_models() {
    let fake = FakeOpenAi::start().await;
    let mut bench = Bench::new();
    // The lists are kept by address, and the settings say where this one is.
    let address = fake.endpoints().api_base_url;
    let there = json!({ "kind": "openai-responses", "base_url": address });
    let settings = json!({ "routing": { "connections": { "chatgpt": there } } });
    let file = bench.dirs().settings_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, settings.to_string()).unwrap();
    save_chatgpt_plan(
        &bench.dirs(),
        &address,
        [("gpt-old", "Of the other account")],
    )
    .unwrap();
    let manager = ChatGptManager::with(fake.endpoints(), 0, Duration::from_secs(10));
    bench.state.chatgpt = Arc::new(manager);
    let page = bench.serve().await;
    page.settled().await;

    let (code, started) = page.post("/api/providers/chatgpt/start", json!({})).await;
    assert_eq!(code, StatusCode::OK, "{started}");
    let callback = follow_authorize(started["authorize_url"].as_str().unwrap()).await;
    page.client.get(&callback).send().await.unwrap();
    // As the page does it: it asks how the sign-in goes, and reads the providers when it is over.
    let connected = async {
        let url = format!("{}/api/providers/chatgpt/status", page.base);
        loop {
            let ask = page.client.get(&url).bearer_auth(&page.token);
            let status: Value = ask.send().await.unwrap().json().await.unwrap();
            if status["state"] == "connected" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    soon("the sign-in did not end", connected).await;
    let now = page.settled().await;
    let models = now["models"].as_array().unwrap().iter();
    let ids: Vec<&Value> = models
        .filter(|model| model["provider"] == "chatgpt")
        .map(|model| &model["model"])
        .collect();
    assert_eq!(ids, ["gpt-6.2-sol", "gpt-6.1-sol"], "{now}");
}

#[tokio::test]
async fn a_failed_ask_keeps_the_list_and_tells_the_page_why() {
    let (good, _) = provider(StatusCode::OK, json!({ "data": [{ "id": "deepseek-v9" }] })).await;
    let page = Bench::new().serve().await;
    let key = |address: &str| json!({ "provider": "deepseek", "token": "sk-SECRET", "base_url": address });
    page.post("/api/providers/connect", key(&good)).await;
    let before = page.settled().await;
    assert!(labels(&before, "deepseek").contains(&"deepseek-v9".into()));

    let echo = json!({ "error": { "message": "bad key sk-SECRET" } });
    let (bad, _) = provider(StatusCode::UNAUTHORIZED, echo).await;
    page.post("/api/providers/connect", key(&bad)).await;
    let after = page.settled().await;
    let status = list(&after, "deepseek");
    assert_eq!(status["problem"]["code"], "auth_failed", "{after}");
    assert!(!after.to_string().contains("SECRET"), "{after}");
    // That list came from another address, so it is not shown for this one; the known rows are.
    assert!(!labels(&after, "deepseek").contains(&"deepseek-v9".into()));
    assert!(!labels(&after, "deepseek").is_empty());
}

#[tokio::test]
async fn only_the_page_of_a_live_dashboard_can_ask() {
    let (mut bench, claude) = Bench::with_the_plan_of_december().await;
    bench.state.model_lists = ModelLists::for_mode("demo");
    let page = bench.serve().await;
    let (code, answer) = page.post("/api/models/refresh", json!({})).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(list(&answer, "claude-agent")["asking"], false);
    page.settled().await;
    assert!(
        claude.recorded_runs().is_empty(),
        "a demonstration started a program"
    );

    let url = format!("{}/api/models/refresh", page.base);
    let without_origin = page.client.post(&url).bearer_auth(&page.token).send();
    assert_eq!(
        without_origin.await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let without_token = page.client.post(&url).header("Origin", &page.base).send();
    assert_eq!(without_token.await.unwrap().status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn one_account_is_asked_by_one_question_at_a_time() {
    let lists = ModelLists::for_mode("live");
    assert!(lists.begin(Choice::Openai, false));
    assert!(!lists.begin(Choice::Openai, false), "a second question");
    assert!(lists.begin(Choice::Gemini, false));
    let waiting = tokio::time::timeout(Duration::from_millis(50), lists.all_ended());
    assert!(waiting.await.is_err(), "it did not wait");
    let refused = Problem {
        code: "auth_failed",
        message: "no".into(),
    };
    assert!(!lists.end(Choice::Openai, Err(refused.clone())));
    let status = lists.now().status("openai");
    assert_eq!((status.problem, status.answered_at), (Some(refused), None));
    assert!(status.asked_at.is_some());
    assert!(lists.begin(Choice::Openai, true), "it can be asked again");
    assert!(
        !lists.end(Choice::Openai, Ok(())),
        "nothing changed during it"
    );
    assert_eq!(lists.now().status("openai").problem, None);
    assert!(!lists.end(Choice::Gemini, Ok(())));
    soon("an ask did not end", lists.all_ended()).await;
}

/// The answer to a question about an account that is gone, or has another key, tells nothing.
#[tokio::test]
async fn a_changed_account_is_told_as_running_until_it_was_asked_itself() {
    let refused = || {
        Err(Problem {
            code: "auth_failed",
            message: "of the account before".into(),
        })
    };
    let change: [fn(&ModelLists); 2] = [
        |lists| assert!(!lists.begin(Choice::Openai, true)),
        |lists| lists.forget(Choice::Openai),
    ];
    for change in change {
        let lists = ModelLists::for_mode("live");
        assert!(lists.begin(Choice::Openai, false));
        change(&lists);
        assert!(lists.now().status("openai").asking);
        assert!(lists.end(Choice::Openai, refused()), "it is asked again");
        let status = lists.now().status("openai");
        assert_eq!((status.problem, status.asked_at), (None, None));
        assert!(
            status.asking,
            "until the next question it is told as running"
        );
        let waiting = tokio::time::timeout(Duration::from_millis(50), lists.all_ended());
        assert!(
            waiting.await.is_err(),
            "it did not wait for the next question"
        );
    }
    // One that is not asked is forgotten at once.
    let lists = ModelLists::for_mode("live");
    lists.was_answered(Choice::Openai);
    assert!(lists.now().status("openai").answered_at.is_some());
    lists.forget(Choice::Openai);
    assert_eq!(lists.now().status("openai"), ListStatus::default());
    soon("an ask did not end", lists.all_ended()).await;
}

/// The first event of a page that connects later has the models of now, not those of the start.
#[tokio::test]
async fn the_first_event_has_the_models_of_now() {
    let (bench, _claude) = Bench::with_the_plan_of_december().await;
    let state = Arc::new(bench.state);
    let names = || ready_now(&state, None, None, None, None)["available_models"].to_string();
    assert!(names().contains("Opus 5.5") && !names().contains("Opus 5.6"));
    start(&state, Who::Everyone);
    soon("the ask did not end", state.model_lists.all_ended()).await;
    assert!(names().contains("Opus 5.6"), "{}", names());
    // A chat whose model was chosen by an older name shows it by that name, first and once.
    let of_the_chat = ready_now(
        &state,
        Some("claude-agent"),
        Some("claude-fable-5-2"),
        None,
        None,
    );
    let models = of_the_chat["available_models"].as_array().unwrap();
    let first =
        json!({ "provider": "claude-agent", "model": "claude-fable-5-2", "label": "Fable 5.2" });
    assert_eq!(models[0], first);
    assert!(!models.iter().any(|model| model["model"] == "fable"));
}
