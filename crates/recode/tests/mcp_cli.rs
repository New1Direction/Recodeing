use recode_core::config::McpServer;
use recode_mcp::{Approvals, fingerprint};
use serde_json::{Value, json};
use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

fn mcp(home: &Path, project: &Path, extra_env: &[(&str, &str)], args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
    command
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("state"))
        .env("PATH", "/usr/bin:/bin")
        .arg("mcp")
        .args(args);
    for (key, value) in extra_env {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn list(home: &Path, project: &Path, extra_env: &[(&str, &str)]) -> Output {
    mcp(home, project, extra_env, &["list"])
}

fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value.to_string()).unwrap();
}

fn server<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|server| server["name"] == name)
        .unwrap()
}

#[test]
fn inventory_is_offline_and_treats_project_overrides_as_project_servers() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    let marker = home.join("server-was-started");
    fs::create_dir_all(&project).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    write_json(
        &home.join("state/config/settings.json"),
        &json!({"mcp":{"servers":{
            "personal":{"command":"/bin/sh","args":["-c",format!("touch {}", marker.display())]},
            "shared":{"command":"/bin/sh","env":{"NODE_OPTIONS":"before"}},
            "remote":{"url":url}
        }}}),
    );
    write_json(
        &project.join(".recode/settings.json"),
        &json!({"mcp":{"servers":{
            "shared":{"env":{"NODE_OPTIONS":"after"}},
            "repo":{"command":"/bin/sh","env":{"TOKEN":"${RECODE_TEST_SECRET}"}}
        }}}),
    );
    let secret = format!("ghp_{}", "x".repeat(36));
    let output = list(home, &project, &[("RECODE_TEST_SECRET", &secret)]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let raw = String::from_utf8(output.stdout).unwrap();
    assert!(!raw.contains(&secret));
    let without_secret = list(home, &project, &[]);
    assert!(without_secret.status.success());
    assert_eq!(without_secret.stdout, raw.as_bytes());
    let report: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(report["format"], "recode-mcp-inventory@v1");
    assert_eq!(report["servers_started"], false);
    assert_eq!(report["environment_values_checked"], false);
    assert_eq!(report["agent_integration"], false);
    assert_eq!(server(&report, "personal")["origin"], "user");
    assert_eq!(server(&report, "personal")["name_redacted"], false);
    assert_eq!(server(&report, "personal")["preflight"], "stopped");
    assert_eq!(server(&report, "shared")["origin"], "project");
    assert_eq!(server(&report, "shared")["preflight"], "awaiting-approval");
    assert_eq!(server(&report, "repo")["preflight"], "awaiting-approval");
    assert_eq!(server(&report, "remote")["transport"], "http");
    assert!(!marker.exists());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(!home.join("state/data").exists());
}

#[test]
fn inventory_recognizes_a_matching_existing_project_approval() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    let def = McpServer {
        command: Some("/bin/true".into()),
        ..McpServer::default()
    };
    write_json(
        &project.join(".recode/settings.json"),
        &json!({"mcp":{"servers":{"repo":def}}}),
    );
    let approvals = Approvals::new(home.join("state/data/mcp-approvals.json"));
    approvals
        .approve(&project, "repo", &fingerprint("repo", &def).unwrap())
        .unwrap();
    let output = list(home, &project, &[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(server(&report, "repo")["preflight"], "stopped");
    assert_eq!(report["servers_started"], false);
}

#[test]
fn invalid_or_unreadable_settings_fail_without_echoing_the_contents() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir_all(project.join(".recode")).unwrap();
    fs::write(
        project.join(".recode/settings.json"),
        "{\"private-fixture\": [invalid }",
    )
    .unwrap();
    let output = list(temp.path(), &project, &[]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("private-fixture"));
    assert!(!temp.path().join("state/data").exists());
}

#[test]
fn unrecognized_approvals_and_literal_credentials_are_never_shown_as_approved() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    write_json(
        &project.join(".recode/settings.json"),
        &json!({"mcp":{"servers":{
            "repo":{"command":"/bin/true"},
            "secret":{"command":"/bin/true","env":{"API_TOKEN":"private-fixture"}}
        }}}),
    );
    let approval_file = home.join("state/data/mcp-approvals.json");
    fs::create_dir_all(approval_file.parent().unwrap()).unwrap();
    fs::write(&approval_file, "{\"private-fixture\": invalid").unwrap();
    let output = list(home, &project, &[]);
    assert!(output.status.success());
    let raw = String::from_utf8(output.stdout).unwrap();
    assert!(!raw.contains("private-fixture"));
    let report: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(server(&report, "repo")["preflight"], "awaiting-approval");
    assert_eq!(server(&report, "repo")["error_code"], "mcp_io");
    assert_eq!(server(&report, "secret")["preflight"], "failed");
    assert_eq!(
        server(&report, "secret")["error_code"],
        "mcp_config_invalid"
    );
    assert_eq!(server(&report, "secret")["fingerprint_available"], false);
}

