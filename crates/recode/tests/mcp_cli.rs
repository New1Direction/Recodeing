use recode_core::config::McpServer;
use recode_mcp::{Approvals, fingerprint};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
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
    let project = project.canonicalize().unwrap();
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
    let project = project.canonicalize().unwrap();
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
        report["project_root"],
        project.canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(report["review_id"].as_str().unwrap().len(), 64);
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
fn personal_inspection_uses_only_user_settings_and_does_not_start_a_server() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    let marker = home.join("started");
    fs::create_dir_all(&project).unwrap();
    write_json(
        &home.join("state/config/settings.json"),
        &json!({"mcp":{
            "startup_timeout_secs":12,
            "servers":{"shared":{"command":"/bin/sh","args":["-c",format!("touch {}", marker.display())],
            "env":{"API_TOKEN":"${RECODE_TEST_SECRET}"}}}
        }}),
    );
    write_json(
        &project.join(".recode/settings.json"),
        &json!({"mcp":{"servers":{
            "shared":{"command":"/bin/false","args":[]}
        }}}),
    );
    let fake_secret = format!("ghp_{}", "z".repeat(36));
    let personal_list = mcp(home, &project, &[], &["list", "--personal"]);
    assert!(personal_list.status.success());
    let listing: Value = serde_json::from_slice(&personal_list.stdout).unwrap();
    assert_eq!(listing["format"], "recode-mcp-personal-inventory@v1");
    assert_eq!(listing["servers"].as_array().unwrap().len(), 1);
    assert_eq!(server(&listing, "shared")["origin"], "user");
    assert_eq!(listing["environment_values_checked"], false);
    assert_eq!(listing["servers_started"], false);
    let output = mcp(
        home,
        &project,
        &[("RECODE_TEST_SECRET", &fake_secret)],
        &["inspect", "shared", "--personal"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let raw = String::from_utf8(output.stdout).unwrap();
    assert!(!raw.contains(&fake_secret));
    let report: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(report["format"], "recode-mcp-personal-inspection@v1");
    assert_eq!(report["origin"], "user");
    assert_eq!(report["definition"]["command"], "/bin/sh");
    assert_eq!(
        report["definition"]["env"]["API_TOKEN"],
        "${RECODE_TEST_SECRET}"
    );
    assert_eq!(
        report["project_root"],
        project.canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(report["selection_preflight"], "eligible-offline");
    assert_eq!(report["startup_timeout_secs"], 12);
    assert_eq!(report["environment_values_checked"], false);
    assert_eq!(report["servers_started"], false);
    assert_eq!(report["review_id"].as_str().unwrap().len(), 64);
    assert!(!marker.exists());

    // Even malformed project settings are irrelevant to this personal-only review.
    fs::write(project.join(".recode/settings.json"), "invalid").unwrap();
    let personal_again = mcp(home, &project, &[], &["inspect", "shared", "--personal"]);
    assert!(personal_again.status.success());
    assert_eq!(personal_again.stdout, raw.as_bytes());
    let personal_list_again = mcp(home, &project, &[], &["list", "--personal"]);
    assert!(personal_list_again.status.success());
    assert_eq!(personal_list_again.stdout, personal_list.stdout);
    assert!(
        !mcp(home, &project, &[], &["inspect", "shared"])
            .status
            .success()
    );
    assert!(!marker.exists());
}

#[cfg(unix)]
#[test]
fn project_mcp_trust_is_reviewed_scoped_and_revocable_without_loading_settings() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    fs::create_dir_all(project.join(".recode")).unwrap();
    fs::write(
        project.join(".recode/settings.json"),
        "invalid private fixture",
    )
    .unwrap();
    let inspection = mcp(home, &project, &[], &["project-trust", "inspect"]);
    assert!(
        inspection.status.success(),
        "{}",
        String::from_utf8_lossy(&inspection.stderr)
    );
    let report: Value = serde_json::from_slice(&inspection.stdout).unwrap();
    assert_eq!(report["format"], "recode-mcp-project-trust-inspection@v1");
    assert_eq!(
        report["project_root"],
        project.canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(report["scope"], "project_mcp_settings");
    assert_eq!(report["status"], "untrusted");
    assert_eq!(report["project_settings_loaded"], false);
    assert_eq!(report["server_approval_required"], true);
    assert_eq!(report["other_project_settings_trusted"], false);
    assert_eq!(report["servers_started"], false);
    let review_id = report["review_id"].as_str().unwrap();
    let trust_file = home.join("state/data/mcp-project-trust.json");
    assert!(!trust_file.exists());

    let wrong = mcp(
        home,
        &project,
        &[],
        &["project-trust", "grant", "--review-id", "wrong"],
    );
    assert!(!wrong.status.success());
    assert!(!trust_file.exists());
    let grant = mcp(
        home,
        &project,
        &[],
        &["project-trust", "grant", "--review-id", review_id],
    );
    assert!(
        grant.status.success(),
        "{}",
        String::from_utf8_lossy(&grant.stderr)
    );
    let granted: Value = serde_json::from_slice(&grant.stdout).unwrap();
    assert_eq!(granted["format"], "recode-mcp-project-trust-result@v1");
    assert_eq!(granted["status"], "trusted");
    assert_eq!(granted["servers_started"], false);
    assert_eq!(
        fs::metadata(&trust_file).unwrap().permissions().mode() & 0o077,
        0
    );
    assert!(!home.join("state/data/mcp-approvals.json").exists());

    let again = mcp(
        home,
        &project,
        &[],
        &["project-trust", "grant", "--review-id", review_id],
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&again.stdout).unwrap()["status"],
        "already_trusted"
    );
    let trusted = mcp(home, &project, &[], &["project-trust", "inspect"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&trusted.stdout).unwrap()["status"],
        "trusted"
    );
    let revoked = mcp(home, &project, &[], &["project-trust", "revoke"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&revoked.stdout).unwrap()["status"],
        "revoked"
    );
    let missing = mcp(home, &project, &[], &["project-trust", "revoke"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&missing.stdout).unwrap()["status"],
        "not_found"
    );
    let final_check = mcp(home, &project, &[], &["project-trust", "inspect"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&final_check.stdout).unwrap()["status"],
        "untrusted"
    );
}

#[cfg(unix)]
#[test]
fn project_mcp_trust_review_does_not_authorize_a_replaced_or_different_directory() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    let other = home.join("other");
    fs::create_dir_all(project.join(".recode")).unwrap();
    fs::create_dir_all(other.join(".recode")).unwrap();
    let inspection = mcp(home, &project, &[], &["project-trust", "inspect"]);
    let review_id = serde_json::from_slice::<Value>(&inspection.stdout).unwrap()["review_id"]
        .as_str()
        .unwrap()
        .to_string();
    let other_grant = mcp(
        home,
        &other,
        &[],
        &["project-trust", "grant", "--review-id", &review_id],
    );
    assert!(!other_grant.status.success());
    assert!(!home.join("state/data/mcp-project-trust.json").exists());

    fs::rename(&project, home.join("old-project")).unwrap();
    fs::create_dir_all(project.join(".recode")).unwrap();
    let stale = mcp(
        home,
        &project,
        &[],
        &["project-trust", "grant", "--review-id", &review_id],
    );
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("review ID no longer matches"));
    assert!(!home.join("state/data/mcp-project-trust.json").exists());
    let fresh = mcp(home, &project, &[], &["project-trust", "inspect"]);
    let fresh_id = serde_json::from_slice::<Value>(&fresh.stdout).unwrap()["review_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(fresh_id, review_id);
    let grant = mcp(
        home,
        &project,
        &[],
        &["project-trust", "grant", "--review-id", &fresh_id],
    );
    assert!(grant.status.success());
}

