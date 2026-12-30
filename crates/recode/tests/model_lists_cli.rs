//! The real dashboard keeps the models of a connected Claude plan current by itself. A fake `claude`
//! stands in for Claude Code.

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::Dashboard;
use recode_llm::claude_agent::testkit::{FakeClaude, FakeScenario};
use recode_llm::claude_agent::{ClaudeAgentState, ClaudeModelInfo, StateStore};
use std::path::PathBuf;
use std::time::Duration;

/// A dashboard for a plan that was connected on 1 December, whose `claude` was updated since.
async fn with_the_plan_of_december(
    claude: &FakeClaude,
    env: &[(&str, &str)],
) -> (Dashboard, PathBuf) {
    let mut saved = PathBuf::new();
    let dash = Dashboard::with(|top, command| {
        saved = top.join("state/data/claude-agent.json");
        let opus = ClaudeModelInfo {
            value: "opus".into(),
            resolved_model: Some("claude-opus-5-5".into()),
            display_name: "Opus 5.5".into(),
            ..ClaudeModelInfo::default()
        };
        let state = ClaudeAgentState {
            enabled: true,
            version: Some("2.1.333".into()),
            models: vec![opus],
            ..ClaudeAgentState::default()
        };
        StateStore::new(saved.clone()).save(&state).unwrap();
        command.env("RECODE_CLAUDE_PATH", claude.path());
        command.envs(env.iter().copied());
    })
    .await;
    (dash, saved)
}

fn names(providers: &serde_json::Value) -> Vec<&str> {
    let models = providers["models"].as_array().unwrap().iter();
    let of_the_plan = models.filter(|model| model["provider"] == "claude-agent");
    of_the_plan
        .map(|model| model["label"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_dashboard_that_has_started_brings_an_old_plan_up_to_date() {
    let claude = FakeClaude::new(FakeScenario::updated());
    let (dash, saved) = with_the_plan_of_december(&claude, &[]).await;
    // Nobody asks the dashboard for anything: the start is enough.
    let mut waited = 0;
    while !std::fs::read_to_string(&saved)
        .unwrap()
        .contains("Opus 5.6")
    {
        waited += 1;
        assert!(waited < 400, "the plan was not asked");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let providers = dash.get("providers").await;
    let names = names(&providers);
    assert!(
        names.contains(&"Opus 5.6") && names.contains(&"Sonnet 5.6"),
        "{names:?}"
    );
    assert_eq!(claude.recorded_runs().len(), 1);
}

#[tokio::test]
async fn a_dashboard_that_may_not_ask_does_not() {
    let claude = FakeClaude::new(FakeScenario::updated());
    let off = [("RECODE_NO_MODEL_CHECK", "1")];
    let (dash, _) = with_the_plan_of_december(&claude, &off).await;
    let providers = dash.get("providers").await;
    assert_eq!(names(&providers), ["Opus 5.5"]);
    let listed = providers["providers"].as_array().unwrap().iter();
    assert!(listed.clone().count() > 0);
    for provider in listed {
        assert_eq!(provider["list"]["asking"], false, "{provider}");
        assert_eq!(
            provider["list"]["asked_at"],
            serde_json::Value::Null,
            "{provider}"
        );
    }
    assert!(claude.recorded_runs().is_empty());
}
