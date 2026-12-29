//! The personal Marrow preset through the real CLI, using a local stdio fixture.
#![cfg(unix)]

mod common;

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

// Match Marrow's offline discovery. A missing socket or denied escalation must stop
// before tools/call. No server, browser, network or user profile is needed.
const SERVER: &str = r#"#!/usr/bin/env python3
import json, os, sys
assert sys.argv[1:] == ['connect', 'recodeing']
assert 'MARROW_MASTER_KEY' not in os.environ
with open(os.path.join(os.environ['HOME'], 'log'), 'a', buffering=1) as log:
    print(os.environ['MARROW_SOCKET'], file=log)
    for line in sys.stdin:
        req = json.loads(line)
        if 'id' not in req:
            continue
        method = req.get('method')
        print(method, file=log)
        reply = {'id': req['id'], 'jsonrpc':'2.0'}
        if method == 'initialize':
            reply['result'] = {'protocolVersion':'2025-11-25','capabilities':{'tools':{}},
                               'serverInfo':{'name':'marrow','version':'0.4.0'}}
        elif method == 'tools/list':
            reply['result'] = {'tools': [{'name': n, 'inputSchema':{'type':'object'}}
                                        for n in ['stats','open','screenshot','policy_clear']]}
        else:
            reply['error'] = {'code':-32601, 'message':'unsupported'}
        print(json.dumps(reply), flush=True)
"#;

fn cli(dir: &Path) -> Command {
    let mut cmd = common::cli_in(dir);
    cmd.envs(common::home(dir))
        .env("RECODE_HOME", dir.join("home"))
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()));
    cmd
}

fn run(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn marrow_install_pins_path_and_leaves_manual_settings_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join("marrow");
    fs::write(&path, SERVER).unwrap();
    let args = ["mcp", "add", "marrow", "--json"];
    let missing = cli(dir).env("PATH", dir).args(args).output().unwrap();
    assert!(!missing.status.success());
    assert!(!dir.join("home/config/settings.json").exists());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let added = run(cli(dir)
        .env("MARROW_SOCKET", dir.join("missing"))
        .args(args));
    let added: Value = serde_json::from_str(&added).unwrap();
    assert_eq!(added["id"], "marrow");
    assert!(added["setup_hint"].as_str().unwrap().contains("marrowd"));
    let settings = dir.join("home/config/settings.json");
    let saved: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    let preset = &saved["mcp"]["servers"]["marrow"];
    assert_eq!(preset["command"], path.to_str().unwrap());
    assert_eq!(preset["args"], json!(["connect", "recodeing"]));
    assert_eq!(
        preset["env"],
        json!({"MARROW_SOCKET":"${MARROW_SOCKET:-/tmp/marrowd.sock}"})
    );
    assert!(!dir.join("log").exists());
    assert!(run(cli(dir).args(["mcp", "inspect", "marrow", "--personal"])).contains("marrow"));
    assert!(!dir.join("log").exists());
    run(cli(dir).args(["mcp", "remove", "marrow"]));
    let custom = r#"{"mcp":{"servers":{"marrow":{"command":"/opt/custom"}}}}"#;
    fs::write(&settings, custom).unwrap();
    assert!(!cli(dir).args(args).output().unwrap().status.success());
    assert_eq!(fs::read_to_string(settings).unwrap(), custom);
}

#[test]
fn marrow_offline_discovery_and_no_unapproved_tier_three_dispatch() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join("marrow");
    fs::write(&path, SERVER).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    run(cli(dir).args(["mcp", "add", "marrow"]));
    let script = dir.join("mock.json");
    let mock = |name: &str, input: Value| {
        fs::write(
            &script,
            json!({"format":"recode-mock@v1","steps":[
                {"tool_calls":[{"name":format!("mcp__marrow__{name}"),"input":input}]},
                {"text":"finished"}
            ]})
            .to_string(),
        )
        .unwrap();
        let mut cmd = cli(dir);
        cmd.env("MARROW_MASTER_KEY", "test-only")
            .args(common::pinned_modes(&[]))
            .args(["--no-save", "--mock"])
            .arg(&script)
            .args(["--stream-json", "--mcp-server", "marrow", "-x", "fixture"]);
        cmd
    };
    let reply = run(&mut mock("open", json!({"tier":"3"})));
    assert!(reply.contains("RECODE_MARROW_TIER3"), "{reply}");
    assert!(
        fs::read_to_string(dir.join("log"))
            .unwrap()
            .contains("/tmp/marrowd.sock")
    );
    let socket = dir.join("missing.sock");
    let reply = run(mock("stats", json!({})).env("MARROW_SOCKET", &socket));
    assert!(reply.contains("marrow doctor"), "{reply}");
    let reply = run(mock("screenshot", json!({}))
        .env("MARROW_SOCKET", &socket)
        .env("RECODE_MARROW_TIER3", "1"));
    assert!(reply.contains("marrow doctor"), "{reply}");
    let log = fs::read_to_string(dir.join("log")).unwrap();
    assert!(log.contains("tools/list"));
    assert!(log.contains(socket.to_str().unwrap()));
    assert!(!log.contains("tools/call"), "{log}");
}