#[cfg(unix)]
#[test]
fn project_mcp_trust_refuses_a_symlinked_record() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    fs::create_dir_all(&project).unwrap();
    let trust_file = home.join("state/data/mcp-project-trust.json");
    fs::create_dir_all(trust_file.parent().unwrap()).unwrap();
    let target = home.join("private-target");
    fs::write(&target, "private fixture").unwrap();
    symlink(&target, &trust_file).unwrap();
    let output = mcp(home, &project, &[], &["project-trust", "inspect"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("private fixture"));
    assert_eq!(fs::read_to_string(target).unwrap(), "private fixture");
}

#[test]
fn approval_requires_the_current_review_and_never_starts_the_server() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    let marker = home.join("server-was-started");
    write_json(
        &project.join(".recode/settings.json"),
        &json!({"mcp":{"servers":{"repo":{"command":"/bin/sh","args":["-c",format!("touch {}",marker.display())]}}}}),
    );
    let inspection = mcp(home, &project, &[], &["inspect", "repo"]);
    assert!(inspection.status.success());
    let inspected: Value = serde_json::from_slice(&inspection.stdout).unwrap();
    let review_id = inspected["review_id"].as_str().unwrap();
    let approved = mcp(
        home,
        &project,
        &[],
        &["approve", "repo", "--review-id", review_id],
    );
    assert!(
        approved.status.success(),
        "{}",
        String::from_utf8_lossy(&approved.stderr)
    );
    let report: Value = serde_json::from_slice(&approved.stdout).unwrap();
    assert_eq!(report["format"], "recode-mcp-approval-result@v1");
    assert_eq!(report["status"], "approved");
    assert_eq!(report["review_id"], review_id);
    assert_eq!(report["servers_started"], false);
    assert!(!marker.exists());
    let approval_file = home.join("state/data/mcp-approvals.json");
    let before = fs::read(&approval_file).unwrap();
    let second = mcp(
        home,
        &project,
        &[],
        &["approve", "repo", "--review-id", review_id],
    );
    assert!(second.status.success());
    let second_report: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second_report["status"], "already_approved");
    assert_eq!(fs::read(&approval_file).unwrap(), before);
    let inventory: Value = serde_json::from_slice(&list(home, &project, &[]).stdout).unwrap();
    assert_eq!(server(&inventory, "repo")["preflight"], "stopped");
    assert!(!marker.exists());
    let revoked = mcp(home, &project, &[], &["revoke", "repo"]);
    assert!(revoked.status.success());
    let report: Value = serde_json::from_slice(&revoked.stdout).unwrap();
    assert_eq!(report["format"], "recode-mcp-revocation-result@v1");
    assert_eq!(report["status"], "revoked");
    assert_eq!(report["running_servers_stopped"], false);
    let inventory: Value = serde_json::from_slice(&list(home, &project, &[]).stdout).unwrap();
    assert_eq!(server(&inventory, "repo")["preflight"], "awaiting-approval");
    let again = mcp(home, &project, &[], &["revoke", "repo"]);
    assert!(again.status.success());
    let report: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(report["status"], "not_found");
}

