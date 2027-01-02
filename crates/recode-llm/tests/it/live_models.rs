//! Each provider's own list of models, asked for at a server on this machine, and the menus made of
//! it. Nothing here reaches another host, a real home or a real key.

use crate::common::{Reply, TestServer};
use recode_core::config::{Connection, ConnectionKind, Settings};
use recode_core::paths::Dirs;
use recode_core::{Channel, Coded, Message, ModelRequest, Provider};
use recode_llm::claude_agent::testkit::{FakeClaude, FakeScenario};
use recode_llm::claude_agent::{ClaudeAgentConfig, ClaudeAgentState, StateStore, probe};
use recode_llm::connect::{Choice, Lookups, connect};
use recode_llm::live_models::{AskError, Menus, Question, Row, is_due, questions};
use recode_llm::plan_list::Refreshed;
use recode_llm::worst_case::worst_case_cost_micro_usd;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

const KEY: &str = "sk-test-SECRET-9f3a";

/// A person's folders and settings, with one connection that goes to `address`.
struct Person {
    home: tempfile::TempDir,
    settings: Settings,
}

impl Person {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
            settings: Settings::default(),
        }
    }

    fn with(connection: Choice, address: &str) -> Self {
        let mut person = Self::new();
        person.moved(connection, address);
        person
    }

    fn moved(&mut self, connection: Choice, address: &str) {
        let connections = &mut self.settings.routing.connections;
        connections.insert(
            connection.as_str().into(),
            Connection {
                kind: ConnectionKind::OpenaiChat,
                base_url: Some(address.into()),
                key_env: None,
                headers: BTreeMap::from([("x-team".into(), "blue".into())]),
                script: None,
                price: None,
            },
        );
    }

    fn dirs(&self) -> Dirs {
        let home = self.home.path().display().to_string();
        Dirs::resolve(|name| (name == "RECODE_HOME").then(|| home.clone())).unwrap()
    }

    fn look_up<T>(&self, keys: &[&str], then: impl FnOnce(&Lookups<'_>) -> T) -> T {
        let dirs = self.dirs();
        then(&Lookups {
            credential: &|name| keys.contains(&name).then(|| KEY.to_owned()),
            expand_headers: &|headers| Ok(headers.clone()),
            dirs: Some(&dirs),
            cwd: None,
            codex: || None,
            dashboard: false,
        })
    }

    fn question(&self, connection: Choice) -> Question {
        let keys = [key_of(connection)];
        self.look_up(&keys, |lookups| {
            Question::about(connection, &self.settings, lookups, &self.dirs())
        })
        .unwrap()
        .expect("the connection is set up")
    }

    async fn ask(&self, connection: Choice) -> Result<Refreshed, AskError> {
        self.question(connection).ask_and_save().await
    }

    fn rows(&self, connection: Choice, chosen: &[&str]) -> Vec<Row> {
        Menus::read(Some(&self.dirs()), &self.settings).rows(connection, chosen)
    }

    fn ids(&self, connection: Choice) -> Vec<String> {
        let rows = self.rows(connection, &[]).into_iter();
        rows.map(|row| row.model).collect()
    }

    /// The connection a run would use.
    fn provider(&self, connection: Choice) -> Arc<dyn Provider> {
        let keys = [key_of(connection)];
        self.look_up(&keys, |lookups| {
            connect(connection, &self.settings, lookups)
        })
        .unwrap()
    }
}

fn key_of(connection: Choice) -> &'static str {
    match connection {
        Choice::Anthropic => "ANTHROPIC_API_KEY",
        Choice::Openai => "OPENAI_API_KEY",
        Choice::Gemini => "GEMINI_API_KEY",
        Choice::Deepseek => "DEEPSEEK_API_KEY",
        Choice::Openrouter => "OPENROUTER_API_KEY",
        _ => "",
    }
}

fn ok(body: &Value) -> Reply {
    Reply::json(200, &body.to_string())
}

