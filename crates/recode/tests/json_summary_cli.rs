//! `--output-format json` end to end, with a scripted model: what the one JSON object says of a run.

use serde_json::{Value, json};

#[path = "common/project.rs"]
mod project;

use project::{Project, said};

const JSON: [&str; 2] = ["--output-format", "json"];

fn summary(project: &Project, steps: Value, more: &[&str]) -> Value {
    let args = [&JSON[..], more].concat();
    let output = project
        .turn_command("Say hello", steps, &args)
        .output()
        .unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{}", said(&output)))
}

#[test]
fn the_summary_names_the_model_that_was_used() {
    let project = Project::new();
    let hello = json!([{"text": "Hello."}]);

    let named = summary(&project, hello.clone(), &["--model", "fixture-model"]);
    assert_eq!(named["model"], "fixture-model", "{named}");
    assert_eq!(named["provider"], "anthropic", "{named}");

    let unnamed = summary(&project, hello, &["--provider", "deepseek"]);
    assert_eq!(unnamed["model"], "deepseek-flash", "{unnamed}");
}

/// An agent often says what it found, uses a tool, and then says what it did.
#[test]
fn what_the_agent_said_before_and_after_a_tool_stands_apart() {
    let project = Project::new();
    project.write("note.txt", "hello\n");
    let read = json!([{"name": "read_file", "input": {"path": "note.txt"}}]);
    let steps = json!([
        {"text": "The note is the right place.", "tool_calls": read},
        {"tool_calls": read},
        {"text": "It says hello."}
    ]);
    let summary = summary(&project, steps, &[]);
    assert_eq!(
        summary["text"],
        "The note is the right place.\n\nIt says hello."
    );
}

#[test]
fn the_summary_of_a_failed_run_names_the_model_too() {
    let project = Project::new();
    let declined = json!([{"text": "", "stop": {"reason": "refusal", "category": "cyber"}}]);

    let failed = summary(&project, declined, &["--model", "fixture-model"]);

    assert_eq!(failed["ok"], false, "{failed}");
    assert_eq!(failed["model"], "fixture-model", "{failed}");
}

/// One request with this many output tokens at a micro-dollar each. The model's name is not in
/// Recodeing's price table, so the script's own price holds.
fn priced(project: &Project, output: u64, more: &[&str]) -> (Value, String) {
    let script = json!({
        "format": "recode-mock@v1",
        "caps": {"vision": false, "tools": true, "efforts": [], "brisk": false,
                 "price": {"input": 0, "output": 1_000_000, "cache_read": 0, "cache_write": 0}},
        "steps": [{"text": "Hello.", "usage": {"input": 1, "output": output}}]
    });
    let file = project.home().join("priced.json");
    std::fs::write(&file, script.to_string()).unwrap();
    let mock = ["--mock", file.to_str().unwrap(), "--model", "offline"];
    let args = [&project::OPEN[..], &mock, &JSON, more, &["-x", "Say hello"]].concat();
    let done = project.recode(&args).output().unwrap();
    assert!(done.status.success(), "{}", said(&done));
    let summary = serde_json::from_slice(&done.stdout).unwrap();
    (summary, String::from_utf8(done.stderr).unwrap())
}

#[test]
fn a_run_that_goes_on_with_a_conversation_says_what_the_run_cost() {
    let project = Project::new();
    let (first, _) = priced(&project, 3_000, &[]);
    assert_eq!(first["usage"]["spent_micro_usd"], 3_000, "{first}");
    let whole = &first["usage"].get("take_spent_micro_usd");
    assert_eq!(*whole, None, "the run was the whole conversation: {first}");

    let id = project.takes().remove(0).to_string();
    let limited = ["--resume", &id, "--max-requests", "5"];
    let (second, line) = priced(&project, 20, &limited);

    let usage = &second["usage"];
    assert_eq!(usage["requests"], 1, "{second}");
    assert_eq!(usage["output_tokens"], 20, "{second}");
    assert_eq!(usage["spent_micro_usd"], 20, "{second}");
    assert_eq!(usage["take_spent_micro_usd"], 3_020, "{second}");
    assert!(line.contains("; cost: $0.000020]"), "{line}");
}

/// It takes three seconds to stop, and says in the file it is given that it was told to.
#[cfg(unix)]
const SLOW_TO_STOP: &str = r#"
import json, signal, sys, time

signal.signal(signal.SIGTERM, signal.SIG_IGN)
for raw in sys.stdin:
    message = json.loads(raw)
    if 'id' not in message:
        continue
    answer = {'jsonrpc': '2.0', 'id': message['id'], 'result': {}}
    if message['method'] == 'initialize':
        answer['result'] = {'protocolVersion': '2025-11-25', 'capabilities': {'tools': {}},
                            'serverInfo': {'name': 'fixture', 'version': '1'}}
    elif message['method'] == 'tools/list':
        answer['result'] = {'tools': [{'name': 'echo', 'description': 'Say it',
                                       'inputSchema': {'type': 'object'}}]}
    elif message['method'] == 'tools/call':
        answer['result'] = {'content': [{'type': 'text', 'text': 'echo'}]}
    elif message['method'] == 'server/discover':
        del answer['result']
        answer['error'] = {'code': -32601, 'message': 'unsupported'}
    print(json.dumps(answer), flush=True)
open(sys.argv[1], 'w').close()
time.sleep(3)
"#;

/// The turn is over and its summary printed, so there is no work left that could be stopped.
#[cfg(unix)]
#[test]
fn an_interrupt_after_the_summary_ends_the_program() {
    let project = Project::new();
    let server = project.home().join("server.py");
    std::fs::write(&server, SLOW_TO_STOP).unwrap();
    let config = project.home().join("recode-home/config");
    std::fs::create_dir_all(&config).unwrap();
    let settings = json!({"mcp": {"servers": {"local": {
        "command": "python3", "args": [server, project.root.join("stopping")]
    }}}});
    std::fs::write(config.join("settings.json"), settings.to_string()).unwrap();
    let steps = json!([
        {"tool_calls": [{"name": "mcp__local__echo", "input": {}}]},
        {"text": "Done."}
    ]);
    let args = [&JSON[..], &["--mcp-server", "local"]].concat();

    let run = project
        .turn_command("Say it", steps, &args)
        .spawn()
        .unwrap();
    project.wait_for("stopping");
    let interrupt = std::process::Command::new("kill")
        .args(["-INT", &run.id().to_string()])
        .status()
        .unwrap();
    let output = run.wait_with_output().unwrap();

    assert!(interrupt.success(), "{}", said(&output));
    let summary: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["text"], "Done.", "{summary}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("\n[interrupted]"), "{stderr}");
    assert!(!stderr.contains("interrupt requested"), "{stderr}");
}
