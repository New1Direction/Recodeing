//! A plan's program is asked for its models again, with the fake `claude` and `gemini`. Nothing
//! touches a real program or a real home.

use recode_core::Provider;
use recode_core::paths::Dirs;
use recode_llm::claude_agent::testkit::{FakeClaude, FakeScenario};
use recode_llm::claude_agent::{
    self, ClaudeAgentConfig, ClaudeAgentProvider, ClaudeAgentState, ClaudeModelInfo,
};
use recode_llm::gemini_agent::testkit::{FakeGemini, FakeScenario as GeminiScenario};
use recode_llm::gemini_agent::{self, GeminiAgentConfig, GeminiAgentState, GeminiModelInfo};
use recode_llm::plan_list::Refreshed;

fn claude_config(fake: &FakeClaude) -> ClaudeAgentConfig {
    ClaudeAgentConfig {
        executable: Some(fake.path().to_path_buf()),
        ..ClaudeAgentConfig::default()
    }
}

/// A Claude plan as it was connected on 1 December: `claude` 2.1.333 with its models of then.
async fn connected_in_december(folder: &std::path::Path) -> claude_agent::StateStore {
    let fake = FakeClaude::new(FakeScenario::default());
    let said = claude_agent::probe(&claude_config(&fake)).await.unwrap();
    let store = claude_agent::StateStore::new(folder.join("claude-agent.json"));
    store
        .save(&ClaudeAgentState {
            enabled: true,
            version: said.version,
            account: said.account,
            models: said.models,
            ..ClaudeAgentState::default()
        })
        .unwrap();
    store
}

fn names(state: &ClaudeAgentState) -> Vec<&str> {
    let models = state.models.iter();
    models.map(|model| model.display_name.as_str()).collect()
}

#[tokio::test]
async fn a_connected_claude_plan_is_asked_again_and_what_it_says_now_is_saved() {
    let home = tempfile::tempdir().unwrap();
    let store = connected_in_december(home.path()).await;
    assert!(names(&store.load().unwrap()).contains(&"Opus 5.5"));

    let updated = FakeClaude::new(FakeScenario::updated());
    let refreshed = claude_agent::refresh(&store, &claude_config(&updated)).await;
    assert_eq!(refreshed.unwrap(), Refreshed::Changed);

    let now = store.load().unwrap();
    assert!(now.enabled);
    assert_eq!(now.version.as_deref(), Some("2.1.358"));
    for name in ["Opus 5.6", "Sonnet 5.6", "Fable 5.2"] {
        assert!(names(&now).contains(&name), "{:?}", names(&now));
    }

    // The same answer again writes nothing.
    let written = std::fs::metadata(store.path()).unwrap().modified().unwrap();
    let again = claude_agent::refresh(&store, &claude_config(&updated)).await;
    assert_eq!(again.unwrap(), Refreshed::Unchanged);
    let after = std::fs::metadata(store.path()).unwrap().modified().unwrap();
    assert_eq!(written, after);
}

#[tokio::test]
async fn a_claude_plan_that_is_not_connected_is_not_asked() {
    let home = tempfile::tempdir().unwrap();
    let fake = FakeClaude::new(FakeScenario::updated());
    let store = claude_agent::StateStore::new(home.path().join("claude-agent.json"));
    let refreshed = claude_agent::refresh(&store, &claude_config(&fake)).await;
    assert_eq!(refreshed.unwrap(), Refreshed::NotConnected);
    assert!(fake.recorded_runs().is_empty(), "the program was started");
    assert!(!store.path().exists());
}

#[tokio::test]
async fn a_failed_ask_keeps_the_saved_claude_models_and_says_why() {
    let home = tempfile::tempdir().unwrap();
    let store = connected_in_december(home.path()).await;
    let before = store.load().unwrap();
    let signed_out = FakeClaude::new(FakeScenario {
        logged_in: false,
        email: None,
        subscription_type: None,
        ..FakeScenario::updated()
    });
    let error = claude_agent::refresh(&store, &claude_config(&signed_out))
        .await
        .unwrap_err();
    assert_eq!(recode_core::Coded::code(&error), "not_logged_in");
    assert_eq!(store.load().unwrap(), before);
}

#[tokio::test]
async fn a_program_that_names_no_model_does_not_empty_the_list() {
    let home = tempfile::tempdir().unwrap();
    let store = connected_in_december(home.path()).await;
    let before = store.load().unwrap();
    let silent = FakeClaude::new(FakeScenario {
        models: Vec::new(),
        ..FakeScenario::updated()
    });
    claude_agent::refresh(&store, &claude_config(&silent))
        .await
        .unwrap();
    let now = store.load().unwrap();
    assert_eq!(now.models, before.models);
    assert_eq!(now.version.as_deref(), Some("2.1.358"));
}

#[tokio::test]
async fn a_claude_plan_disconnected_while_it_was_asked_stays_disconnected() {
    let home = tempfile::tempdir().unwrap();
    let store = connected_in_december(home.path()).await;
    let fake = FakeClaude::new(FakeScenario {
        removes: Some(store.path().to_path_buf()),
        ..FakeScenario::updated()
    });
    let refreshed = claude_agent::refresh(&store, &claude_config(&fake)).await;
    assert_eq!(refreshed.unwrap(), Refreshed::NotConnected);
    assert!(!store.load().unwrap().enabled);
}

