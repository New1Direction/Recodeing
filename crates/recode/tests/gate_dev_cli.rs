//! `--gate dev` through the real `recode` binary: a command on the dev allowlist runs without a
//! question, and a command that only looks read-only is held back.
//!
//! The model is a mock script that runs one command. Each command under test leaves a file in
//! the project when it runs: `sort -o` and `uniq in out` write one, `./ls` is a project file
//! named like a listed tool, and two lines hide a second command from a careless reader.
//! Standard input is not a terminal here, so a command that needs a question is refused and its
//! file is never written. The same commands under `--gate workspace` show that each one does
//! write its file when nothing holds it back.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// A command, and the file it leaves in the project when it runs.
const WRITES_A_FILE: &[(&str, &str)] = &[
    ("sort -o sorted.txt a.txt", "sorted.txt"),
    ("uniq a.txt copy.txt", "copy.txt"),
    ("./ls", "made-by-ls.txt"),
    // To the shell the carriage return is part of an argument, so the `#` is no comment.
    ("true \r#;touch made-by-cr.txt", "made-by-cr.txt"),
];

/// A command that writes its file only where `/bin/bash`, which runs it, is 4.3 or later:
/// `-v` there works out the subscript as arithmetic and runs the `$(...)` in it.
const WRITES_A_FILE_IN_NEWER_BASH: &[(&str, &str)] =
    &[("test -v 'a[$(touch made-by-test.txt)]'", "made-by-test.txt")];

fn bash_is_at_least(wanted: (u32, u32)) -> bool {
    let version = Command::new("/bin/bash")
        .args(["-c", "echo ${BASH_VERSINFO[0]} ${BASH_VERSINFO[1]}"])
        .output()
        .ok()
        .map(|output| text(&output.stdout))
        .unwrap_or_default();
    let mut parts = version.split_whitespace().map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= wanted,
        _ => false,
    }
}

/// The commands that write a file on this machine.
fn commands_that_write_here() -> Vec<(&'static str, &'static str)> {
    let mut rows = WRITES_A_FILE.to_vec();
    if bash_is_at_least((4, 3)) {
        rows.extend_from_slice(WRITES_A_FILE_IN_NEWER_BASH);
    }
    rows
}

fn booth_works_here() -> bool {
    let works = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine);
    if !works {
        eprintln!("skipped: this host cannot confine commands");
    }
    works
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
}

impl Fixture {
    /// A project with `a.txt` and a script named `ls`, and a model that runs `command` once.
    fn new(command: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("a.txt"), "b\na\na\n").unwrap();
        let fake_ls = project.join("ls");
        fs::write(&fake_ls, "#!/bin/sh\necho made > made-by-ls.txt\n").unwrap();
        fs::set_permissions(&fake_ls, fs::Permissions::from_mode(0o755)).unwrap();
        let script = serde_json::json!({"format": "recode-mock@v1", "steps": [
            {"tool_calls": [{"name": "execute_command", "input": {"command": command}}]},
            {"text": "Finished."}
        ]});
        fs::write(root.join("script.json"), script.to_string()).unwrap();
        Self {
            _temp: temp,
            root,
            project,
        }
    }

    /// Standard input is never a terminal here, so nothing can be asked.
    fn run(&self, gate: &str) -> Output {
        let script = self.root.join("script.json").display().to_string();
        Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(["--no-save", "--mock", &script, "--gate", gate])
            .args(["--stream-json", "-x", "Go"])
            .current_dir(&self.project)
            .env_clear()
            .env("HOME", &self.root)
            .env("RECODE_HOME", self.root.join("recode-home"))
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap()
    }

    fn wrote(&self, name: &str) -> bool {
        self.project.join(name).exists()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The last `result` line of a `--stream-json` run.
fn result_line(output: &Output) -> serde_json::Value {
    let stdout = text(&output.stdout);
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .rfind(|line| line["type"] == "result")
        .unwrap_or_else(|| panic!("no result line: {stdout}\n{}", text(&output.stderr)))
}

fn denials(result: &serde_json::Value) -> usize {
    result["permission_denials"].as_array().map_or(0, Vec::len)
}

#[test]
fn without_the_dev_list_each_command_writes_its_file() {
    if !booth_works_here() {
        return;
    }
    for (command, file) in commands_that_write_here() {
        let fx = Fixture::new(command);
        let output = fx.run("workspace");
        let result = result_line(&output);
        assert!(fx.wrote(file), "`{command}` must write {file}: {result}");
        assert_eq!(denials(&result), 0, "`{command}`: {result}");
    }
}

#[test]
fn the_dev_list_holds_back_a_command_that_writes_a_file() {
    // The list holds a command back whatever the shell's version.
    for (command, file) in WRITES_A_FILE.iter().chain(WRITES_A_FILE_IN_NEWER_BASH) {
        let fx = Fixture::new(command);
        let output = fx.run("dev");
        let result = result_line(&output);
        assert!(!fx.wrote(file), "`{command}` must not run: {result}");
        assert_eq!(denials(&result), 1, "`{command}`: {result}");
        let denial = &result["permission_denials"][0];
        assert_eq!(
            denial["code"], "approval_unavailable",
            "`{command}`: {result}"
        );
        let message = denial["message"].as_str().unwrap_or_default();
        assert!(message.contains("dev allowlist"), "`{command}`: {result}");
    }
}

#[test]
fn the_dev_list_runs_a_read_only_command_without_a_question() {
    let fx = Fixture::new("sort a.txt | uniq -c");
    let output = fx.run("dev");
    let result = result_line(&output);
    assert_eq!(denials(&result), 0, "{result}");
    assert_ne!(result["error_code"], "approval_unavailable", "{result}");
    assert_eq!(result["is_error"], false, "{result}");
}
