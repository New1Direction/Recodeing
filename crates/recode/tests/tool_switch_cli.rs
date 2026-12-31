//! `tools.disable` and `tools.enable` from the settings file and `--without-tools`, kept by the real program.

mod common;

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Run a task whose model first writes `made` with a command and then finishes.
fn run(home: &Path, tools: Value, extra: &[&str]) -> Output {
    let (project, config) = (home.join("project"), home.join("recode-home/config"));
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&config).unwrap();
    let settings = json!({"tools": tools}).to_string();
    fs::write(config.join("settings.json"), settings).unwrap();
    let command = json!({"name": "execute_command", "input": {"command": "echo x > made"}});
    let steps = json!([{"tool_calls": [command]}, {"text": "Finished."}]);
    let script = home.join("script.json");
    let steps = json!({"format": "recode-mock@v1", "steps": steps});
    fs::write(&script, steps.to_string()).unwrap();
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(common::pinned_modes(&[]))
        .arg("--mock")
        .arg(&script)
        .args(extra)
        .args(["-x", "go"])
        .current_dir(&project)
        .env_clear()
        .env("HOME", home)
        .env("TMPDIR", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Whether the command of [`run`] ran, and what the program said.
fn ran(tools: Value) -> (bool, String) {
    let home = tempfile::tempdir().unwrap();
    let output = run(home.path(), tools, &["--output-format", "json"]);
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    let error = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{error}");
    (home.path().join("project/made").exists(), said + &error)
}

#[test]
fn a_tool_that_is_switched_off_does_not_run() {
    let (made, said) = ran(json!({}));
    assert!(made, "{said}");
    for off in [
        json!({"disable": ["execute_command"]}),
        json!({"disable": ["execute_*"]}),
        json!({"disable": ["builtin:execute_command"]}),
        json!({"enable": ["read_file", "patch"]}),
        json!({"enable": ["*"], "disable": ["execute_command"]}),
    ] {
        let (made, said) = ran(off.clone());
        assert!(!made, "{off}: {said}");
        assert!(!said.contains("no built-in tool"), "{off}: {said}");
    }
    let (made, said) = ran(json!({"enable": ["execute_command"]}));
    assert!(made, "{said}");
}

#[test]
fn a_name_that_no_tool_has_is_reported() {
    let (made, said) = ran(json!({"disable": ["execute_comand", "mcp__github__*"]}));
    assert!(made, "{said}");
    assert!(
        said.contains("no built-in tool is called `execute_comand`"),
        "{said}"
    );
    assert!(!said.contains("mcp__github"), "{said}");
}

/// The lines of a run in JSON.
fn lines(home: &Path, tools: Value, extra: &[&str]) -> (Vec<Value>, Output) {
    let all = [&["--stream-json"], extra].concat();
    let output = run(home, tools, &all);
    let said = String::from_utf8_lossy(&output.stdout);
    let lines = said.lines().map(|line| serde_json::from_str(line).unwrap());
    (lines.collect(), output)
}

fn offered(lines: &[Value]) -> Vec<&str> {
    let tools = lines[0]["tools"].as_array().unwrap();
    tools.iter().map(|tool| tool.as_str().unwrap()).collect()
}

#[test]
fn a_tool_taken_away_for_one_run_is_not_offered_and_does_not_run() {
    let home = tempfile::tempdir().unwrap();
    let made = home.path().join("project/made");
    let without = ["--without-tools", "execute_command,write_*"];
    let (some, output) = lines(home.path(), json!({}), &without);
    assert!(output.status.success(), "{output:?}");
    assert!(!made.exists(), "the model asked for it, and it ran");
    let refused = some
        .iter()
        .any(|line| line.to_string().contains("switched `execute_command` off"));
    assert!(refused, "{some:?}");

    let other = tempfile::tempdir().unwrap();
    let (all, _) = lines(other.path(), json!({}), &[]);
    assert!(other.path().join("project/made").exists());
    // Those two are gone, and nothing else is.
    let gone = |name: &&str| *name == "execute_command" || name.starts_with("write_");
    let mut expected = offered(&all);
    assert!(expected.iter().filter(|name| gone(name)).count() >= 2);
    expected.retain(|name| !gone(name));
    assert_eq!(offered(&some), expected);
}

#[test]
fn taking_tools_away_for_one_run_gives_none_back() {
    let settings =
        json!({"disable": ["read_file"], "enable": ["read_file", "patch", "execute_command"]});
    let home = tempfile::tempdir().unwrap();
    let (lines, output) = lines(
        home.path(),
        settings,
        &["--without-tools", "execute_command"],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(offered(&lines), ["patch"]);
}

#[test]
fn a_name_that_no_tool_has_stops_the_run_before_it_starts() {
    for names in ["execute_comand", "patch,execute_comand", "mcp__github", ""] {
        let home = tempfile::tempdir().unwrap();
        let output = run(home.path(), json!({}), &["--without-tools", names]);
        assert!(!output.status.success(), "{names}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("--without-tools"), "{names}: {said}");
        assert!(output.stdout.is_empty() && !home.path().join("project/made").exists());
    }
    // Nobody knows a server's tools before it runs.
    let home = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        json!({}),
        &["--without-tools", "mcp__github__*"],
    );
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn a_worktree_task_keeps_the_same_choice() {
    for (tools, expected) in [
        (json!({}), true),
        (json!({"disable": ["execute_command"]}), false),
    ] {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        fs::create_dir_all(&project).unwrap();
        let git = |args: &[&str]| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
            let done = Command::new("git")
                .current_dir(&project)
                .args(who)
                .args(args)
                .output();
            assert!(done.unwrap().status.success(), "git {args:?}");
        };
        fs::write(project.join("a.txt"), "a\n").unwrap();
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-qm", "one"]);
        let config = home.path().join("recode-home/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("settings.json"),
            json!({"tools": tools}).to_string(),
        )
        .unwrap();
        let made = home.path().join("made");
        let command = json!({"command": format!("echo x > {}", made.display())});
        let steps = json!([{"tool_calls": [{"name": "execute_command", "input": command}]}, {"text": "Done."}]);
        let script = home.path().join("script.json");
        fs::write(
            &script,
            json!({"format": "recode-mock@v1", "steps": steps}).to_string(),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(common::pinned_modes(&[]))
            .arg("--mock")
            .arg(&script)
            .args(["--worktree-task", "go"])
            .current_dir(&project)
            .env_clear()
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .env("RECODE_HOME", home.path().join("recode-home"))
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(made.exists(), expected, "{tools}: {said}");
    }
}
