//! While `set_ask_first` is on, every change is asked about, whatever the person chose at the start.
//! Turned off, their own choice is back, with what they had allowed.

use recode_agent::Agent;
use recode_core::config::{GateMode, GateRule, GateSettings, RuleAction};
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

fn agent(dir: &Path, files: &[&str]) -> Agent {
    let steps = files.iter().flat_map(|file| {
        let call = json!({ "path": file, "content": "written" });
        [MockStep::tool("write_file", call), MockStep::text("Done.")]
    });
    let provider = Arc::new(MockProvider::with_steps("mock", steps.collect::<Vec<_>>()));
    Agent::new(provider, "mock", dir, dir).unwrap()
}

/// Nobody is there to answer in these turns, so what is asked about is refused.
#[tokio::test]
async fn a_change_is_asked_about_until_it_is_turned_off() {
    for mode in [GateMode::Workspace, GateMode::Free, GateMode::Bypass] {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = agent(dir.path(), &["before", "during", "after"]);
        agent.set_gate_mode(mode).unwrap();

        agent.turn("Write", |_| {}).await.unwrap();
        agent.set_ask_first(true).unwrap();
        agent.set_ask_first(true).unwrap();
        agent.turn("Write", |_| {}).await.unwrap();
        agent.set_ask_first(false).unwrap();
        agent.turn("Write", |_| {}).await.unwrap();

        assert!(dir.path().join("before").exists(), "{mode:?}");
        assert!(!dir.path().join("during").exists(), "{mode:?}");
        assert!(dir.path().join("after").exists(), "{mode:?}");
    }
}

/// The person's other settings hold in both.
#[tokio::test]
async fn a_rule_that_refuses_still_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = agent(dir.path(), &["one", "two"]);
    let settings = GateSettings {
        mode: GateMode::Free,
        rules: vec![GateRule {
            tool: "write_file".into(),
            matches: Default::default(),
            action: RuleAction::Reject,
            context: None,
            to: None,
            message: None,
        }],
        ..GateSettings::default()
    };
    agent.set_gate_settings(settings).unwrap();
    agent.set_ask_first(true).unwrap();
    agent.turn("Write", |_| {}).await.unwrap();
    agent.set_ask_first(false).unwrap();
    agent.turn("Write", |_| {}).await.unwrap();
    assert!(!dir.path().join("one").exists() && !dir.path().join("two").exists());
}