#[test]
fn approval_refuses_changed_definitions_and_a_different_project() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("first");
    let other = home.join("second");
    let settings = project.join(".recode/settings.json");
    let def =
        json!({"command":"/bin/true","env":{"NODE_OPTIONS":"first"},"include_tools":["read_*"]});
    write_json(&settings, &json!({"mcp":{"servers":{"repo":def}}}));
    write_json(
        &other.join(".recode/settings.json"),
        &json!({"mcp":{"servers":{"repo":def}}}),
    );
    let inspection = mcp(home, &project, &[], &["inspect", "repo"]);
    assert!(inspection.status.success());
    let value: Value = serde_json::from_slice(&inspection.stdout).unwrap();
    let review_id = value["review_id"].as_str().unwrap();
    let different = mcp(
        home,
        &other,
        &[],
        &["approve", "repo", "--review-id", review_id],
    );
    assert!(!different.status.success());
    assert!(different.stdout.is_empty());
    write_json(
        &settings,
        &json!({"mcp":{"servers":{"repo":{"command":"/bin/true","env":{"NODE_OPTIONS":"second"}}}}}),
    );
    let changed = mcp(
        home,
        &project,
        &[],
        &["approve", "repo", "--review-id", review_id],
    );
    assert!(!changed.status.success());
    assert!(changed.stdout.is_empty());
    assert!(!home.join("state/data").exists());
}

