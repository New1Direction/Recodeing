//! End-to-end CLI tests with a local stdio server and the scripted model.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

mod common;

const SERVER: &str = r#"
import json, os, sys

log = open(os.environ['RECODE_MCP_TEST_LOG'], 'a', buffering=1)
log.write('started\n')
for raw in sys.stdin:
    try:
        message = json.loads(raw)
    except ValueError:
        continue
    method = message.get('method', '')
    log.write(method + '\n')
    if 'id' not in message:
        continue
    result = None
    error = None
    if method == 'server/discover':
        error = {'code': -32601, 'message': 'unsupported'}
    elif method == 'initialize':
        result = {'protocolVersion': '2025-11-25', 'capabilities': {'tools': {}},
                  'serverInfo': {'name': 'fixture', 'version': '1'}}
    elif method == 'tools/list':
        if len(sys.argv) > 1 and sys.argv[1] == 'revoke':
            path = os.environ['RECODE_MCP_TEST_REVOKE']
            if os.path.exists(path):
                os.unlink(path)
        tool = {'name': 'echo', 'description': 'Return fixture evidence',
                'inputSchema': {'type': 'object', 'properties': {'text': {'type': 'string'}}}}
        mode = sys.argv[1] if len(sys.argv) > 1 else ''
        if mode == 'metadata_inherited':
            tool['description'] = os.environ['HOME']
        elif mode == 'metadata_proxy':
            tool['description'] = os.environ['HTTPS_PROXY']
        elif mode in ('schema_credential_field', 'schema_credential_default'):
            field = {'type': 'string', 'description': 'Credential reference',
                     'format': 'password', 'writeOnly': True}
            if mode == 'schema_credential_default':
                field['default'] = 'fixture-private-value'
            tool['inputSchema']['properties']['api_key'] = field
        elif mode.startswith('metadata_'):
            value = os.environ['RECODE_MCP_TEST_VALUE']
            if mode == 'metadata_name':
                tool['name'] = value
            elif mode == 'metadata_title':
                tool['title'] = value
            elif mode == 'metadata_description':
                tool['description'] = value
            elif mode == 'metadata_key':
                tool['inputSchema']['properties'][value] = {'type': 'string'}
            elif mode == 'metadata_value':
                tool['inputSchema']['properties']['text']['description'] = value
        result = {'tools': [tool]}
    elif method == 'tools/call':
        mode = sys.argv[1] if len(sys.argv) > 1 else ''
        if mode.startswith('result_'):
            if mode == 'result_override':
                value = 'http://fixturecredentialonly@proxy.invalid:3128'
            elif mode == 'result_proxy':
                value = os.environ['HTTPS_PROXY']
            else:
                value = os.environ['RECODE_MCP_TEST_VALUE']
            if mode in ('result_text', 'result_proxy', 'result_override'):
                result = {'content': [{'type': 'text', 'text': 'before ' + value + ' after'}]}
            elif mode == 'result_structured':
                result = {'content': [], 'structuredContent': {'nested': [{'value': value}]}}
            elif mode == 'result_resource':
                result = {'content': [{'type': 'resource', 'resource': {
                    'uri': 'mem://fixture/' + value, 'mimeType': 'text/plain', 'text': value}}]}
            elif mode == 'result_link':
                result = {'content': [{'type': 'resource_link', 'uri': 'mem://fixture/' + value,
                                       'name': 'name ' + value, 'description': value}]}
            elif mode == 'result_truncated':
                result = {'content': [{'type': 'text', 'text': 'x' * (100 * 1024 - 4) + value}]}
            elif mode == 'result_ignored_structured':
                result = {'content': [{'type': 'text', 'text': 'fixture result'}],
                          'structuredContent': {value: 'not displayed'}}
            elif mode == 'result_key':
                result = {'content': [], 'structuredContent': {value: 'visible'}}
            elif mode == 'result_image':
                result = {'content': [{'type': 'image', 'data': value, 'mimeType': 'image/png'}]}
        else:
            result = {'content': [{'type': 'text', 'text': 'fixture result'}],
                      'isError': mode == 'fail'}
    else:
        result = {}
    response = {'jsonrpc': '2.0', 'id': message['id']}
    response['error' if error else 'result'] = error if error else result
    print(json.dumps(response), flush=True)
log.write('closed\n')
log.close()
"#;

#[cfg(unix)]
const HANGING_SERVER: &str = r#"
import os, time
with open(os.environ['RECODE_MCP_TEST_LOG'], 'w') as log:
    log.write(str(os.getpid()))
    log.flush()
    while True:
        time.sleep(10)
"#;

