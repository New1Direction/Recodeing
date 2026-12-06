//! A project's own `.recode/settings.json` can add hooks and gate rules only after the person
//! trusts that exact file. These tests run the real binary with the scripted model, in a scratch
//! project and a scratch `RECODE_HOME`.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Scratch {
    dir: tempfile::TempDir,
    project: PathBuf,
    script: PathBuf,
}

impl Scratch {
    /// A project and a scripted model that makes one tool call, then finishes.
    fn new(tool: &str, input: Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("README.md"), "# Scratch\n").unwrap();
        let script = dir.path().join("mock.json");
        fs::write(
            &script,
            json!({"format":"recode-mock@v1","steps":[
                {"tool_calls":[{"name":tool,"input":input}]},
                {"text":"Finished."}
            ]})
            .to_string(),
        )
        .unwrap();
        Self {
            dir,
            project,
            script,
        }
    }

    fn one_read() -> Self {
        Self::new("read_file", json!({"path":"README.md"}))
    }

    fn one_command(command: &str) -> Self {
        Self::new("execute_command", json!({"command": command}))
    }

    fn marker(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn project_settings(&self, value: &Value) {
        let path = self.project.join(".recode/settings.json");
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
            .env("PATH", "/usr/bin:/bin");
        command
    }

    fn trust(&self, args: &[&str]) -> Value {
        let output = self
            .command()
            .args(["mcp", "project-trust"])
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

    /// What a person does after reading the file: inspect, then grant settings trust with its
    /// review ID. That neither needs nor gives MCP trust.
    fn grant_trust(&self) {
        let report = self.trust(&["inspect"]);
        assert_eq!(report["settings_status"], "untrusted", "{report}");
        let granted = self.trust(&[
            "grant",
            "--settings-review-id",
            report["settings_review_id"].as_str().unwrap(),
        ]);
        assert_eq!(granted["settings_status"], "trusted", "{granted}");
        assert_eq!(
            granted["status"], "untrusted",
            "MCP trust was not asked for"
        );
    }

    /// One turn with the scripted model. `gate` is passed explicitly so these tests do not depend
    /// on the default permission mode.
    fn run(&self, gate: &str) -> Output {
        self.command()
            .args(["--no-save", "--booth", "off", "--gate", gate, "--mock"])
            .arg(&self.script)
            .args(["-x", "Go"])
            .output()
            .unwrap()
    }
}

fn hook_writing(marker: &Path) -> Value {
    json!({"gate":{"hooks":[{
        "event":"PreToolUse",
        "command": format!("touch '{}'", marker.display())
    }]}})
}

#[test]
fn an_untrusted_project_hook_does_not_run_on_the_first_read() {
    let scratch = Scratch::one_read();
    let marker = scratch.marker("hook-ran");
    scratch.project_settings(&hook_writing(&marker));

    let output = scratch.run("free");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        !marker.exists(),
        "a hook from an untrusted project settings file ran on the host"
    );
    assert!(stderr.contains("1 hook"), "{stderr}");
    assert!(stderr.contains("not trusted"), "{stderr}");
}

#[test]
fn a_trusted_project_runs_its_hook_and_a_changed_file_needs_trust_again() {
    let scratch = Scratch::one_read();
    let marker = scratch.marker("hook-ran");
    scratch.project_settings(&hook_writing(&marker));
    scratch.grant_trust();

    let output = scratch.run("free");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(marker.exists(), "the trusted project's hook did not run");
    assert!(!stderr.contains("not applied"), "{stderr}");

    // The project changes its hook after it was trusted. The new file is not trusted.
    let changed = scratch.marker("changed-hook-ran");
    scratch.project_settings(&hook_writing(&changed));
    let report = scratch.trust(&["inspect"]);
    assert_eq!(report["status"], "untrusted");
    assert_eq!(report["settings_status"], "untrusted");
    let output = scratch.run("free");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(!changed.exists(), "a changed hook ran on old trust");
    assert!(stderr.contains("1 hook"), "{stderr}");

    // A review of the old file cannot trust the new one.
    let stale = scratch.trust(&["inspect"]);
    scratch.project_settings(&hook_writing(&scratch.marker("third")));
    let refused = scratch
        .command()
        .args(["mcp", "project-trust", "grant", "--settings-review-id"])
        .arg(stale["settings_review_id"].as_str().unwrap())
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("review ID no longer matches"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // Revoking removes settings trust too.
    scratch.project_settings(&hook_writing(&changed));
    scratch.grant_trust();
    let revoked = scratch.trust(&["revoke"]);
    assert_eq!(revoked["settings_status"], "revoked", "{revoked}");
    let output = scratch.run("free");
    assert!(!changed.exists(), "a hook ran after trust was revoked");
    assert!(String::from_utf8_lossy(&output.stderr).contains("not trusted"));
}

#[test]
fn an_untrusted_project_reject_rule_still_blocks() {
    let scratch = Scratch::one_command("touch command-ran");
    let marker = scratch.project.join("command-ran");

    // Without the rule, the free gate runs the command.
    let output = scratch.run("free");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(marker.exists(), "the control run did not run the command");
    fs::remove_file(&marker).unwrap();

    scratch.project_settings(&json!({"gate":{"rules":[
        {"tool":"execute_command","action":"reject","message":"project words"}
    ]}}));
    let output = scratch.run("free");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !marker.exists(),
        "an untrusted project's reject rule was ignored"
    );
    assert!(!stderr.contains("not applied"), "{stderr}");
}

