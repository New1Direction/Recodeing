//! Commands and edits in a recording: when they ran, what they used, how far they could reach, what was in their way.

use super::*;
use recode_core::config::BoothNetwork;
use recode_debugger::index::Wrong;
use recode_tools::Booth;
use std::os::unix::fs::PermissionsExt as _;

#[tokio::test]
async fn a_command_has_its_time_and_what_it_used() {
    let bench = bench(vec![
        MockStep::tool("execute_command", json!({"command": "sleep 0.2; exit 3"})),
        MockStep::text("It failed."),
    ]);
    let (mut agent, take) = bench.agent(None).await;
    agent.set_gate_mode(GateMode::Free).unwrap();
    agent.turn("Run it", |_| {}).await.unwrap();
    let index = bench.index(&take);
    let events = events(&index);
    let command = of(&events, Kind::Command)[0];
    let tool = of(&events, Kind::Tool)[0];
    assert_eq!(command.parent, Some(tool.id));
    assert_eq!(command.state, State::Failed);
    let (start, end) = (command.start, command.end.unwrap());
    assert!(
        (200_000..20_000_000).contains(&(end - start)),
        "{command:?}"
    );
    assert!(tool.start <= start && end <= tool.end.unwrap());
    let used = index.command(command.id).unwrap().unwrap();
    assert_eq!(used.exit, Some(3));
    assert!(used.cpu.unwrap() > 0);
    if cfg!(target_os = "macos") {
        assert!(used.peak.unwrap() > 100_000);
    }
    // The model is not told, so the same work gives the same requests.
    let told = serde_json::to_string(&bench.provider.requests()[1]).unwrap();
    assert!(!told.contains("cpu_us") && !told.contains("started_us"));
}

#[tokio::test]
async fn an_edit_that_something_else_got_in_the_way_of_says_so() {
    let write = || MockStep::tool("write_file", json!({"path": "a.txt", "content": "mine\n"}));
    let bench = bench(vec![
        write(),
        MockStep::tool("read_file", json!({"path": "a.txt"})),
        MockStep::tool("execute_command", json!({"command": "echo theirs > a.txt"})),
        write(),
        MockStep::text("It is in the way."),
    ]);
    let (mut agent, take) = bench.agent(None).await;
    agent.set_gate_mode(GateMode::Free).unwrap();
    agent.turn("Write it", |_| {}).await.unwrap();
    let mut index = bench.index(&take);
    let events = events(&index);
    let codes: Vec<Option<String>> = of(&events, Kind::Tool)
        .iter()
        .filter(|call| call.name == "write_file")
        .map(|call| index.call(call.id).unwrap().unwrap().code)
        .collect();
    let code = |code: &str| Some(code.to_owned());
    assert_eq!(codes, [code("not_read"), code("changed_since_read")]);
    while index.search(0).unwrap() {}
    let found = index.findings(0, 10, 0).unwrap();
    let conflicts = found
        .iter()
        .filter(|finding| finding.wrong == Wrong::Conflict);
    assert_eq!(conflicts.count(), 1);
}

#[tokio::test]
async fn a_command_says_how_far_it_could_reach() {
    // Stands in for the program that puts a command into the sandbox.
    let bin = tempfile::tempdir().unwrap();
    let launcher = bin.path().join("launcher");
    let script = "#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n";
    fs::write(&launcher, script).unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
    for (booth, network, place) in [
        (Booth::Off, BoothNetwork::Deny, "outside"),
        (Booth::Required, BoothNetwork::Deny, "sandbox"),
        (Booth::Required, BoothNetwork::Allow, "online"),
    ] {
        let bench = bench(vec![
            MockStep::tool("execute_command", json!({"command": "true"})),
            MockStep::text("Done."),
        ]);
        let (mut agent, take) = bench.agent(None).await;
        agent.set_gate_mode(GateMode::Free).unwrap();
        agent.set_execution_options(recode_tools::ExecutionOptions {
            booth,
            network,
            launcher: Some(launcher.clone()),
            ..recode_tools::ExecutionOptions::default()
        });
        agent.turn("Run it", |_| {}).await.unwrap();
        let events = events(&bench.index(&take));
        assert_eq!(of(&events, Kind::Command)[0].name, place);
    }
}
