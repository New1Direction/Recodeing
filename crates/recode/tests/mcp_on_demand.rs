//! `--mcp-server` over two conversations: the first starts the server, the second only when one of
//! its tools is called.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::process::Command;

const SERVER: &str = r#"
import json, os, sys
log = open(os.path.join(os.path.dirname(__file__), 'log'), 'a', buffering=1)
log.write('started\n')
for raw in sys.stdin:
    message = json.loads(raw)
    if 'id' not in message:
        continue
    method, reply = message['method'], {'jsonrpc': '2.0', 'id': message['id']}
    if method == 'initialize':
        reply['result'] = {'protocolVersion': '2025-11-25', 'capabilities': {'tools': {}},
                           'serverInfo': {'name': 'fixture', 'version': '1'}}
    elif method == 'tools/list':
        reply['result'] = {'tools': [{'name': 'echo', 'inputSchema': {'type': 'object'}}]}
    elif method == 'tools/call':
        log.write('called\n')
        reply['result'] = {'content': [{'type': 'text', 'text': 'fixture result'}]}
    else:
        reply['error'] = {'code': -32601, 'message': 'unsupported'}
    print(json.dumps(reply), flush=True)
"#;

struct World(tempfile::TempDir);

impl World {
    fn new() -> Self {
        let world = World(tempfile::tempdir().unwrap());
        fs::create_dir(world.0.path().join("project")).unwrap();
        fs::write(world.0.path().join("server.py"), SERVER).unwrap();
        world.settings(json!({}));
        world
    }

    fn settings(&self, extra: Value) {
        let config = self.0.path().join("home/config");
        fs::create_dir_all(&config).unwrap();
        let server = json!({"command": "python3", "args": [self.0.path().join("server.py")]});
        let mut mcp = json!({"servers": {"local": server}});
        let more = extra.as_object().unwrap().clone();
        mcp.as_object_mut().unwrap().extend(more);
        let text = json!({"mcp": mcp}).to_string();
        fs::write(config.join("settings.json"), text).unwrap();
    }

    /// One conversation: what it printed, and what the server logged during it.
    fn converse(&self, calls_tool: bool) -> (String, String) {
        let mut steps = vec![json!({"text": "finished"})];
        if calls_tool {
            let call = json!({"name": "mcp__local__echo", "input": {}});
            steps.insert(0, json!({"tool_calls": [call]}));
        }
        let script = self.0.path().join("mock.json");
        let text = json!({"format": "recode-mock@v1", "steps": steps}).to_string();
        fs::write(&script, text).unwrap();
        let log = self.0.path().join("log");
        let _ = fs::remove_file(&log);
        let output = Command::new(env!("CARGO_BIN_EXE_recode"))
            .current_dir(self.0.path().join("project"))
            .env_clear()
            .env("HOME", self.0.path())
            .env("RECODE_HOME", self.0.path().join("home"))
            .env("PATH", "/usr/bin:/bin")
            .args(["--no-save", "--gate", "free", "--booth", "off"])
            .args(["--mcp-server", "local", "--stream-json", "--mock"])
            .arg(&script)
            .args(["-p", "go"])
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        let printed = String::from_utf8(output.stdout).unwrap();
        (printed, fs::read_to_string(log).unwrap_or_default())
    }
}

fn server_status(printed: &str) -> Value {
    let first: Value = serde_json::from_str(printed.lines().next().unwrap()).unwrap();
    first["mcp_servers"][0]["status"].clone()
}

#[test]
fn a_known_server_starts_when_its_tool_is_called() {
    let world = World::new();
    let (printed, log) = world.converse(false);
    assert_eq!(server_status(&printed), "connected");
    assert_eq!(log, "started\n");
    let (printed, log) = world.converse(false);
    assert_eq!(server_status(&printed), "on-demand");
    assert_eq!(log, "", "started although nothing called it");
    let (printed, log) = world.converse(true);
    assert!(printed.contains("fixture result"), "{printed}");
    assert_eq!(log, "started\ncalled\n");
    world.settings(json!({"start": "now"}));
    let (printed, log) = world.converse(false);
    assert_eq!(server_status(&printed), "connected");
    assert_eq!(log, "started\n");
}