/// What each provider answers with, where it is asked, and with which header the key goes.
#[tokio::test]
async fn every_provider_is_asked_at_its_own_address_with_its_own_key() {
    let bearer = format!("Bearer {KEY}");
    let list = |model: &str| json!({ "data": [{ "id": model, "created": 1_900_000_000 }] });
    for (connection, path, header, value, answer, new) in [
        (
            Choice::Anthropic,
            "/v1/models?limit=1000",
            "x-api-key",
            KEY,
            json!({ "data": [{ "id": "claude-opus-7", "display_name": "Claude Opus 7" }] }),
            ("claude-opus-7", "Claude Opus 7"),
        ),
        (
            Choice::Openai,
            "/v1/models",
            "authorization",
            bearer.as_str(),
            list("gpt-8-sol"),
            ("gpt-8-sol", "gpt-8-sol"),
        ),
        (
            Choice::Gemini,
            "/v1beta/models?pageSize=1000",
            "x-goog-api-key",
            KEY,
            json!({ "models": [{ "name": "models/gemini-6-neon", "displayName": "Gemini 6 Neon",
                "supportedGenerationMethods": ["generateContent"] }] }),
            ("gemini-6-neon", "Gemini 6 Neon"),
        ),
        (
            Choice::Deepseek,
            "/v1/models",
            "authorization",
            bearer.as_str(),
            list("deepseek-v6"),
            ("deepseek-v6", "deepseek-v6"),
        ),
        (
            Choice::Openrouter,
            "/v1/models",
            "authorization",
            bearer.as_str(),
            json!({ "data": [{ "id": "z/new", "name": "Z: New", "created": 1_900_000_000,
                "supported_parameters": ["tools"] }] }),
            ("z/new", "Z: New"),
        ),
    ] {
        let name = connection.as_str();
        let server = TestServer::start(vec![ok(&answer)]).await;
        let person = Person::with(connection, &server.url());
        let before = person.ids(connection);
        assert_eq!(
            person.ask(connection).await.unwrap(),
            Refreshed::Changed,
            "{name}"
        );

        let asked = server.requests();
        assert_eq!(asked.len(), 1, "{name}");
        assert_eq!(
            (asked[0].method.as_str(), asked[0].path.as_str()),
            ("GET", path),
            "{name}"
        );
        assert_eq!(asked[0].header(header), Some(value), "{name}");
        assert_eq!(
            asked[0].header("x-team"),
            Some("blue"),
            "{name}: the person's own header"
        );
        assert_eq!(
            asked[0].header("anthropic-version").is_some(),
            connection == Choice::Anthropic,
        );

        // The known good ones stay first and in their order; the new one follows.
        let rows = person.rows(connection, &[]);
        let ids: Vec<_> = rows.iter().map(|row| row.model.clone()).collect();
        assert_eq!(ids[..before.len()], before, "{name}");
        let last = rows.last().unwrap();
        assert_eq!((last.model.as_str(), last.label.as_str()), new, "{name}");
        assert_eq!(rows.len(), before.len() + 1, "{name}");
    }
}

/// A gateway's address is used as it is, and a local server is asked without a key.
#[tokio::test]
async fn a_local_server_lists_exactly_what_it_serves() {
    let answer = json!({ "data": [{ "id": "qwen3-coder:30b" }, { "id": "nomic-embed-text" }] });
    let server = TestServer::start(vec![ok(&answer)]).await;
    let person = Person::with(Choice::Local, &format!("{}/v1", server.url()));
    assert_eq!(
        person.ids(Choice::Local),
        ["qwen2.5-coder:14b"],
        "a suggestion"
    );
    person.ask(Choice::Local).await.unwrap();
    assert_eq!(server.requests()[0].path, "/v1/models");
    assert_eq!(server.requests()[0].header("authorization"), None);
    assert_eq!(person.ids(Choice::Local), ["qwen3-coder:30b"]);
}