#[test]
fn approval_refuses_invalid_untrusted_or_unreadable_states_without_echoing_them() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    let settings = project.join(".recode/settings.json");
    write_json(
        &settings,
        &json!({"mcp":{"servers":{"repo":{"command":"/bin/true"}}}}),
    );
    let inspection = mcp(home, &project, &[], &["inspect", "repo"]);
    let report: Value = serde_json::from_slice(&inspection.stdout).unwrap();
    let review_id = report["review_id"].as_str().unwrap();
    let stale = mcp(
        home,
        &project,
        &[],
        &["approve", "repo", "--review-id", "PRIVATE_FIXTURE"],
    );
    assert!(!stale.status.success());
    assert!(!String::from_utf8_lossy(&stale.stderr).contains("PRIVATE_FIXTURE"));
    let approval_file = home.join("state/data/mcp-approvals.json");
    fs::create_dir_all(approval_file.parent().unwrap()).unwrap();
    fs::write(&approval_file, "private-fixture invalid").unwrap();
    let broken = mcp(
        home,
        &project,
        &[],
        &["approve", "repo", "--review-id", review_id],
    );
    assert!(!broken.status.success());
    assert!(broken.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&broken.stderr).contains("private-fixture"));
    assert_eq!(
        fs::read_to_string(&approval_file).unwrap(),
        "private-fixture invalid"
    );
    let revoke = mcp(home, &project, &[], &["revoke", "repo"]);
    assert!(!revoke.status.success());
    assert!(revoke.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&revoke.stderr).contains("private-fixture"));
    assert_eq!(
        fs::read_to_string(&approval_file).unwrap(),
        "private-fixture invalid"
    );
    fs::remove_file(&approval_file).unwrap();
    write_json(
        &settings,
        &json!({"mcp":{"servers":{"repo":{"command":"/bin/true","disabled":true}}}}),
    );
    let disabled = mcp(home, &project, &[], &["inspect", "repo"]);
    let disabled: Value = serde_json::from_slice(&disabled.stdout).unwrap();
    let disabled_id = disabled["review_id"].as_str().unwrap();
    let refused = mcp(
        home,
        &project,
        &[],
        &["approve", "repo", "--review-id", disabled_id],
    );
    assert!(!refused.status.success());
    assert!(!approval_file.exists());
}

#[test]
fn approval_rejects_personal_servers_and_credential_like_project_paths() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    write_json(&project.join(".recode/settings.json"), &json!({}));
    let project = project.canonicalize().unwrap();
    write_json(
        &home.join("state/config/settings.json"),
        &json!({"mcp":{"servers":{"personal":{"command":"/bin/true"}}}}),
    );
    let inspection = mcp(home, &project, &[], &["inspect", "personal"]);
    assert!(inspection.status.success());
    let report: Value = serde_json::from_slice(&inspection.stdout).unwrap();
    let review_id = report["review_id"].as_str().unwrap();
    let refused = mcp(
        home,
        &project,
        &[],
        &["approve", "personal", "--review-id", review_id],
    );
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    assert!(!home.join("state/data").exists());

    let secret_name = format!("ghp_{}", "a".repeat(36));
    let unsafe_project = home.join(&secret_name);
    write_json(
        &unsafe_project.join(".recode/settings.json"),
        &json!({"mcp":{"servers":{"repo":{"command":"/bin/true"}}}}),
    );
    let unsafe_inspection = mcp(home, &unsafe_project, &[], &["inspect", "repo"]);
    assert!(!unsafe_inspection.status.success());
    assert!(unsafe_inspection.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&unsafe_inspection.stderr).contains(&secret_name));
    assert!(!home.join("state/data").exists());
}

#[test]
fn revocation_can_remove_approval_for_a_server_no_longer_configured() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    write_json(&project.join(".recode/settings.json"), &json!({}));
    let project = project.canonicalize().unwrap();
    let approvals = Approvals::new(home.join("state/data/mcp-approvals.json"));
    approvals
        .approve(&project, "old-server", "old-fingerprint")
        .unwrap();
    let output = mcp(home, &project, &[], &["revoke", "old-server"]);
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["status"], "revoked");
    assert!(approvals.list(&project).unwrap().is_empty());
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
    let def: McpServer =
        serde_json::from_value(json!({"command":"/bin/true","args":["x".repeat(256*1024)]}))
            .unwrap();
    let project_canonical = project.canonicalize().unwrap();
    let identity = json!([
        "recode-mcp-review@v1",
        project_canonical.to_str().unwrap(),
        "repo",
        fingerprint("repo", &def).unwrap()
    ]);
    let review_id = hex::encode(Sha256::digest(serde_json::to_vec(&identity).unwrap()));
    let refused = mcp(
        home,
        &project,
        &[],
        &["approve", "repo", "--review-id", &review_id],
    );
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    assert!(!home.join("state/data").exists());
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