#[test]
fn inventory_redacts_credential_like_server_names() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let name = format!("ghp_{}", "a".repeat(36));
    let mut servers = serde_json::Map::new();
    servers.insert(name.clone(), json!({"command":"/bin/true"}));
    write_json(
        &project.join(".recode/settings.json"),
        &json!({"mcp":{"servers":servers}}),
    );
    let output = list(temp.path(), &project, &[]);
    assert!(output.status.success());
    let raw = String::from_utf8(output.stdout).unwrap();
    assert!(!raw.contains(&name));
    let report: Value = serde_json::from_str(&raw).unwrap();
    assert!(
        report["servers"][0]["name"]
            .as_str()
            .unwrap()
            .contains("REDACTED")
    );
    assert_eq!(report["servers"][0]["name_redacted"], true);
    assert_eq!(report["servers"][0]["fingerprint_available"], false);
}

#[test]
fn inventory_rejects_oversized_catalogs_and_names() {
    for too_many in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let mut servers = serde_json::Map::new();
        if too_many {
            for index in 0..257 {
                servers.insert(format!("server-{index}"), json!({"command":"/bin/true"}));
            }
        } else {
            servers.insert("x".repeat(257), json!({"command":"/bin/true"}));
        }
        write_json(
            &project.join(".recode/settings.json"),
            &json!({"mcp":{"servers":servers}}),
        );
        let output = list(temp.path(), &project, &[]);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!temp.path().join("state/data").exists());
    }
}

#[test]
fn inspection_shows_the_unexpanded_definition_without_starting_it() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    let marker = home.join("server-was-started");
    let mut def = McpServer {
        command: Some("/bin/sh".into()),
        args: vec![
            "-c".into(),
            format!("touch {}", marker.display()),
            "text\u{202e}end".into(),
        ],
        ..McpServer::default()
    };
    def.env
        .insert("API_TOKEN".into(), "${RECODE_TEST_SECRET}".into());
    def.include_tools = vec!["read_*".into()];
    write_json(
        &project.join(".recode/settings.json"),
        &json!({"mcp":{"servers":{"repo":def}}}),
    );
    let secret = format!("ghp_{}", "x".repeat(36));
    let output = mcp(
        home,
        &project,
        &[("RECODE_TEST_SECRET", &secret)],
        &["inspect", "repo"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let raw = String::from_utf8(output.stdout).unwrap();
    assert!(!raw.contains(&secret));
    assert!(!raw.contains('\u{202e}'));
    let without_secret = mcp(home, &project, &[], &["inspect", "repo"]);
    assert!(without_secret.status.success());
    assert_eq!(without_secret.stdout, raw.as_bytes());
    let report: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(report["format"], "recode-mcp-inspection@v1");
    assert_eq!(report["name"], "repo");
    assert_eq!(report["origin"], "project");
    assert_eq!(report["preflight"], "awaiting-approval");
    assert_eq!(report["fingerprint"], fingerprint("repo", &def).unwrap());
    assert_eq!(
        report["definition"]["env"]["API_TOKEN"],
        "${RECODE_TEST_SECRET}"
    );
    assert_eq!(report["definition"]["args"][2], "text\u{202e}end");
    assert_eq!(report["definition"]["include_tools"], json!(["read_*"]));
    assert_eq!(report["environment_values_checked"], false);
    assert_eq!(report["servers_started"], false);
    assert!(!marker.exists());
    assert!(!home.join("state/data").exists());
}

#[test]
fn inspection_rejects_secrets_missing_servers_and_oversized_reports() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    let settings = project.join(".recode/settings.json");
    write_json(
        &settings,
        &json!({"mcp":{"servers":{"repo":{"command":"/bin/true","env":{"API_TOKEN":"private-fixture"}}}}}),
    );
    let output = mcp(home, &project, &[], &["inspect", "repo"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("private-fixture"));
    let missing = mcp(home, &project, &[], &["inspect", "PRIVATE_NAME"]);
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&missing.stderr).contains("PRIVATE_NAME"));
    write_json(
        &settings,
        &json!({"mcp":{"servers":{"repo":{"command":"/bin/true","args":["x".repeat(256*1024)]}}}}),
    );
    let oversized = mcp(home, &project, &[], &["inspect", "repo"]);
    assert!(!oversized.status.success());
    assert!(oversized.stdout.is_empty());
    assert!(String::from_utf8_lossy(&oversized.stderr).contains("exceeds"));
    write_json(
        &settings,
        &json!({"mcp":{"servers":{"repo":{"command":"/bin/true","args":["\u{202e}".repeat(50_000)]}}}}),
    );
    let escaped_oversized = mcp(home, &project, &[], &["inspect", "repo"]);
    assert!(!escaped_oversized.status.success());
    assert!(escaped_oversized.stdout.is_empty());
    assert!(String::from_utf8_lossy(&escaped_oversized.stderr).contains("exceeds"));
    assert!(!home.join("state/data").exists());
}

#[test]
fn unconfigured_inventory_does_not_create_state() {
    let temp = tempfile::tempdir().unwrap();
    let output = list(temp.path(), temp.path(), &[]);
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["servers"], json!([]));
    assert!(!temp.path().join("state").exists());
}