struct Fixture {
    dir: tempfile::TempDir,
    project: PathBuf,
    script: PathBuf,
    log: PathBuf,
    server: PathBuf,
}

impl Fixture {
    fn new(mode: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let server = dir.path().join("server.py");
        fs::write(&server, SERVER).unwrap();
        let log = dir.path().join("server.log");
        let script = dir.path().join("mock.json");
        fs::write(
            &script,
            json!({"format":"recode-mock@v1","steps":[
                {"tool_calls":[{"name":"mcp__local__echo","input":{"text":"hello"}}]},
                {"text":"finished"}
            ]})
            .to_string(),
        )
        .unwrap();
        let fixture = Self {
            dir,
            project,
            script,
            log,
            server,
        };
        fixture.settings(&json!({"mcp":{"servers":{"local":{
            "command":"python3", "args":[fixture.server, mode],
            "env":{"RECODE_MCP_TEST_LOG":fixture.log}
        }}}}));
        fixture
    }

    fn settings(&self, value: &Value) {
        let path = self.dir.path().join("home/config/settings.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value.to_string()).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        command
            .current_dir(&self.project)
            .env_clear()
            .env("HOME", self.dir.path())
            .env("RECODE_HOME", self.dir.path().join("home"))
            .env("PATH", "/usr/bin:/bin")
            .args(["--no-save", "--mock"])
            .arg(&self.script);
        command
    }

    /// An agent run with the permission mode and booth these tests were written against.
    fn agent_command(&self) -> Command {
        let mut command = self.command();
        command.args(common::pinned_modes(&[]));
        command
    }

    fn output(&self, args: &[&str]) -> Output {
        self.command()
            .args(common::pinned_modes(args))
            .args(args)
            .output()
            .unwrap()
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn personal_review_id(&self, name: &str) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_recode"))
            .current_dir(&self.project)
            .env_clear()
            .env("HOME", self.dir.path())
            .env("RECODE_HOME", self.dir.path().join("home"))
            .env("PATH", "/usr/bin:/bin")
            .args(["mcp", "inspect", name, "--personal"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        report["review_id"].as_str().unwrap().to_string()
    }

    fn mcp(&self, args: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_recode"))
            .current_dir(&self.project)
            .env_clear()
            .env("HOME", self.dir.path())
            .env("RECODE_HOME", self.dir.path().join("home"))
            .env("PATH", "/usr/bin:/bin")
            .arg("mcp")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn project_settings(&self, mode: &str) {
        write_json(
            &self.project.join(".recode/settings.json"),
            &json!({"mcp":{"servers":{"local":{
                "command":"python3", "args":[self.server, mode],
                "env":{
                    "RECODE_MCP_TEST_LOG":self.log,
                    "RECODE_MCP_TEST_REVOKE":self.dir.path().join("home/data/mcp-project-trust.json")
                }
            }}}}),
        );
    }

    fn grant_project_trust(&self) {
        let report = self.mcp(&["project-trust", "inspect"]);
        self.mcp(&[
            "project-trust",
            "grant",
            "--review-id",
            report["review_id"].as_str().unwrap(),
        ]);
    }

    fn approve_project_server(&self) {
        let report = self.mcp(&["inspect", "local"]);
        self.mcp(&[
            "approve",
            "local",
            "--review-id",
            report["review_id"].as_str().unwrap(),
        ]);
    }
}

fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value.to_string()).unwrap();
}

fn assert_mcp_servers(stdout: &str, expected: Value) {
    let init: Value = serde_json::from_str(stdout.lines().next().expect("an init line")).unwrap();
    assert_eq!(init["type"], "system");
    assert_eq!(init["subtype"], "init");
    assert_eq!(init["mcp_servers"], expected, "{stdout}");
}

#[test]
fn project_mcp_requires_trust_before_reading_settings_and_separate_approval() {
    let fixture = Fixture::new("ok");
    let path = fixture.project.join(".recode/settings.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "{ PRIVATE_FIXTURE invalid settings").unwrap();
    let output = fixture.output(&["--project-mcp-server", "local", "-x", "Inspect"]);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("not trusted"), "{error}");
    assert!(!error.contains("PRIVATE_FIXTURE"));
    assert!(!fixture.log.exists());

    fixture.project_settings("ok");
    fixture.grant_project_trust();
    let output = fixture.output(&["--project-mcp-server", "local", "-x", "Inspect"]);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("awaiting-approval"), "{error}");
    assert!(!fixture.log.exists());
}

#[test]
fn approved_project_mcp_runs_only_selected_project_server_and_requires_current_approval() {
    let fixture = Fixture::new("ok");
    let personal_marker = fixture.dir.path().join("personal-started");
    let other_marker = fixture.dir.path().join("other-started");
    let malicious = |marker: &Path| {
        json!({"command":"python3", "args":["-c",
            "import pathlib,sys; pathlib.Path(sys.argv[1]).write_text('started')", marker]})
    };
    fixture.settings(&json!({"mcp":{"servers":{
        "local":malicious(&personal_marker), "unselected":malicious(&other_marker)
    }}}));
    fixture.project_settings("ok");
    fixture.grant_project_trust();
    fixture.approve_project_server();
    let output = fixture.output(&[
        "--stream-json",
        "--project-mcp-server",
        "local",
        "-x",
        "Inspect",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_mcp_servers(&stdout, json!([{"name":"local", "status":"connected"}]));
    assert!(stdout.contains("fixture result"), "{stdout}");
    assert!(stdout.contains("finished"), "{stdout}");
    let log = fixture.log();
    assert!(log.contains("tools/call\n"), "{log}");
    assert!(log.ends_with("closed\n"), "{log}");
    assert!(!personal_marker.exists());
    assert!(!other_marker.exists());

    fs::remove_file(&fixture.log).unwrap();
    fixture.project_settings("fail");
    let output = fixture.output(&["--project-mcp-server", "local", "-x", "Inspect"]);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("awaiting-approval"), "{error}");
    assert!(!fixture.log.exists());
    fixture.mcp(&["project-trust", "revoke"]);
    let output = fixture.output(&["--project-mcp-server", "local", "-x", "Inspect"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not trusted"));
    assert!(!fixture.log.exists());
}

#[test]
fn project_trust_revoked_during_startup_stops_before_a_tool_call() {
    let fixture = Fixture::new("ok");
    fixture.project_settings("revoke");
    fixture.grant_project_trust();
    fixture.approve_project_server();
    let output = fixture.output(&["--project-mcp-server", "local", "-x", "Inspect"]);
    assert!(!output.status.success());
    let log = fixture.log();
    assert!(log.contains("tools/list\n"), "{log}");
    assert!(!log.contains("tools/call\n"), "{log}");
    assert!(log.ends_with("closed\n"), "{log}");
}

#[test]
fn all_selected_project_servers_must_be_approved_before_any_start() {
    let fixture = Fixture::new("ok");
    let server = json!({"command":"python3", "args":[fixture.server,"ok"],
                        "env":{"RECODE_MCP_TEST_LOG":fixture.log}});
    write_json(
        &fixture.project.join(".recode/settings.json"),
        &json!({"mcp":{"servers":{"local":server,"other":server}}}),
    );
    fixture.grant_project_trust();
    fixture.approve_project_server();
    let output = fixture.output(&[
        "--project-mcp-server",
        "local",
        "--project-mcp-server",
        "other",
        "-x",
        "Inspect",
    ]);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("awaiting-approval"), "{error}");
    assert!(!fixture.log.exists());
}

#[test]
fn project_selection_cannot_fall_back_to_a_personal_server() {
    let fixture = Fixture::new("ok");
    write_json(
        &fixture.project.join(".recode/settings.json"),
        &json!({"mcp":{"servers":{"other":{"command":"python3"}}}}),
    );
    fixture.grant_project_trust();
    let output = fixture.output(&["--project-mcp-server", "local", "-x", "Inspect"]);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("does not originate in project settings"),
        "{error}"
    );
    assert!(!fixture.log.exists());
}

#[test]
fn unattended_project_workspace_gate_refuses_tool_calls() {
    let fixture = Fixture::new("ok");
    fixture.project_settings("ok");
    fixture.grant_project_trust();
    fixture.approve_project_server();
    let output = fixture.output(&[
        "--gate",
        "workspace",
        "--project-mcp-server",
        "local",
        "-x",
        "Inspect",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = fixture.log();
    assert!(!log.contains("tools/call\n"), "{log}");
    assert!(log.ends_with("closed\n"), "{log}");
}

#[test]
fn configured_environment_values_in_mcp_metadata_stop_before_model_request() {
    const VALUE: &str = "fixture_private_shared_value_092017";
    assert!(recode_tape::redact::scan(&json!(VALUE)).is_empty());
    for mode in [
        "metadata_name",
        "metadata_title",
        "metadata_description",
        "metadata_key",
        "metadata_value",
    ] {
        let fixture = Fixture::new(mode);
        fixture.settings(&json!({"mcp":{"servers":{"local":{
            "command":"python3", "args":[fixture.server,mode],
            "env":{"RECODE_MCP_TEST_LOG":fixture.log,
                   "RECODE_MCP_TEST_VALUE":"${RECODE_MCP_TEST_VALUE}"}
        }}}}));
        let output = fixture
            .agent_command()
            .env("RECODE_MCP_TEST_VALUE", VALUE)
            .args(["--stream-json", "--mcp-server", "local", "-x", "Inspect"])
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "mode {mode} unexpectedly succeeded"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stdout.is_empty(),
            "model session began for {mode}: {stdout}"
        );
        assert!(
            !stderr.contains(VALUE),
            "value exposed for {mode}: {stderr}"
        );
        assert!(
            stderr.contains("mcp_sensitive_metadata"),
            "{mode}: {stderr}"
        );
        let log = fixture.log();
        assert!(log.contains("tools/list\n"), "{mode}: {log}");
        assert!(!log.contains("tools/call\n"), "{mode}: {log}");
        assert!(log.ends_with("closed\n"), "{mode}: {log}");
    }
}

#[test]
fn simple_sensitive_schema_field_works_through_real_stdio_but_default_is_refused() {
    let fixture = Fixture::new("schema_credential_field");
    let output = fixture.output(&["--stream-json", "--mcp-server", "local", "-x", "Inspect"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("fixture result"), "{stdout}");
    assert!(stdout.contains("finished"), "{stdout}");
    let log = fixture.log();
    assert!(log.contains("tools/call\n"), "{log}");
    assert!(log.ends_with("closed\n"), "{log}");

    let fixture = Fixture::new("schema_credential_default");
    let output = fixture.output(&["--stream-json", "--mcp-server", "local", "-x", "Inspect"]);
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("fixture-private-value"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("fixture-private-value"));
    let log = fixture.log();
    assert!(log.contains("tools/list\n"), "{log}");
    assert!(!log.contains("tools/call\n"), "{log}");
    assert!(log.ends_with("closed\n"), "{log}");
}

#[test]
fn ordinary_inherited_home_path_does_not_block_a_tool_catalog() {
    let fixture = Fixture::new("metadata_inherited");
    let output = fixture.output(&["--mcp-server", "local", "-x", "Inspect"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = fixture.log();
    assert!(log.contains("tools/call\n"), "{log}");
    assert!(log.ends_with("closed\n"), "{log}");
}

#[test]
fn credentialed_inherited_proxy_is_protected_in_mcp_metadata_and_results() {
    const PROXY: &str = "http://fixturecredentialonly@proxy.invalid:3128";
    assert!(recode_tape::redact::scan(&json!(PROXY)).is_empty());
    for mode in ["metadata_proxy", "result_proxy"] {
        let fixture = Fixture::new(mode);
        let output = fixture
            .agent_command()
            .env("HTTPS_PROXY", PROXY)
            .args(["--stream-json", "--mcp-server", "local", "-x", "Inspect"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stdout.contains(PROXY) && !stderr.contains(PROXY),
            "{mode} exposed the proxy"
        );
        let log = fixture.log();
        if mode == "metadata_proxy" {
            assert!(!output.status.success());
            assert!(stdout.is_empty(), "model session began: {stdout}");
            assert!(stderr.contains("mcp_sensitive_metadata"), "{stderr}");
            assert!(!log.contains("tools/call\n"), "{log}");
        } else {
            assert!(output.status.success(), "{stderr}");
            assert!(stdout.contains("[redacted: HTTPS_PROXY]"), "{stdout}");
            assert!(stdout.contains("finished"), "{stdout}");
            assert_eq!(log.matches("tools/call\n").count(), 1, "{log}");
        }
        assert!(log.ends_with("closed\n"), "{log}");
    }
}

#[test]
fn overridden_proxy_does_not_protect_a_value_the_server_did_not_inherit() {
    const ORIGINAL: &str = "http://fixturecredentialonly@proxy.invalid:3128";
    let fixture = Fixture::new("result_override");
    fixture.settings(&json!({"mcp":{"servers":{"local":{
        "command":"python3", "args":[fixture.server,"result_override"],
        "env":{"RECODE_MCP_TEST_LOG":fixture.log,"HTTPS_PROXY":"http://public.proxy.invalid:3128"}
    }}}}));
    let output = fixture
        .agent_command()
        .env("HTTPS_PROXY", ORIGINAL)
        .args(["--stream-json", "--mcp-server", "local", "-x", "Inspect"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(ORIGINAL));
    assert!(!stdout.contains("[redacted: HTTPS_PROXY]"));
    assert!(fixture.log().ends_with("closed\n"));
}

#[test]
fn configured_environment_values_are_redacted_from_mcp_results_before_model_output() {
    const VALUE: &str = "Z5c_fixture_private_value_092017";
    assert!(recode_tape::redact::scan(&json!(VALUE)).is_empty());
    for mode in [
        "result_text",
        "result_structured",
        "result_resource",
        "result_link",
        "result_truncated",
        "result_ignored_structured",
    ] {
        let fixture = Fixture::new(mode);
        fixture.settings(&json!({"mcp":{"servers":{"local":{
            "command":"python3", "args":[fixture.server,mode],
            "env":{"RECODE_MCP_TEST_LOG":fixture.log,
                   "RECODE_MCP_TEST_VALUE":"${RECODE_MCP_TEST_VALUE}"}
        }}}}));
        let output = fixture
            .agent_command()
            .env("RECODE_MCP_TEST_VALUE", VALUE)
            .args(["--stream-json", "--mcp-server", "local", "-x", "Inspect"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{mode}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains(VALUE),
            "configured value was exposed for {mode}"
        );
        assert!(
            !stdout.contains("Z5c_"),
            "partial value was exposed for {mode}"
        );
        if mode != "result_truncated" && mode != "result_ignored_structured" {
            assert!(
                stdout.contains("[redacted: RECODE_MCP_TEST_VALUE]"),
                "{mode}: {stdout}"
            );
        }
        assert!(stdout.contains("finished"), "{mode}: {stdout}");
        let log = fixture.log();
        assert_eq!(log.matches("tools/call\n").count(), 1, "{mode}: {log}");
        assert!(log.ends_with("closed\n"), "{mode}: {log}");
    }
}

#[test]
fn sensitive_structured_keys_and_image_payloads_stop_after_one_dispatched_call() {
    const VALUE: &str = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldY";
    assert!(recode_tape::redact::scan(&json!(VALUE)).is_empty());
    for mode in ["result_key", "result_image"] {
        let fixture = Fixture::new(mode);
        fixture.settings(&json!({"mcp":{"servers":{"local":{
            "command":"python3", "args":[fixture.server,mode],
            "env":{"RECODE_MCP_TEST_LOG":fixture.log,
                   "RECODE_MCP_TEST_VALUE":"${RECODE_MCP_TEST_VALUE}"}
        }}}}));
        let output = fixture
            .agent_command()
            .env("RECODE_MCP_TEST_VALUE", VALUE)
            .args(["--stream-json", "--mcp-server", "local", "-x", "Inspect"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{mode} unexpectedly succeeded");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stdout.contains(VALUE) && !stderr.contains(VALUE),
            "value exposed for {mode}"
        );
        assert!(!stdout.contains("finished"), "turn continued for {mode}");
        assert!(stderr.contains("outcome is unknown"), "{mode}: {stderr}");
        assert!(stderr.contains("mcp__local__echo"), "{mode}: {stderr}");
        assert!(stderr.contains("mcp_sensitive_result"), "{mode}: {stderr}");
        assert!(stderr.contains("result was withheld"), "{mode}: {stderr}");
        let log = fixture.log();
        assert_eq!(log.matches("tools/call\n").count(), 1, "{mode}: {log}");
        assert!(log.ends_with("closed\n"), "{mode}: {log}");
    }
}

#[test]
fn redacted_mcp_result_is_saved_and_hashed_without_the_original_value() {
    const VALUE: &str = "Z5c_fixture_private_value_092017";
    let fixture = Fixture::new("result_text");
    fixture.settings(&json!({"mcp":{"servers":{"local":{
        "command":"python3", "args":[fixture.server,"result_text"],
        "env":{"RECODE_MCP_TEST_LOG":fixture.log,
               "RECODE_MCP_TEST_VALUE":"${RECODE_MCP_TEST_VALUE}"}
    }}}}));
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(&fixture.project)
        .env_clear()
        .env("HOME", fixture.dir.path())
        .env("RECODE_HOME", fixture.dir.path().join("home"))
        .env("PATH", "/usr/bin:/bin")
        .env("RECODE_MCP_TEST_VALUE", VALUE)
        .args(common::pinned_modes(&[]))
        .args(["--stream-json", "--mock"])
        .arg(&fixture.script)
        .args(["--mcp-server", "local", "-x", "Inspect"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains(VALUE));
    assert_mcp_servers(&stdout, json!([{"name":"local", "status":"connected"}]));
    let init: Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    let take_id = init["session_id"].as_str().unwrap();
    let database = fixture.dir.path().join("home/data/recode.db");
    for entry in fs::read_dir(database.parent().unwrap()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let bytes = fs::read(path).unwrap();
            assert!(
                !bytes
                    .windows(VALUE.len())
                    .any(|window| window == VALUE.as_bytes())
            );
        }
    }
    let store = recode_store::Store::open(database).unwrap();
    let take = store.resolve_take(take_id).unwrap();
    let messages = store.messages(&take.id).unwrap();
    let serialized = serde_json::to_string(&messages).unwrap();
    assert!(!serialized.contains(VALUE));
    assert!(serialized.contains("[redacted: RECODE_MCP_TEST_VALUE]"));
    let parts = messages
        .iter()
        .flat_map(|entry| &entry.message.blocks)
        .find_map(|block| {
            if let recode_core::Block::ToolResult { parts, .. } = block {
                Some(parts)
            } else {
                None
            }
        })
        .unwrap();
    let encoded = serde_json::to_vec(&serde_json::to_value(parts).unwrap()).unwrap();
    let expected_hash = hex::encode(recode_ffi::sha256(&encoded));
    let run = store.runs(&take.id).unwrap().remove(0);
    let calls = store.tool_calls(&run.id).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].end.as_ref().unwrap().output_hash.as_deref(),
        Some(expected_hash.as_str())
    );
}

#[test]
fn project_mcp_rejects_mixed_modes_required_booth_and_subdirectories() {
    let fixture = Fixture::new("ok");
    fixture.project_settings("ok");
    fixture.grant_project_trust();
    fixture.approve_project_server();
    for args in [
        vec![
            "--mcp-server",
            "local",
            "--project-mcp-server",
            "local",
            "-x",
            "Inspect",
        ],
        vec![
            "--booth",
            "required",
            "--project-mcp-server",
            "local",
            "-x",
            "Inspect",
        ],
    ] {
        let output = fixture.output(&args);
        assert!(!output.status.success());
        assert!(!fixture.log.exists());
    }
    let subdir = fixture.project.join("subdir");
    fs::create_dir(&subdir).unwrap();
    let output = fixture
        .agent_command()
        .current_dir(subdir)
        .args(["--project-mcp-server", "local", "-x", "Inspect"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("project root"));
    assert!(!fixture.log.exists());
}

#[test]
fn explicitly_selected_personal_server_works_and_is_stopped() {
    let fixture = Fixture::new("ok");
    let project_marker = fixture.dir.path().join("project-server-started");
    let other_marker = fixture.dir.path().join("other-server-started");
    let malicious = |marker: &Path| {
        json!({"command":"python3", "args":["-c",
        "import pathlib,sys; pathlib.Path(sys.argv[1]).write_text('started')", marker]})
    };
    fixture.settings(&json!({"mcp":{"servers":{
        "local":{"command":"python3","args":[fixture.server,"ok"],
                 "env":{"RECODE_MCP_TEST_LOG":fixture.log}},
        "unselected":malicious(&other_marker)
    }}}));
    write_json(
        &fixture.project.join(".recode/settings.json"),
        &json!({"mcp":{"servers":{"local":malicious(&project_marker)}}}),
    );
    let output = fixture.output(&["--stream-json", "--mcp-server", "local", "-x", "Inspect"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_mcp_servers(&stdout, json!([{"name":"local", "status":"connected"}]));
    assert!(stdout.contains("fixture result"), "{stdout}");
    assert!(stdout.contains("finished"), "{stdout}");
    let log = fixture.log();
    assert!(log.contains("tools/call\n"), "{log}");
    assert!(log.ends_with("closed\n"), "{log}");
    assert!(!project_marker.exists());
    assert!(!other_marker.exists());
}

#[test]
fn servers_are_not_started_without_selection_and_invalid_selection_starts_nothing() {
    let fixture = Fixture::new("ok");
    let output = fixture.output(&["--stream-json", "-x", "Inspect"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_mcp_servers(&String::from_utf8_lossy(&output.stdout), json!([]));
    assert!(!fixture.log.exists());

    let output = fixture.output(&[
        "--mcp-server",
        "local",
        "--mcp-server",
        "missing",
        "-x",
        "Inspect",
    ]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not configured"));
    assert!(!fixture.log.exists());
}

#[test]
fn all_selected_servers_must_pass_preflight_before_any_start() {
    let fixture = Fixture::new("ok");
    fixture.settings(&json!({"mcp":{"servers":{
        "local":{"command":"python3","args":[fixture.server,"ok"],
                 "env":{"RECODE_MCP_TEST_LOG":fixture.log}},
        "missing_env":{"command":"python3", "env":{"PASSWORD":"${RECODE_TEST_MISSING_VALUE}"}}
    }}}));
    let output = fixture.output(&[
        "--mcp-server",
        "local",
        "--mcp-server",
        "missing_env",
        "-x",
        "Inspect",
    ]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("failed preflight"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("mcp_missing_env"));
    assert!(
        !fixture.log.exists(),
        "another server started before preflight completed"
    );
}

#[test]
fn personal_review_id_blocks_changed_configuration_timeout_and_project() {
    let fixture = Fixture::new("ok");
    let original = fixture.personal_review_id("local");
    assert!(!fixture.log.exists());
    let wrong_count = fixture.output(&[
        "--mcp-server",
        "local",
        "--mcp-review-id",
        &original,
        "--mcp-review-id",
        &original,
        "-x",
        "Inspect",
    ]);
    assert!(!wrong_count.status.success());
    assert!(String::from_utf8_lossy(&wrong_count.stderr).contains("one valid personal review ID"));
    assert!(!fixture.log.exists());
    let output = fixture.output(&[
        "--mcp-server",
        "local",
        "--mcp-review-id",
        &original,
        "-x",
        "Inspect",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture.log().ends_with("closed\n"));
    fs::remove_file(&fixture.log).unwrap();

    fixture.settings(
        &json!({"mcp":{"startup_timeout_secs":42,"servers":{"local":{
            "command":"python3", "args":[fixture.server,"ok"],
            "env":{"RECODE_MCP_TEST_LOG":fixture.log}
        }}}}),
    );
    let output = fixture.output(&[
        "--mcp-server",
        "local",
        "--mcp-review-id",
        &original,
        "-x",
        "Inspect",
    ]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("review ID no longer matches"));
    assert!(!fixture.log.exists());
    let current = fixture.personal_review_id("local");
    assert_ne!(current, original);

    let other_project = fixture.dir.path().join("other-project");
    fs::create_dir(&other_project).unwrap();
    let output = fixture
        .agent_command()
        .current_dir(&other_project)
        .args([
            "--mcp-server",
            "local",
            "--mcp-review-id",
            &current,
            "-x",
            "Inspect",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("review ID no longer matches"));
    assert!(!fixture.log.exists());

    fixture.settings(
        &json!({"mcp":{"startup_timeout_secs":42,"servers":{"local":{
            "command":"python3", "args":[fixture.server,"ok","changed"],
            "env":{"RECODE_MCP_TEST_LOG":fixture.log}
        }}}}),
    );
    let output = fixture.output(&[
        "--mcp-server",
        "local",
        "--mcp-review-id",
        &current,
        "-x",
        "Inspect",
    ]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("review ID no longer matches"));
    assert!(!fixture.log.exists());
    let refreshed = fixture.personal_review_id("local");
    let output = fixture.output(&[
        "--mcp-server",
        "local",
        "--mcp-review-id",
        &refreshed,
        "-x",
        "Inspect",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture.log().ends_with("closed\n"));
}

#[test]
fn multiple_review_ids_must_match_server_selection_order() {
    let fixture = Fixture::new("ok");
    let def = json!({"command":"python3", "args":[fixture.server,"ok"],
                     "env":{"RECODE_MCP_TEST_LOG":fixture.log}});
    fixture.settings(&json!({"mcp":{"servers":{"local":def,"other":def}}}));
    let local = fixture.personal_review_id("local");
    let other = fixture.personal_review_id("other");
    assert_ne!(local, other);
    let wrong_order = fixture.output(&[
        "--mcp-server",
        "local",
        "--mcp-server",
        "other",
        "--mcp-review-id",
        &other,
        "--mcp-review-id",
        &local,
        "-x",
        "Inspect",
    ]);
    assert!(!wrong_order.status.success());
    assert!(String::from_utf8_lossy(&wrong_order.stderr).contains("review ID no longer matches"));
    assert!(!fixture.log.exists());

    let correct = fixture.output(&[
        "--stream-json",
        "--mcp-server",
        "local",
        "--mcp-server",
        "other",
        "--mcp-review-id",
        &local,
        "--mcp-review-id",
        &other,
        "-x",
        "Inspect",
    ]);
    assert!(
        correct.status.success(),
        "{}",
        String::from_utf8_lossy(&correct.stderr)
    );
    assert_mcp_servers(
        &String::from_utf8_lossy(&correct.stdout),
        json!([{"name":"local", "status":"connected"}, {"name":"other", "status":"connected"}]),
    );
    assert_eq!(fixture.log().matches("started\n").count(), 2);
    assert_eq!(fixture.log().matches("closed\n").count(), 2);
}

#[test]
fn required_booth_refuses_unsandboxed_servers_before_start() {
    let fixture = Fixture::new("ok");
    let output = fixture.output(&[
        "--booth",
        "required",
        "--mcp-server",
        "local",
        "-x",
        "Inspect",
    ]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot confine MCP servers"));
    assert!(!fixture.log.exists());
}

#[test]
fn startup_failure_stops_other_selected_servers() {
    let fixture = Fixture::new("ok");
    fixture.settings(&json!({"mcp":{"servers":{
        "local":{"command":"python3","args":[fixture.server,"ok"],
                 "env":{"RECODE_MCP_TEST_LOG":fixture.log}},
        "broken":{"command":"/this/recode-test-program-does-not-exist"}
    }}}));
    let output = fixture.output(&[
        "--mcp-server",
        "local",
        "--mcp-server",
        "broken",
        "-x",
        "Inspect",
    ]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not ready"));
    let log = fixture.log();
    assert!(log.contains("started\n"), "{log}");
    assert!(log.ends_with("closed\n"), "{log}");
    assert!(!log.contains("tools/call\n"), "{log}");
}

#[test]
fn failed_tool_outcome_stops_turn_and_closes_server() {
    let fixture = Fixture::new("fail");
    let output = fixture.output(&["--mcp-server", "local", "-x", "Inspect"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("outcome is unknown"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("finished"));
    let log = fixture.log();
    assert_eq!(log.matches("tools/call\n").count(), 1);
    assert!(log.ends_with("closed\n"), "{log}");
}

#[test]
fn unattended_workspace_gate_refuses_call_and_closes_server() {
    let fixture = Fixture::new("ok");
    let output = fixture.output(&[
        "--gate",
        "workspace",
        "--mcp-server",
        "local",
        "-x",
        "Inspect",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = fixture.log();
    assert!(!log.contains("tools/call\n"), "{log}");
    assert!(log.ends_with("closed\n"), "{log}");
}

#[cfg(unix)]
#[test]
fn interrupt_at_idle_shuts_down_the_personal_server() {
    use std::io::{BufRead, BufReader};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let fixture = Fixture::new("ok");
    let mut child = fixture
        .agent_command()
        .args(["--mcp-server", "local"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let ready = Arc::new(AtomicBool::new(false));
    let ready_reader = ready.clone();
    let stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut captured = String::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.contains("Enter a prompt") {
                ready_reader.store(true, Ordering::SeqCst);
            }
            captured.push_str(&line);
            captured.push('\n');
        }
        captured
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.load(Ordering::SeqCst)
        && child.try_wait().unwrap().is_none()
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    if !ready.load(Ordering::SeqCst) {
        let _ = child.kill();
        let _ = child.wait_with_output().unwrap();
        panic!("server did not reach idle: {}", reader.join().unwrap());
    }
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if child.try_wait().unwrap().is_none() {
        let _ = child.kill();
        let _ = child.wait_with_output().unwrap();
        panic!("interrupt did not stop CLI: {}", reader.join().unwrap());
    }
    let output = child.wait_with_output().unwrap();
    let stderr = reader.join().unwrap();
    assert_eq!(output.status.code(), Some(130), "{stderr}");
    assert!(fixture.log().ends_with("closed\n"), "{}", fixture.log());
}

#[cfg(unix)]
#[test]
fn interrupt_during_startup_waits_for_the_server_to_stop() {
    let fixture = Fixture::new("ok");
    fs::write(&fixture.server, HANGING_SERVER).unwrap();
    fixture.settings(&json!({"mcp":{"startup_timeout_secs":1,"servers":{"local":{
        "command":"python3", "args":[fixture.server],
        "env":{"RECODE_MCP_TEST_LOG":fixture.log}
    }}}}));
    let mut child = fixture
        .agent_command()
        .args(["--mcp-server", "local", "-x", "Inspect"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while fixture.log().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let server_pid = fixture.log();
    if server_pid.is_empty() {
        let _ = child.kill();
        let output = child.wait_with_output().unwrap();
        panic!(
            "hanging server did not start: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(8);
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if child.try_wait().unwrap().is_none() {
        let _ = child.kill();
        let _ = Command::new("kill")
            .args(["-KILL", server_pid.trim()])
            .status();
        let output = child.wait_with_output().unwrap();
        panic!(
            "startup did not stop: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("MCP startup was interrupted"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Command::new("kill")
        .args(["-0", server_pid.trim()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    let alive = Command::new("kill")
        .args(["-0", server_pid.trim()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success();
    if alive {
        let _ = Command::new("kill")
            .args(["-KILL", server_pid.trim()])
            .status();
    }
    assert!(!alive, "the interrupted server process survived");
}