/// What a plan's models cost and how much they hold follows what the program says they are, so a
/// new Opus behind the same word is counted as the new one.
#[tokio::test]
async fn a_name_of_the_claude_program_has_the_limits_of_the_model_it_stands_for() {
    let fake = FakeClaude::new(FakeScenario::updated());
    let said = claude_agent::probe(&claude_config(&fake)).await.unwrap();
    let price_model = |provider: &ClaudeAgentProvider, model: &str| {
        let caps = provider.caps(model);
        assert!(caps.context_window.is_some(), "{model}");
        caps.price_model.unwrap()
    };
    let told = ClaudeAgentProvider::new(claude_config(&fake)).with_models(said.models);
    assert_eq!(price_model(&told, "opus"), "claude-opus-5-6");
    assert_eq!(price_model(&told, "sonnet"), "claude-sonnet-5-6");
    assert_eq!(price_model(&told, "default"), "claude-opus-5-6");

    // An older program says what it runs too, and is believed over the table.
    let older = |value: &str, resolved: &str| ClaudeModelInfo {
        value: value.into(),
        resolved_model: Some(resolved.into()),
        ..ClaudeModelInfo::default()
    };
    let old = ClaudeAgentProvider::new(claude_config(&fake))
        .with_models(vec![older("opus[1m]", "claude-opus-5-5[1m]")]);
    assert_eq!(price_model(&old, "opus"), "claude-opus-5-5");

    // Only a program that said nothing is given the newest names known here.
    let untold = ClaudeAgentProvider::new(claude_config(&fake));
    assert_eq!(price_model(&untold, "opus"), "claude-opus-5-6");
    assert_eq!(price_model(&untold, "sonnet"), "claude-sonnet-5-6");
    assert_eq!(price_model(&untold, "fable"), "claude-fable-5-2");
}

fn gemini_config(fake: &FakeGemini, folder: &std::path::Path) -> GeminiAgentConfig {
    GeminiAgentConfig {
        executable: Some(fake.path().to_path_buf()),
        gemini_home: Some(fake.gemini_home().to_path_buf()),
        work_dir: Some(folder.join("work")),
        ..GeminiAgentConfig::default()
    }
}

fn gemini_plan_of_long_ago(folder: &std::path::Path) -> gemini_agent::StateStore {
    let store = gemini_agent::StateStore::new(folder.join("gemini-agent.json"));
    store
        .save(&GeminiAgentState {
            enabled: true,
            models: vec![GeminiModelInfo {
                value: "gemini-2.5-pro".into(),
                display_name: "Gemini 2.5 Pro".into(),
                description: None,
            }],
            ..GeminiAgentState::default()
        })
        .unwrap();
    store
}

#[tokio::test]
async fn a_connected_gemini_plan_gets_the_names_known_now() {
    let home = tempfile::tempdir().unwrap();
    let store = gemini_plan_of_long_ago(home.path());
    let fake = FakeGemini::new(GeminiScenario::default());
    let config = gemini_config(&fake, home.path());
    let refreshed = gemini_agent::refresh(&store, &config).await;
    assert_eq!(refreshed.unwrap(), Refreshed::Changed);
    let now = store.load().unwrap();
    assert_eq!(now.models, gemini_agent::default_gemini_plan_models());
    assert_eq!(now.version.as_deref(), Some("0.22.0"));
    let again = gemini_agent::refresh(&store, &config).await;
    assert_eq!(again.unwrap(), Refreshed::Unchanged);
}

#[tokio::test]
async fn a_gemini_plan_is_asked_only_while_it_is_connected() {
    let home = tempfile::tempdir().unwrap();
    let store = gemini_agent::StateStore::new(home.path().join("gemini-agent.json"));
    let fake = FakeGemini::new(GeminiScenario::default());
    let never = gemini_agent::refresh(&store, &gemini_config(&fake, home.path())).await;
    assert_eq!(never.unwrap(), Refreshed::NotConnected);
    assert!(!store.path().exists());

    let store = gemini_plan_of_long_ago(home.path());
    fake.set_scenario(GeminiScenario {
        removes: Some(store.path().to_path_buf()),
        ..GeminiScenario::default()
    });
    let meanwhile = gemini_agent::refresh(&store, &gemini_config(&fake, home.path())).await;
    assert_eq!(meanwhile.unwrap(), Refreshed::NotConnected);
    assert!(!store.path().exists());
}

#[tokio::test]
async fn a_failed_ask_keeps_the_saved_gemini_models_and_says_why() {
    let home = tempfile::tempdir().unwrap();
    let store = gemini_plan_of_long_ago(home.path());
    let before = store.load().unwrap();
    let missing = GeminiAgentConfig {
        executable: Some(home.path().join("no-such-program")),
        ..GeminiAgentConfig::default()
    };
    let error = gemini_agent::refresh(&store, &missing).await.unwrap_err();
    assert_eq!(recode_core::Coded::code(&error), "gemini_missing");
    assert_eq!(store.load().unwrap(), before);
}

/// The connection a run is built with knows what the program said when it was last asked.
#[tokio::test]
async fn a_run_reads_what_the_plan_said_last() {
    let home = tempfile::tempdir().unwrap();
    let dirs =
        Dirs::resolve(|name| (name == "RECODE_HOME").then(|| home.path().display().to_string()))
            .unwrap();
    let store = claude_agent::StateStore::new(dirs.claude_agent_state_file());
    let model = ClaudeModelInfo {
        value: "opus".into(),
        resolved_model: Some("claude-opus-5-5".into()),
        ..ClaudeModelInfo::default()
    };
    store
        .save(&ClaudeAgentState {
            enabled: true,
            models: vec![model.clone()],
            ..ClaudeAgentState::default()
        })
        .unwrap();
    assert_eq!(claude_agent::saved_models(Some(&dirs)), [model]);
    assert!(claude_agent::saved_models(None).is_empty());
}
