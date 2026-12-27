//! `tools.disable` and `tools.enable` for everyone who works on a task: helpers, swarm roles, the tools
//! behind riffs and those the provider runs.

use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::swarm::{self, SwarmOptions, SwarmProviders};
use recode_agent::{Agent, unknown_tool_names};
use recode_core::config::{GateMode, ToolSettings};
use recode_core::paths::Dirs;
use recode_core::{ModelRequest, ServerTool};
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

struct Place {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
}

fn place() -> Place {
    let temp = tempfile::tempdir().unwrap();
    let (root, home) = (temp.path().join("project"), temp.path().join("home"));
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("a.txt"), "a\n").unwrap();
    Place {
        _temp: temp,
        root,
        home,
    }
}

fn mock(steps: Vec<MockStep>) -> Arc<MockProvider> {
    Arc::new(MockProvider::with_steps("mock", steps))
}

fn without(names: &[&str]) -> ToolSettings {
    ToolSettings {
        disable: names.iter().map(ToString::to_string).collect(),
        ..ToolSettings::default()
    }
}

fn only(names: &[&str]) -> ToolSettings {
    ToolSettings {
        enable: names.iter().map(ToString::to_string).collect(),
        ..ToolSettings::default()
    }
}

fn offers(request: &ModelRequest, tool: &str) -> bool {
    request.tools.iter().any(|spec| spec.name == tool)
}

#[tokio::test]
async fn a_helper_keeps_the_choice_of_the_agent_that_starts_it() {
    let place = place();
    let task = json!({"kind": "code", "task": "Look"});
    let provider = mock(vec![
        MockStep::tool("delegate_investigation", task),
        MockStep::tool("read_file", json!({"path": "a.txt"})),
        MockStep::text("Evidence: a.txt is present."),
        MockStep::text("Finished."),
    ]);
    let mut agent = Agent::new(provider.clone(), "mock", &place.root, &place.home).unwrap();
    let limits = RunLimits {
        max_requests: 8,
        output_per_request: 1024,
        max_requested_output: None,
    };
    agent.set_budget(Arc::new(RunBudget::new(limits).unwrap()));
    agent.enable_readonly_delegation(Dirs {
        home: place.home.clone(),
        config: place.home.join("config"),
        data: place.home.join("data"),
        cache: place.home.join("cache"),
    });
    agent.set_tools(&without(&["read_file"]));
    agent.turn("Investigate", |_| {}).await.unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    assert!(offers(&requests[1], "list_files"), "the helper has tools");
    for request in &requests {
        assert!(!offers(request, "read_file"));
    }
    let answer = serde_json::to_string(&requests[2].messages).unwrap();
    assert!(answer.contains("tools.disable"), "{answer}");
}

#[tokio::test]
async fn no_role_of_a_swarm_has_a_tool_that_is_switched_off() {
    let place = place();
    let steps = (0..8).map(|_| MockStep::text("Nothing to do.")).collect();
    let provider = mock(steps);
    let options = SwarmOptions {
        gate_mode: GateMode::Free,
        tools: without(&["read_file"]),
        ..SwarmOptions::new(place.root.clone(), place.home.clone(), "mock")
    };
    // What the run comes to does not matter here: every request it made is looked at.
    let _ = swarm::run(
        options,
        SwarmProviders::single(provider.clone()),
        "Look",
        |_| {},
    )
    .await;
    let requests = provider.requests();
    assert!(!requests.is_empty());
    for request in &requests {
        assert!(!request.tools.is_empty());
        assert!(!offers(request, "read_file"));
    }
}

#[tokio::test]
async fn the_providers_own_search_is_switched_by_its_name() {
    for (tools, expected) in [
        (ToolSettings::default(), 2),
        (without(&["web_search"]), 1),
        (without(&["web_*"]), 0),
        (only(&["read_file"]), 0),
    ] {
        let place = place();
        let provider = mock(vec![MockStep::text("Done.")]);
        let mut agent = Agent::new(provider.clone(), "mock", &place.root, &place.home).unwrap();
        agent.set_server_tools(vec![
            ServerTool::WebSearch { max_uses: None },
            ServerTool::WebFetch { max_uses: None },
        ]);
        agent.set_tools(&tools);
        agent.turn("Go", |_| {}).await.unwrap();
        let sent = &provider.requests()[0].server_tools;
        assert_eq!(sent.len(), expected, "{tools:?}");
    }
}

#[test]
fn every_tool_an_agent_can_offer_has_a_known_name() {
    let riff_tools = Agent::riff_tool_names();
    let names = [
        "execute_command",
        "delegate_edits",
        "publish_pressing",
        "load_riff",
        "swarm",
        "web_fetch",
    ];
    let known: Vec<_> = names.iter().chain(&riff_tools).copied().collect();
    let unknown = unknown_tool_names(&without(&known));
    assert_eq!(unknown, Vec::<String>::new());
    assert_eq!(
        unknown_tool_names(&only(&["read_fil", "mcp__x__y"])).len(),
        1
    );
}

/// It looks as if it switched the whole server off, and it switches nothing.
#[test]
fn a_server_without_a_star_is_pointed_out() {
    let said = unknown_tool_names(&without(&["mcp__github", "mcp__github__*", "mcp__*"]));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("`mcp__github__*`"), "{said:?}");
}