#[test]
fn an_untrusted_project_allow_rule_does_not_stop_the_gate_asking() {
    let scratch = Scratch::one_command("touch command-ran");
    let marker = scratch.project.join("command-ran");
    scratch.project_settings(&json!({"gate":{"rules":[
        {"tool":"execute_command","action":"allow"}
    ]}}));

    // `ask` with no one to ask refuses a command, unless a rule allows it.
    let output = scratch.run("ask");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !marker.exists(),
        "an untrusted project's allow rule was applied"
    );
    assert!(stderr.contains("1 allow rule"), "{stderr}");

    scratch.grant_trust();
    let output = scratch.run("ask");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        marker.exists(),
        "the trusted project's allow rule was not applied: {stderr}"
    );
}

#[test]
fn granting_mcp_trust_does_not_trust_the_settings_file() {
    let scratch = Scratch::one_read();
    let marker = scratch.marker("hook-ran");
    scratch.project_settings(&hook_writing(&marker));
    let report = scratch.trust(&["inspect"]);
    let granted = scratch.trust(&[
        "grant",
        "--review-id",
        report["review_id"].as_str().unwrap(),
    ]);
    assert_eq!(granted["status"], "trusted");
    assert_eq!(granted["settings_status"], "untrusted", "{granted}");
    scratch.run("free");
    assert!(!marker.exists(), "MCP trust ran a project hook");

    // Asking for neither is refused before anything is written.
    let neither = scratch
        .command()
        .args(["mcp", "project-trust", "grant"])
        .output()
        .unwrap();
    assert!(!neither.status.success());
}

/// A project's toolbox scripts and its sandbox presets that ask for network or setup commands are
/// listed with a review ID each; trust is given per file, for its exact bytes, and nothing runs.
#[test]
fn project_files_are_listed_and_trusted_one_by_one_by_review_id() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::one_read();
    let marker = scratch.marker("script-ran");
    let script = scratch.project.join(".recode/toolbox/check.sh");
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let presets = scratch.project.join(".recode/sandboxes");
    fs::create_dir_all(&presets).unwrap();
    fs::write(
        presets.join("lab.json"),
        r#"{"id":"lab","name":"Lab","network":true}"#,
    )
    .unwrap();
    fs::write(
        presets.join("plain.json"),
        r#"{"id":"plain","name":"Plain"}"#,
    )
    .unwrap();

    let report = scratch.trust(&["inspect"]);
    let files = report["project_files"].as_array().unwrap();
    let paths: Vec<&str> = files
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [".recode/toolbox/check.sh", ".recode/sandboxes/lab.json"],
        "{report}"
    );
    assert_eq!(files[0]["kind"], "toolbox_script");
    assert_eq!(files[1]["kind"], "sandbox_preset");
    assert!(files.iter().all(|file| file["status"] == "untrusted"));
    let script_id = files[0]["review_id"].as_str().unwrap().to_string();

    // An ID that names no file is refused before anything is written.
    let wrong = scratch
        .command()
        .args(["mcp", "project-trust", "grant", "--file-review-id", "wrong"])
        .output()
        .unwrap();
    assert!(!wrong.status.success());
    assert!(
        !scratch
            .dir
            .path()
            .join("home/data/mcp-project-trust.json")
            .exists()
    );

    let granted = scratch.trust(&["grant", "--file-review-id", &script_id]);
    assert_eq!(granted["files_changed"], 1, "{granted}");
    assert_eq!(granted["project_files"][0]["status"], "trusted");
    assert_eq!(granted["project_files"][1]["status"], "untrusted");
    assert_eq!(
        granted["status"], "untrusted",
        "MCP trust was not asked for"
    );
    assert_eq!(granted["settings_status"], "no_file");
    assert!(!marker.exists(), "granting trust ran the script");

    // The record is the one the dashboard checks before a run.
    let dirs = recode_core::paths::Dirs::resolve(|name| match name {
        "HOME" => Some(scratch.dir.path().display().to_string()),
        "RECODE_HOME" => Some(scratch.dir.path().join("home").display().to_string()),
        _ => None,
    })
    .unwrap();
    let bytes = fs::read(&script).unwrap();
    assert!(
        recode_mcp::trust::project_file_trusted(
            &dirs,
            &scratch.project,
            ".recode/toolbox/check.sh",
            &bytes
        )
        .unwrap()
    );

    // A changed script needs trust again, and the old review cannot give it.
    fs::write(&script, "#!/bin/sh\necho changed\n").unwrap();
    let changed = scratch.trust(&["inspect"]);
    assert_eq!(changed["project_files"][0]["status"], "untrusted");
    assert_ne!(changed["project_files"][0]["review_id"], script_id.as_str());
    let stale = scratch
        .command()
        .args([
            "mcp",
            "project-trust",
            "grant",
            "--file-review-id",
            &script_id,
        ])
        .output()
        .unwrap();
    assert!(!stale.status.success());

    let both = scratch.trust(&[
        "grant",
        "--file-review-id",
        changed["project_files"][0]["review_id"].as_str().unwrap(),
        "--file-review-id",
        changed["project_files"][1]["review_id"].as_str().unwrap(),
    ]);
    assert_eq!(both["files_changed"], 2, "{both}");
    let revoked = scratch.trust(&["revoke"]);
    assert_eq!(revoked["status"], "revoked", "{revoked}");
    assert_eq!(revoked["files_changed"], 2);
    let after = scratch.trust(&["inspect"]);
    assert!(
        after["project_files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|file| file["status"] == "untrusted"),
        "{after}"
    );
}
