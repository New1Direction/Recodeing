use crate::tests::{spawn_test_server, temp_dirs, test_state};
use recode_core::{Gain, ModelRef, TakeId};
use recode_store::{NewTake, Store, TakeKind};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const ANSWER: &str = "The parser lives in src/parse.rs.";
const ORACLE_SYSTEM: &str = "You are Recodeing's read-only Oracle architect. Answer strictly from the provided workspace snippets concisely.";
const LIBRARIAN_SYSTEM: &str =
    "You are Recodeing's read-only Librarian. Summarize the indexed code matches concisely.";

/// When the stand-in model sends its answer.
#[derive(Clone)]
enum Answers {
    /// After a fixed wait.
    After(std::time::Duration),
    /// Only while the gate has a permit. A test that holds the permit holds every answer, so
    /// it can count what is in flight without racing a timer.
    WhenOpen(Arc<tokio::sync::Semaphore>),
}

/// A chat-completions server on loopback. Every request gets [`ANSWER`], 11 tokens in and 4
/// out, when `answers` says; every request body is kept.
async fn fake_model(answers: Answers) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let kept = bodies.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut raw = Vec::new();
            let mut chunk = [0_u8; 8192];
            let body = loop {
                let read = socket.read(&mut chunk).await.unwrap();
                raw.extend_from_slice(&chunk[..read]);
                let text = String::from_utf8_lossy(&raw).to_string();
                let Some(end) = text.find("\r\n\r\n") else {
                    continue;
                };
                let length = text[..end]
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                if raw.len() >= end + 4 + length {
                    break raw[end + 4..end + 4 + length].to_vec();
                }
            };
            kept.lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap());
            match &answers {
                Answers::After(delay) => tokio::time::sleep(*delay).await,
                Answers::WhenOpen(gate) => drop(gate.acquire().await.unwrap()),
            }
            let stream = format!(
                "data: {{\"model\":\"m\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"{ANSWER}\"}},\"finish_reason\":\"stop\"}}]}}\n\n\
                 data: {{\"model\":\"m\",\"choices\":[],\"usage\":{{\"prompt_tokens\":11,\"completion_tokens\":4}}}}\n\n\
                 data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{stream}",
                stream.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.shutdown().await.ok();
        }
    });
    (format!("http://{address}/v1"), bodies)
}

struct Dashboard {
    base: String,
    token: String,
    db: PathBuf,
    take: TakeId,
    bodies: Arc<Mutex<Vec<Value>>>,
    settings_file: PathBuf,
    settings: Value,
    _temp: tempfile::TempDir,
}

/// A live dashboard whose session uses the `local` connection, model `m`, priced at one
/// micro-dollar a token. `open` says whether a conversation is open.
async fn dashboard(ceiling: Option<u64>, open: bool) -> Dashboard {
    dashboard_with(ceiling, open, json!({}), std::time::Duration::ZERO).await
}

/// [`dashboard`] with more `limits` settings, and a model that answers after `delay`.
async fn dashboard_with(
    ceiling: Option<u64>,
    open: bool,
    limits: Value,
    delay: std::time::Duration,
) -> Dashboard {
    dashboard_answering(ceiling, open, limits, Answers::After(delay)).await
}

/// [`dashboard`] with more `limits` settings, and a model that answers when `answers` says.
async fn dashboard_answering(
    ceiling: Option<u64>,
    open: bool,
    limits: Value,
    answers: Answers,
) -> Dashboard {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let project = root.join("project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/parse.rs"), "pub fn parse_line() {}\n").unwrap();
    let (model_url, bodies) = fake_model(answers).await;
    let dirs = temp_dirs(&root.join("recode-home"));
    std::fs::create_dir_all(&dirs.config).unwrap();
    let mut settings = json!({ "routing": { "connections": { "local": {
        "kind": "openai-chat",
        "base_url": model_url,
        "price": { "input": 1_000_000, "output": 1_000_000 }
    } } } });
    settings["limits"] = limits;
    if let Some(limit) = ceiling {
        settings["limits"]["max_cost_micro_usd"] = json!(limit);
    }
    let settings_file = dirs.settings_file();
    std::fs::write(&settings_file, settings.to_string()).unwrap();
    let db = root.join("recode.db");
    let folder = project.to_string_lossy().to_string();
    let take = Store::open(&db)
        .unwrap()
        .create_take(&NewTake::new(
            folder.clone(),
            folder,
            Gain::Warm,
            ModelRef::new("local", "m"),
        ))
        .unwrap()
        .id;
    let mut state =
        Arc::try_unwrap(test_state("live", Some(db.clone()))).unwrap_or_else(|_| panic!("unique"));
    state.config.project = project.clone();
    state.project_dir = std::sync::RwLock::new(project);
    state.dirs_override = Some(dirs);
    if open {
        let manager = state.live_manager.as_ref().unwrap();
        manager
            .open_take_for_test("local", "m", take.as_str())
            .await;
    }
    let (base, token, _server) = spawn_test_server(state).await;
    Dashboard {
        base,
        token,
        db,
        take,
        bodies,
        settings_file,
        settings,
        _temp: temp,
    }
}