/// Only what is set up is asked. A machine without keys and plans asks nobody.
#[tokio::test]
async fn what_is_not_set_up_is_not_asked() {
    let person = Person::new();
    let asked = |keys: &[&str]| {
        person.look_up(keys, |lookups| {
            let all = questions(&person.settings, lookups, &person.dirs()).into_iter();
            all.map(|(connection, question)| (connection, question.is_ok()))
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(asked(&[]), []);
    let two = [(Choice::Anthropic, true), (Choice::Openrouter, true)];
    assert_eq!(asked(&["OPENROUTER_API_KEY", "ANTHROPIC_API_KEY"]), two);
    assert_eq!(asked(&["LOCAL_API_KEY"]), [(Choice::Local, true)]);
}

#[test]
fn the_accounts_are_asked_again_after_ten_minutes_on_the_clock_also_when_the_computer_slept() {
    let now = SystemTime::now();
    let minutes = |count: u64| Duration::from_secs(count * 60);
    assert!(is_due(None, now), "never asked");
    assert!(!is_due(Some(now), now));
    assert!(!is_due(Some(now - minutes(9)), now));
    assert!(is_due(Some(now - minutes(10)), now));
    assert!(is_due(Some(now - minutes(8 * 60)), now), "after a night");
    assert!(
        is_due(Some(now + minutes(60)), now),
        "the clock was set back"
    );
}

#[tokio::test]
async fn a_list_in_pages_is_read_to_its_end_and_newest_first() {
    let page = |id: &str, day: &str, more: bool| {
        ok(&json!({ "data": [{ "id": id, "created_at": day }], "has_more": more, "last_id": id }))
    };
    let server = TestServer::start(vec![
        page("claude-old", "2026-01-05T00:00:00Z", true),
        page("claude-new", "2026-12-28T00:00:00Z", false),
    ])
    .await;
    let person = Person::with(Choice::Anthropic, &server.url());
    person.ask(Choice::Anthropic).await.unwrap();
    assert_eq!(
        server.requests()[1].path,
        "/v1/models?limit=1000&after_id=claude-old"
    );
    let ids = person.ids(Choice::Anthropic);
    assert_eq!(ids[ids.len() - 2..], ["claude-new", "claude-old"]);

    // One that never ends is left after ten pages.
    let endless = (0..12).map(|n| {
        ok(&json!({ "models": [{ "name": format!("models/m{n}") }], "nextPageToken": "again" }))
    });
    let server = TestServer::start(endless.collect()).await;
    let person = Person::with(Choice::Gemini, &server.url());
    person.ask(Choice::Gemini).await.unwrap();
    assert_eq!(server.hits(), 10);
    assert_eq!(
        server.requests()[1].path,
        "/v1beta/models?pageSize=1000&pageToken=again"
    );
}

#[tokio::test]
async fn a_model_that_was_shut_down_goes_and_a_dated_twin_is_no_second_row() {
    let answer = json!({ "data": [
        { "id": "claude-opus-5-5", "lifecycle": "retired" },
        { "id": "claude-haiku-5-5-20261008", "display_name": "Claude Haiku 5.5" },
        { "id": "claude-sonnet-5-6", "display_name": "Claude Sonnet 5.6" },
        { "id": "claude-opus-4-8", "display_name": "Claude Opus 4.8", "lifecycle": "deprecated" },
    ] });
    let server = TestServer::start(vec![ok(&answer)]).await;
    let person = Person::with(Choice::Anthropic, &server.url());
    let before = person.ids(Choice::Anthropic);
    assert!(before.contains(&"claude-opus-5-5".to_owned()));
    person.ask(Choice::Anthropic).await.unwrap();
    let mut expected: Vec<_> = before
        .into_iter()
        .filter(|id| id != "claude-opus-5-5")
        .collect();
    expected.push("claude-opus-4-8".into());
    assert_eq!(person.ids(Choice::Anthropic), expected);
}

/// What was known stays when an ask fails, and the reason is one that can be shown: no key in it.
#[tokio::test]
async fn a_failed_ask_keeps_the_list_and_says_why() {
    let good = json!({ "data": [{ "id": "gpt-8-sol" }] });
    let echo = json!({ "error": { "message": format!("wrong key {KEY}") } }).to_string();
    let elsewhere = TestServer::start(vec![ok(&good)]).await;
    let server = TestServer::start(vec![
        ok(&good),
        Reply::json(401, &echo),
        Reply::json(500, "{}"),
        Reply::Silent(Duration::from_secs(30)),
        Reply::json(200, "<html>Sign in to the network</html>"),
        Reply::json(200, r#"{"object":"list"}"#),
        Reply::HangUp,
        Reply::json(302, "{}").with_header("location", &format!("{}/v1/models", elsewhere.url())),
    ])
    .await;
    let person = Person::with(Choice::Openai, &server.url());
    person.ask(Choice::Openai).await.unwrap();
    let known = person.ids(Choice::Openai);
    assert!(known.contains(&"gpt-8-sol".to_owned()));
    let mut codes = Vec::new();
    for _ in 0..7 {
        let question = person
            .question(Choice::Openai)
            .within(Duration::from_millis(400));
        let error = question.ask_and_save().await.unwrap_err();
        assert!(!error.to_string().contains("SECRET"), "{error}");
        assert_eq!(person.ids(Choice::Openai), known, "{error}");
        codes.push(error.code());
    }
    assert_eq!(codes[0], "auth_failed");
    assert_eq!(codes[2], "timeout");
    assert_eq!(codes[3..5], ["models_not_a_list"; 2]);
    assert_eq!(server.hits(), 8, "a failed ask was repeated");
    assert_eq!(elsewhere.hits(), 0, "the key went to another host");
}

#[tokio::test]
async fn a_huge_list_is_cut_or_refused() {
    let many: Vec<Value> = (0..5_000)
        .map(|n| json!({ "id": format!("m-{n}") }))
        .collect();
    let name = "x".repeat(1_000);
    let fat: Vec<Value> = (0..9_000)
        .map(|n| json!({ "id": format!("m{n}"), "x": name }))
        .collect();
    let server = TestServer::start(vec![
        ok(&json!({ "data": many })),
        ok(&json!({ "data": fat })),
    ])
    .await;
    let person = Person::with(Choice::Deepseek, &server.url());
    let table = person.ids(Choice::Deepseek).len();
    person.ask(Choice::Deepseek).await.unwrap();
    assert_eq!(person.ids(Choice::Deepseek).len(), table + 2_000);
    assert!(
        person.ask(Choice::Deepseek).await.is_err(),
        "nine megabytes were read"
    );
    assert_eq!(person.ids(Choice::Deepseek).len(), table + 2_000);
}

#[tokio::test]
async fn hostile_names_never_reach_a_menu() {
    let answer = json!({ "data": [
        { "id": "--mock=/etc/passwd", "supported_parameters": ["tools"] },
        { "id": "a\u{1b}[2Jb", "supported_parameters": ["tools"] },
        { "id": "<img src=x>", "supported_parameters": ["tools"] },
        { "id": "ok/model", "name": "Nice\u{1b}[31m\u{202e}\n model", "supported_parameters": ["tools"] },
    ] });
    let server = TestServer::start(vec![ok(&answer)]).await;
    let person = Person::with(Choice::Openrouter, &server.url());
    let before = person.rows(Choice::Openrouter, &[]);
    person.ask(Choice::Openrouter).await.unwrap();
    let after = person.rows(Choice::Openrouter, &[]);
    let row = Row {
        model: "ok/model".into(),
        label: "Nice[31m model".into(),
    };
    assert_eq!(after[before.len()..], [row]);
}

/// The file is the person's alone, holds no key, and is used only for the address it came from.
#[tokio::test]
async fn the_saved_lists_are_private_and_belong_to_their_address() {
    let answer = ok(&json!({ "data": [{ "id": "gpt-8-sol" }] }));
    let server = TestServer::start(vec![answer.clone(), answer]).await;
    let with_password = server.url().replace("http://", "http://me:hunter2@");
    let mut person = Person::with(Choice::Openai, &with_password);
    person.ask(Choice::Openai).await.unwrap();
    let file = person.dirs().model_lists_file();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("recode-model-lists@v1") && text.contains("gpt-8-sol"),
        "{text}"
    );
    assert!(
        !text.contains("SECRET") && !text.contains("hunter2"),
        "{text}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let new = "gpt-8-sol".to_owned();
    assert!(person.ids(Choice::Openai).contains(&new));
    person.moved(Choice::Openai, "https://gateway.example");
    assert!(
        !person.ids(Choice::Openai).contains(&new),
        "a list from another address"
    );
    person.moved(Choice::Openai, &server.url());
    assert!(person.ids(Choice::Openai).contains(&new));

    // A file of another version, a broken one and one with odd models are no reason to stop.
    let table = {
        person.moved(Choice::Openai, "https://gateway.example");
        let table = person.ids(Choice::Openai);
        person.moved(Choice::Openai, &server.url());
        table
    };
    for broken in [
        text.replace("@v1", "@v9"),
        "{".into(),
        text.replace("gpt-8-sol", "--flag"),
    ] {
        std::fs::write(&file, broken).unwrap();
        assert_eq!(person.ids(Choice::Openai), table);
    }
    person.ask(Choice::Openai).await.unwrap();
    assert!(person.ids(Choice::Openai).contains(&new));
}

fn bound(provider: &Arc<dyn Provider>, model: &str) -> Option<u64> {
    let ask = ModelRequest::simple(model, Channel::Main, "", vec![Message::user("Hello")]);
    worst_case_cost_micro_usd(model, &provider.caps(model), &ask)
}

/// A run knows what the provider said its model can do, and an OpenRouter model has the price that
/// OpenRouter lists, so a spend limit holds for it. What nobody said stays unknown.
#[tokio::test]
async fn a_run_has_the_limits_and_the_price_of_the_list() {
    let model = |id: &str, pricing: Value| {
        json!({ "id": id, "context_length": 300_000, "supported_parameters": ["tools"],
            "top_provider": { "max_completion_tokens": 9_000 }, "pricing": pricing,
            "architecture": { "input_modalities": ["text", "image"] } })
    };
    let answer = json!({ "data": [
        model("z/new", json!({ "prompt": "0.000002", "completion": "0.000005" })),
        model("z/router", json!({ "prompt": "-1", "completion": "-1" })),
        model("anthropic/claude-sonnet-5.6", json!({ "prompt": "0", "completion": "0" })),
    ] });
    let server = TestServer::start(vec![ok(&answer)]).await;
    let person = Person::with(Choice::Openrouter, &server.url());
    let before = person.provider(Choice::Openrouter);
    assert_eq!(bound(&before, "z/new"), None);
    let known = bound(&before, "anthropic/claude-sonnet-5.6").unwrap();

    person.ask(Choice::Openrouter).await.unwrap();
    let run = person.provider(Choice::Openrouter);
    let caps = run.caps("z/new");
    assert_eq!(
        (caps.context_window, caps.max_output_tokens),
        (Some(300_000), Some(9_000))
    );
    assert!(caps.tools && caps.vision);
    assert!(bound(&run, "z/new").is_some_and(|most| most > 0));
    assert_eq!(
        bound(&run, "z/router"),
        None,
        "a price that is not known was guessed"
    );
    assert_eq!(
        bound(&run, "anthropic/claude-sonnet-5.6"),
        Some(known),
        "the table's price counts"
    );
    assert_eq!(bound(&run, "z/never-listed"), None);
}

/// The plan's rows are the program's: each model once, under the name it was chosen by.
#[tokio::test]
async fn a_chosen_plan_model_keeps_its_row_when_the_program_renames_it() {
    let person = Person::new();
    let fake = FakeClaude::new(FakeScenario::updated());
    let config = ClaudeAgentConfig {
        executable: Some(fake.path().to_path_buf()),
        ..ClaudeAgentConfig::default()
    };
    let said = probe(&config).await.unwrap();
    let state = ClaudeAgentState {
        enabled: true,
        models: said.models,
        ..Default::default()
    };
    StateStore::new(person.dirs().claude_agent_state_file())
        .save(&state)
        .unwrap();

    let labels = |chosen: &[&str]| -> Vec<(String, String)> {
        let rows = person.rows(Choice::ClaudeAgent, chosen).into_iter();
        rows.map(|row| (row.model, row.label)).collect()
    };
    let plain = labels(&[]);
    let firsts = [
        ("opus", "Opus 5.6"),
        ("fable", "Fable 5.2"),
        ("sonnet", "Sonnet 5.6"),
    ];
    for (index, (model, label)) in firsts.into_iter().enumerate() {
        assert_eq!(plain[index], (model.to_owned(), label.to_owned()));
    }
    assert_eq!(plain.len(), 14, "`default` is one of the others: {plain:?}");

    let chosen = labels(&["claude-fable-5-2"]);
    assert_eq!(chosen.len(), plain.len());
    assert_eq!(
        chosen[1],
        ("claude-fable-5-2".to_owned(), "Fable 5.2".to_owned())
    );
    // A model the program does not name any more has no row here; the menu adds the one in use.
    assert_eq!(labels(&["claude-opus-3"]), plain);
}

/// The whole way for a plan: the question asks the program and saves for the next reader.
#[tokio::test]
async fn a_connected_plan_is_asked_with_the_others() {
    let person = Person::new();
    let store = StateStore::new(person.dirs().claude_agent_state_file());
    let state = ClaudeAgentState {
        enabled: true,
        ..Default::default()
    };
    store.save(&state).unwrap();
    let fallback = person.rows(Choice::ClaudeAgent, &[]);
    assert_eq!(fallback[0].label, "Claude Opus (plan)");
    let fake = FakeClaude::new(FakeScenario::updated());
    let question = person.look_up(&[], |lookups| {
        let mut all = questions(&person.settings, lookups, &person.dirs());
        assert_eq!(all.len(), 1);
        all.remove(0).1.unwrap()
    });
    let asked = question.to_program(fake.path()).ask_and_save().await;
    assert_eq!(asked.unwrap(), Refreshed::Changed);
    assert_eq!(person.rows(Choice::ClaudeAgent, &[])[0].label, "Opus 5.6");
}
