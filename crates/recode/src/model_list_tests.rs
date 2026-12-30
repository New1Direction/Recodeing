//! The terminal's list. The accounts are the fake `claude` and a server on this machine.

use super::*;
use recode_llm::claude_agent::testkit::{FakeClaude, FakeScenario};
use recode_llm::claude_agent::{ClaudeAgentConfig, ClaudeAgentState, StateStore, probe};
use std::time::Duration;
use tempfile::TempDir;

fn home(folder: &TempDir) -> Home {
    let root = folder.path().join("recode-home");
    Home {
        dirs: Some(Dirs {
            home: root.clone(),
            config: root.join("config"),
            data: root.join("data"),
            cache: root.join("cache"),
        }),
        credential: |_| None,
        claude: None,
    }
}

/// A Claude plan as it was connected on 1 December, and a `claude` that was updated since.
async fn plan_of_december(folder: &TempDir) -> (Home, FakeClaude) {
    let mut home = home(folder);
    let old = FakeClaude::new(FakeScenario::default());
    let said = probe(&ClaudeAgentConfig {
        executable: Some(old.path().to_path_buf()),
        ..ClaudeAgentConfig::default()
    })
    .await
    .unwrap();
    let file = home.dirs.as_ref().unwrap().claude_agent_state_file();
    StateStore::new(file)
        .save(&ClaudeAgentState {
            enabled: true,
            version: said.version,
            models: said.models,
            ..ClaudeAgentState::default()
        })
        .unwrap();
    let updated = FakeClaude::new(FakeScenario::updated());
    home.claude = Some(updated.path().to_path_buf());
    (home, updated)
}

fn labels(rows: &[TuiModelOption]) -> Vec<&str> {
    rows.iter().map(|row| row.label.as_str()).collect()
}

#[tokio::test]
async fn the_list_of_an_old_plan_becomes_the_one_of_now_with_nothing_pressed() {
    let folder = TempDir::new().unwrap();
    let (home, claude) = plan_of_december(&folder).await;
    let runtime = tokio::runtime::Handle::current();
    let lists = ModelLists::of(home, &Settings::default(), Some(runtime));
    let mut answers = lists.0.answers.subscribe();
    let model = "claude-fable-5-2";
    // What was saved is there at once.
    assert!(labels(&lists.rows("claude-agent", model)).contains(&"Opus 5.5"));
    let limit = Duration::from_secs(20);
    tokio::time::timeout(limit, answers.changed())
        .await
        .unwrap()
        .unwrap();
    let rows = lists.rows("claude-agent", model);
    let names = labels(&rows);
    assert!(
        names.contains(&"Opus 5.6") && names.contains(&"Sonnet 5.6"),
        "{names:?}"
    );
    // The one in use keeps the id it was chosen by, comes first and has no second row.
    assert_eq!((rows[0].model.as_str(), names[0]), (model, "Fable 5.2"));
    assert_eq!(names.iter().filter(|name| **name == "Fable 5.2").count(), 1);
    assert_eq!(lists.problem(), None);
    // Opened again within ten minutes, nobody is asked. Later the plan is asked once more.
    assert_eq!(claude.recorded_runs().len(), 1);
    let long_ago = SystemTime::now() - Duration::from_secs(11 * 60);
    *lock(&lists.0.last_round) = Some(long_ago);
    lists.rows("claude-agent", model);
    tokio::time::timeout(limit, answers.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claude.recorded_runs().len(), 2);
}

#[tokio::test]
async fn a_list_that_could_not_be_read_is_kept_and_said() {
    let folder = TempDir::new().unwrap();
    let (mut home, _claude) = plan_of_december(&folder).await;
    home.claude = Some(folder.path().join("no-such-program"));
    let runtime = tokio::runtime::Handle::current();
    let lists = ModelLists::of(home, &Settings::default(), Some(runtime));
    let mut answers = lists.0.answers.subscribe();
    let limit = Duration::from_secs(20);
    tokio::time::timeout(limit, answers.changed())
        .await
        .unwrap()
        .unwrap();
    assert!(labels(&lists.rows("claude-agent", "opus")).contains(&"Opus 5.5"));
    let why = lists.problem().unwrap();
    assert!(
        why.starts_with("The list of claude-agent is an older one: "),
        "{why}"
    );
}

#[test]
fn without_a_runtime_nobody_is_asked_and_the_model_in_use_is_listed() {
    let folder = TempDir::new().unwrap();
    let lists = ModelLists::of(home(&folder), &Settings::default(), None);
    let rows = lists.rows("mock", "scripted");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "mock / scripted");
    assert!(lists.0.last_round.lock().unwrap().is_none());
}

// The terminal offered no `o3` and only two of the four OpenRouter models that the dashboard has.
#[test]
fn with_a_key_the_terminal_offers_every_model_of_its_table() {
    type Key = fn(&str) -> Option<String>;
    let cases: [(Key, &str, &str); 3] = [
        (
            |name| (name == "OPENAI_API_KEY").then(String::new),
            "openai/gpt-6-sol",
            "openai/gpt-6.3-astra",
        ),
        (
            |name| (name == "OPENROUTER_API_KEY").then(String::new),
            "openrouter/anthropic/claude-sonnet-5.6",
            "openrouter/deepseek/deepseek-r1-0528",
        ),
        (
            |name| (name == "GOOGLE_API_KEY").then(String::new),
            "gemini/gemini-4-neon",
            "gemini/gemini-4-hydrogen",
        ),
    ];
    let folder = TempDir::new().unwrap();
    for (credential, first, also) in cases {
        let home = Home {
            credential,
            ..home(&folder)
        };
        let rows = models_of(&home, &Settings::default(), "mock", "scripted");
        let of_the_key = rows.iter().skip(1);
        let models: Vec<_> = of_the_key
            .map(|row| format!("{}/{}", row.provider, row.model))
            .collect();
        // The first is what `/model openai` switches to.
        assert_eq!(models[0], first);
        assert!(models.iter().any(|model| model == also), "{also}");
    }
}

/// A model of the person's own that an account also lists has one row, and one that is in use is
/// called what the person called it.
#[test]
fn a_persons_own_model_has_one_row_and_its_own_name() {
    let folder = TempDir::new().unwrap();
    let home = Home {
        credential: |name| (name == "OPENAI_API_KEY").then(String::new),
        ..home(&folder)
    };
    let settings: Settings = serde_json::from_value(serde_json::json!({ "ui": { "custom_models": [
        { "provider": "openai", "model": "gpt-6-sol", "label": "Mine" },
        { "provider": "openai", "model": "my-tuned", "label": "My tuned" },
    ] } }))
    .unwrap();
    let rows = models_of(&home, &settings, "openai", "my-tuned");
    assert_eq!(
        (rows[0].model.as_str(), rows[0].label.as_str()),
        ("my-tuned", "My tuned")
    );
    assert_eq!(
        rows.iter().filter(|row| row.model == "gpt-6-sol").count(),
        1
    );
    assert_eq!(rows.iter().filter(|row| row.model == "my-tuned").count(), 1);
}