impl Dashboard {
    async fn post(&self, path: &str, body: Value) -> Value {
        let response = reqwest::Client::new()
            .post(format!("{}{path}", self.base))
            .header("Origin", &self.base)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success(), "{}", response.status());
        response.json().await.unwrap()
    }

    fn asked(&self) -> Vec<Value> {
        self.bodies.lock().unwrap().clone()
    }

    fn store(&self) -> Store {
        Store::open(&self.db).unwrap()
    }

    /// Set the spend ceiling in the settings file, which every ask reads again.
    fn set_ceiling(&self, limit: u64) {
        let mut settings = self.settings.clone();
        settings["limits"]["max_cost_micro_usd"] = json!(limit);
        std::fs::write(&self.settings_file, settings.to_string()).unwrap();
    }
}

/// The most the request the fake model received as `body` could cost on the dashboard's
/// model: what was claimed for it.
fn worst_case(body: &Value) -> u64 {
    let text = |role: &str| {
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == role)
            .and_then(|message| message["content"].as_str())
            .unwrap()
            .to_string()
    };
    let mut request = recode_core::ModelRequest::simple(
        "m",
        recode_core::Channel::Main,
        text("system"),
        vec![recode_core::Message::user(text("user"))],
    );
    request.max_output_tokens = super::ANSWER_TOKENS;
    let price = recode_core::model::Price {
        input: 1_000_000,
        output: 1_000_000,
        cache_read: 1_000_000,
        cache_write: 1_000_000,
    };
    let caps = recode_core::ModelCaps {
        price: Some(price),
        ..recode_core::ModelCaps::default()
    };
    recode_llm::worst_case::worst_case_cost_micro_usd("m", &caps, &request).unwrap()
}

#[tokio::test]
async fn the_oracle_asks_the_session_model_and_counts_it_in_the_open_conversation() {
    let dashboard = dashboard(None, true).await;

    let reply = dashboard
        .post(
            "/api/agents/oracle",
            json!({ "question": "Where is the parser?" }),
        )
        .await;

    assert_eq!(reply["engine"], "llm", "{reply}");
    assert_eq!(reply["model"], "m");
    assert_eq!(reply["synthesis"], ANSWER);
    let asked = dashboard.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["model"], "m");
    assert_eq!(
        asked[0]["max_tokens"], 600,
        "the output cap the Oracle always had"
    );
    let sent = asked[0].to_string();
    assert!(
        sent.contains(ORACLE_SYSTEM),
        "the system prompt is unchanged: {sent}"
    );
    assert!(sent.contains("Question: Where is the parser?"), "{sent}");
    let store = dashboard.store();
    let children = store.children(&dashboard.take).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].kind, TakeKind::Overdub);
    assert_eq!(children[0].title.as_deref(), Some("Oracle"));
    let counted = store.overdub_totals(&dashboard.take).unwrap();
    assert_eq!(counted.known_cost_micro_usd, Some(15), "11 in and 4 out");
    assert_eq!(counted.usage.input, Some(11));
    assert_eq!(
        store
            .take(&dashboard.take)
            .unwrap()
            .totals
            .known_cost_micro_usd,
        None
    );
}

