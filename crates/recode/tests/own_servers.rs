//! Commands in the sandbox do not reach the dashboard, whatever they may do on the network: whoever reaches it can
//! answer for the person. Only macOS can refuse one server and not the others.
#![cfg(target_os = "macos")]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::Dashboard;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;

/// Run `command` in the sandbox, as a chat of the person whose folders are in `state` would, and return what the
/// model is told.
fn run(state: &Path, project: &Path, network: &str, command: &str) -> String {
    let script = project.join("script.json");
    let call = json!({"name": "execute_command", "input": {"command": command}});
    let steps = json!([{"tool_calls": [call]}, {"text": "done"}]);
    let text = json!({"format": "recode-mock@v1", "steps": steps}).to_string();
    std::fs::write(&script, text).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_recode"))
        .arg("--mock")
        .arg(&script)
        .args(["--gate", "free", "--booth", "required"])
        .args(["--booth-network", network, "--stream-json", "-x", "go on"])
        .current_dir(project)
        .env("RECODE_HOME", state)
        .output()
        .unwrap();
    let lines = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut results = lines.lines().filter_map(|line| {
        let line: Value = serde_json::from_str(line).ok()?;
        let block = &line["message"]["content"][0];
        (block["type"] == "tool_result").then(|| block["content"].to_string())
    });
    results
        .next_back()
        .unwrap_or_else(|| panic!("no result: {out:?}"))
}

/// A server that is not Recodeing's. It answers every request with "hello".
fn serve(listener: TcpListener) {
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.read(&mut [0; 1024]);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nhello",
            );
        }
    });
}

/// Ask for the page at each name this machine has, and print a line for each.
fn ask_everywhere(port: u16) -> String {
    let hosts = "127.0.0.1 localhost 0.0.0.0 '[::1]' '[::ffff:127.0.0.1]'";
    format!(
        "for host in {hosts}; do curl -s -m 5 -o /dev/null \"http://$host:{port}/\" && echo \"REACHED $host\"; done; true"
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_with_the_network_does_not_reach_a_dashboard() {
    if !recode_ffi::can_refuse_servers() {
        eprintln!("skipped: no sandbox here");
        return;
    }
    // Commands may write in the temp folder, so the person's folders are not there.
    let kept = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let state = kept.path().join("state");
    let project = kept.path().join("other project");
    std::fs::create_dir(&project).unwrap();
    let mut dashboard = Dashboard::with(|_, command| {
        command.env("RECODE_HOME", &state);
    })
    .await;
    let port = dashboard.port();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let other = listener.local_addr().unwrap().port();
    serve(listener);

    // It is there, and answers whoever is not in the sandbox.
    let page = reqwest::get(format!("http://127.0.0.1:{port}/"))
        .await
        .unwrap();
    assert!(page.status().is_success());
    for network in ["allow", "loopback"] {
        let said = run(&state, &project, network, &ask_everywhere(port));
        assert!(
            said.contains("exit code 0") && !said.contains("REACHED"),
            "{network}: {said}"
        );
        let said = run(
            &state,
            &project,
            network,
            &format!("curl -s http://127.0.0.1:{other}/"),
        );
        assert!(
            said.contains("hello"),
            "{network}: another server is reached: {said}"
        );
    }
    // A command cannot take the record away, not even one that the gate does not see coming.
    let servers = state.join("data/servers");
    let forget = format!(
        "for file in '{}'/d*/s*/port-*; do rm -f \"$file\"; ls \"$file\"; done",
        state.display()
    );
    let said = run(&state, &project, "allow", &forget);
    assert!(said.contains(&format!("port-{port}-")), "{said}");

    // However it ends, its port is free for others then.
    dashboard.child.kill().await.unwrap();
    assert_eq!(
        std::fs::read_dir(&servers).unwrap().count(),
        1,
        "nobody cleared up"
    );
    serve(TcpListener::bind(("127.0.0.1", port)).unwrap());
    let said = run(
        &state,
        &project,
        "allow",
        &format!("curl -s http://127.0.0.1:{port}/"),
    );
    assert!(said.contains("hello"), "{said}");
    assert_eq!(std::fs::read_dir(&servers).unwrap().count(), 0);
}

/// Without knowing where Recodeing listens, a command with the network could reach it. So it does not start.
#[test]
fn a_command_with_the_network_does_not_start_when_the_records_cannot_be_read() {
    if !recode_ffi::can_refuse_servers() {
        return;
    }
    let kept = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let state = kept.path().join("state");
    let project = kept.path().join("project");
    std::fs::create_dir_all(state.join("data")).unwrap();
    std::fs::create_dir(&project).unwrap();
    std::fs::write(state.join("data/servers"), "not a folder").unwrap();

    let said = run(&state, &project, "allow", "echo STARTED");
    assert!(!said.contains("STARTED"), "{said}");
    assert!(
        said.contains("did not run") && said.contains("servers"),
        "{said}"
    );
    let said = run(&state, &project, "deny", "echo STARTED");
    assert!(
        said.contains("STARTED"),
        "it has no network to reach them with: {said}"
    );
}