#[tokio::test]
async fn the_librarian_asks_the_session_model_and_counts_it_in_the_open_conversation() {
    let dashboard = dashboard(None, true).await;

    let reply = dashboard
        .post("/api/agents/librarian", json!({ "query": "parse_line" }))
        .await;

    assert_eq!(reply["engine"], "llm", "{reply}");
    assert_eq!(reply["synthesis"], ANSWER);
    let asked = dashboard.asked();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].to_string().contains(LIBRARIAN_SYSTEM));
    let store = dashboard.store();
    let children = store.children(&dashboard.take).unwrap();
    assert_eq!(children[0].title.as_deref(), Some("Librarian"));
    assert_eq!(
        store
            .overdub_totals(&dashboard.take)
            .unwrap()
            .known_cost_micro_usd,
        Some(15)
    );
}

#[tokio::test]
async fn no_model_is_asked_when_its_worst_case_does_not_fit_under_the_spend_ceiling() {
    let dashboard = dashboard(None, true).await;
    let ask = || dashboard.post("/api/agents/oracle", json!({ "question": "parser?" }));
    assert_eq!(ask().await["engine"], "llm");
    let worst = worst_case(&dashboard.asked()[0]);

    // 15 spent: a ceiling of 15 plus one worst case lets one more ask through, and then no
    // more, though only 30 has been spent.
    dashboard.set_ceiling(15 + worst);
    assert_eq!(ask().await["engine"], "llm");
    let refused = ask().await;

    assert_eq!(refused["engine"], "local", "{refused}");
    assert_eq!(refused["model_error"]["code"], "spend_limit");
    assert!(
        refused["summary"]
            .as_str()
            .unwrap()
            .contains("spend ceiling"),
        "the refusal is shown, not dropped: {refused}"
    );
    assert_eq!(dashboard.asked().len(), 2);
}

#[tokio::test]
async fn no_model_is_asked_while_the_settings_file_cannot_be_read() {
    let dashboard = dashboard(Some(1_000_000), true).await;
    let whole = dashboard.settings.to_string();
    std::fs::write(&dashboard.settings_file, &whole[..whole.len() - 1]).unwrap();

    let refused = dashboard
        .post("/api/agents/oracle", json!({ "question": "parser?" }))
        .await;

    assert_eq!(refused["engine"], "local", "{refused}");
    assert_eq!(refused["model_error"]["code"], "invalid_settings");
    assert_eq!(dashboard.asked().len(), 0);
}

#[tokio::test]
async fn fifty_asks_at_once_send_only_the_requests_whose_worst_cases_fit() {
    use futures_util::StreamExt;
    let gate = Arc::new(tokio::sync::Semaphore::new(1));
    let answers = Answers::WhenOpen(gate.clone());
    let dashboard = dashboard_answering(None, true, json!({}), answers).await;
    let question = json!({ "question": "parser?" });
    assert_eq!(
        dashboard.post("/api/agents/oracle", question.clone()).await["engine"],
        "llm"
    );
    let worst = worst_case(&dashboard.asked()[0]);
    // 15 spent, and room for five worst cases but not six.
    dashboard.set_ceiling(15 + 6 * worst - 1);

    // The model holds every answer while the test holds the permit, so each request that was
    // sent keeps its claim. A refusal needs no model and comes back at once: with room for
    // five, 45 of the 50 come back while the model is held, however slow the machine is.
    let held = gate.acquire().await.unwrap();
    let mut asks: futures_util::stream::FuturesUnordered<_> = (0..50)
        .map(|_| dashboard.post("/api/agents/oracle", question.clone()))
        .collect();
    let mut replies = Vec::new();
    while replies.len() < 45 {
        let reply = tokio::time::timeout(std::time::Duration::from_secs(60), asks.next())
            .await
            .unwrap_or_else(|_| panic!("only {} asks came back while held", replies.len()));
        replies.push(reply.unwrap());
    }
    assert!(
        replies.iter().all(|reply| reply["engine"] != "llm"),
        "an answer arrived while the model was held: {replies:?}"
    );
    drop(held);
    while let Some(reply) = asks.next().await {
        replies.push(reply);
    }

    let answered = replies
        .iter()
        .filter(|reply| reply["engine"] == "llm")
        .count();
    assert_eq!(answered, 5, "{replies:?}");
    assert!(
        replies
            .iter()
            .filter(|reply| reply["engine"] != "llm")
            .all(|reply| reply["model_error"]["code"] == "spend_limit"),
        "{replies:?}"
    );
    let asked = dashboard.asked();
    assert_eq!(asked.len(), 6);
    assert!(asked.iter().all(|body| worst_case(body) == worst));
    let store = dashboard.store();
    let spend = store.ceiling_spend(&dashboard.take).unwrap();
    assert_eq!(spend.spent_micro_usd, Some(6 * 15));
    assert_eq!(spend.claimed_micro_usd, 0);
}

#[tokio::test]
async fn an_ask_waits_while_the_session_has_claimed_the_room_and_is_counted_while_it_runs() {
    let dashboard = dashboard_with(
        Some(1_000_000),
        true,
        json!({}),
        std::time::Duration::from_millis(700),
    )
    .await;
    let session = dashboard.store();
    let held = session
        .claim_spend(&recode_store::SpendClaim {
            take: dashboard.take.clone(),
            ceiling_micro_usd: 1_000_000,
            worst_case_micro_usd: 999_900,
            journaled: true,
        })
        .unwrap()
        .unwrap();
    let ask = || dashboard.post("/api/agents/oracle", json!({ "question": "parser?" }));

    let refused = ask().await;
    assert_eq!(refused["model_error"]["code"], "spend_limit", "{refused}");
    assert!(dashboard.asked().is_empty());

    session.release_claim(held).unwrap();
    let running = tokio::spawn({
        let base = dashboard.base.clone();
        let token = dashboard.token.clone();
        async move {
            reqwest::Client::new()
                .post(format!("{base}/api/agents/oracle"))
                .header("Origin", &base)
                .bearer_auth(&token)
                .json(&json!({ "question": "parser?" }))
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    });
    let mut seen = 0;
    for _ in 0..100 {
        seen = session
            .ceiling_spend(&dashboard.take)
            .unwrap()
            .claimed_micro_usd;
        if seen > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(seen > 0, "the ask's worst case is claimed while it runs");
    assert_eq!(running.await.unwrap()["engine"], "llm");
    assert_eq!(seen, worst_case(&dashboard.asked()[0]));
    let spend = session.ceiling_spend(&dashboard.take).unwrap();
    assert_eq!(spend.claimed_micro_usd, 0);
    assert_eq!(spend.spent_micro_usd, Some(15));
}

#[tokio::test]
async fn a_model_that_does_not_answer_in_time_is_abandoned_and_its_cost_left_unknown() {
    let dashboard = dashboard_with(
        None,
        true,
        json!({ "dashboard_ask_timeout_ms": 300 }),
        std::time::Duration::from_secs(30),
    )
    .await;
    let started = std::time::Instant::now();

    let reply = dashboard
        .post("/api/agents/oracle", json!({ "question": "parser?" }))
        .await;

    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(reply["engine"], "local", "{reply}");
    assert_eq!(reply["model_error"]["code"], "timeout", "{reply}");
    assert!(
        reply["summary"].as_str().unwrap().contains("0.3 s"),
        "the limit is named: {reply}"
    );
    assert_eq!(dashboard.asked().len(), 1, "sent once, never again");
    let counted = dashboard.store().overdub_totals(&dashboard.take).unwrap();
    assert_eq!(
        counted.unpriced_calls, 1,
        "it may have been billed: unknown"
    );
}

#[test]
fn the_default_answer_limit_is_fifteen_seconds() {
    assert_eq!(
        recode_core::config::Limits::default().dashboard_ask_timeout_ms,
        15_000
    );
}

#[test]
fn a_small_ceiling_is_shown_to_the_micro_dollar() {
    use super::AskError;
    let small = AskError::SpendLimit { limit: 15 }.to_string();
    assert!(small.ends_with("of $0.000015"), "{small}");
    assert!(small.contains("could cost more than is left"), "{small}");
    let usual = AskError::SpendLimit { limit: 2_000_000 }.to_string();
    assert!(usual.ends_with("of $2.00"), "{usual}");
}

#[tokio::test]
async fn no_model_is_asked_without_an_open_conversation() {
    let dashboard = dashboard(None, false).await;

    let reply = dashboard
        .post("/api/agents/oracle", json!({ "question": "parser?" }))
        .await;

    assert_eq!(reply["engine"], "local");
    assert_eq!(reply["model_error"]["code"], "no_conversation");
    assert!(dashboard.asked().is_empty());
}
