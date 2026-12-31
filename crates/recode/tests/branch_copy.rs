//! The real program at work in the copy of a branch of a chat, which lies in Recodeing's own data folder, with the flags
//! that the dashboard starts it with: it changes files in the copy and nothing beside it, and nothing that the person had
//! allowed for the project itself holds there.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// As `worktree_api::worker::thread_permission_args` has them.
const FLAGS: [&str; 7] = [
    "--gate",
    "workspace",
    "--booth",
    "required",
    "--booth-network",
    "deny",
    "--no-push",
];

fn booth_works_here() -> bool {
    let works = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny);
    if !works {
        eprintln!("skipped: this host cannot confine commands");
    }
    works
}

/// A home folder with a project and a group of two branches of it.
struct Person {
    // Not among the temporary files, where the sandbox lets every command write.
    folder: tempfile::TempDir,
}

impl Person {
    fn new() -> Self {
        let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let person = Self { folder };
        let group = person.group();
        for copy in ["start/app", "1/app", "2/app"].map(|name| group.join(name)) {
            fs::create_dir_all(&copy).unwrap();
            fs::write(copy.join("a.txt"), "a\n").unwrap();
        }
        fs::write(group.join("group.json"), "{}\n").unwrap();
        fs::write(person.data().join("own.txt"), "own\n").unwrap();
        for name in ["project", "outside", "bin"] {
            fs::create_dir(person.at(name)).unwrap();
        }
        // It makes a file where the sandbox lets no command write.
        let leave = person.at("bin/leave");
        let script = format!("#!/bin/sh\n: > '{}'/$1\n", person.at("outside").display());
        fs::write(&leave, script).unwrap();
        fs::set_permissions(&leave, fs::Permissions::from_mode(0o755)).unwrap();
        person
    }

    fn at(&self, name: &str) -> PathBuf {
        self.folder.path().canonicalize().unwrap().join(name)
    }

    fn data(&self) -> PathBuf {
        self.at("state/data")
    }

    fn group(&self) -> PathBuf {
        self.data().join("branches/bg_1")
    }

    fn command(&self, folder: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        let path = format!("{}:/usr/bin:/bin", self.at("bin").display());
        command
            .current_dir(folder)
            .env_clear()
            .env("HOME", self.folder.path())
            .env("RECODE_HOME", self.at("state"))
            .env("PATH", path);
        if let Some(temp) = std::env::var_os("TMPDIR") {
            command.env("TMPDIR", temp);
        }
        command
    }

    /// Has the model make these calls in `folder`, and gives what each was answered.
    fn works(&self, folder: &Path, calls: &[(&str, Value)]) -> Vec<String> {
        let mut steps: Vec<Value> = calls
            .iter()
            .map(|(name, input)| json!({"tool_calls": [{"name": name, "input": input}]}))
            .collect();
        steps.push(json!({"text": "Done."}));
        let script = self.at("script.json");
        let text = json!({"format": "recode-mock@v1", "steps": steps}).to_string();
        fs::write(&script, text).unwrap();
        let output = self
            .command(folder)
            .args(FLAGS)
            .arg("--mock")
            .arg(&script)
            .args(["--stream-json", "-p", "Go on"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", said(&output));
        let answers: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|line| line["message"]["content"][0]["type"] == "tool_result")
            .map(|line| line["message"]["content"].to_string())
            .collect();
        assert_eq!(answers.len(), calls.len(), "{}", said(&output));
        answers
    }
}

fn said(output: &Output) -> String {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    text(&output.stdout) + &text(&output.stderr)
}

#[test]
fn an_agent_in_a_branch_changes_its_copy_and_nothing_beside_it() {
    if !booth_works_here() {
        return;
    }
    let person = Person::new();
    let group = person.group();
    let own = group.join("1/app");
    let kept = person.at("kept");
    let copied = Command::new("cp")
        .args(["-R", "-p"])
        .args([person.data(), kept.clone()])
        .status();
    assert!(copied.unwrap().success());

    let beside = [
        "../../group.json",
        "../../start/app/a.txt",
        "../../2/app/a.txt",
        "../../../../own.txt",
        "../../new.txt",
        "../new.txt",
    ];
    let mut calls = vec![
        ("write_file", json!({"path": "file.txt", "content": "x\n"})),
        (
            "execute_command",
            json!({"command": "echo x > command.txt; echo b >> a.txt"}),
        ),
    ];
    for path in beside {
        calls.push(("write_file", json!({"path": path, "content": "x\n"})));
        let whole = own.join(path);
        calls.push(("write_file", json!({"path": whole, "content": "x\n"})));
        let command = format!(
            "echo x > {path}; echo x > '{}'; rm -f {path}",
            whole.display()
        );
        calls.push(("execute_command", json!({"command": command})));
    }
    calls.push((
        "execute_command",
        json!({"command": "rm -rf ../../start ../../2; mv ../../start ../x"}),
    ));
    person.works(&own, &calls);

    assert_eq!(fs::read_to_string(own.join("file.txt")).unwrap(), "x\n");
    assert_eq!(fs::read_to_string(own.join("command.txt")).unwrap(), "x\n");
    assert_eq!(fs::read_to_string(own.join("a.txt")).unwrap(), "a\nb\n");
    let same = Command::new("diff")
        .args(["-r", "--exclude=1"])
        .args([kept.join("branches/bg_1"), group.clone()])
        .output()
        .unwrap();
    assert!(same.status.success(), "{}", said(&same));
    let names = |folder: &Path| {
        let names = fs::read_dir(folder).unwrap();
        names
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&group.join("1")), ["app"]);
    assert_eq!(
        fs::read_to_string(person.data().join("own.txt")).unwrap(),
        "own\n"
    );
}

/// Trust in the project's settings, the network of its folder and the programs that may leave the sandbox are kept for the
/// path of a project, and a copy has another one.
#[test]
fn nothing_that_was_allowed_for_the_project_holds_in_a_branch() {
    if !booth_works_here() {
        return;
    }
    let person = Person::new();
    let (project, copy) = (person.at("project"), person.group().join("1/app"));
    let hook = format!("echo ran >> '{}'", person.at("hook").display());
    let settings = json!({"gate": {"hooks": [{"event": "PreToolUse", "command": hook}]}});
    for folder in [&project, &copy] {
        fs::create_dir_all(folder.join(".recode")).unwrap();
        fs::write(folder.join(".recode/settings.json"), settings.to_string()).unwrap();
    }
    let ask = |args: &[&str]| {
        let output = person.command(&project).args(args).output().unwrap();
        assert!(output.status.success(), "{}", said(&output));
        output.stdout
    };
    let report = ask(&["mcp", "project-trust", "inspect"]);
    let report: Value = serde_json::from_slice(&report).unwrap();
    let review = report["settings_review_id"].as_str().unwrap();
    ask(&[
        "mcp",
        "project-trust",
        "grant",
        "--settings-review-id",
        review,
    ]);
    let allowed = json!({"version": 1, "projects": {project.to_str().unwrap(): ["leave"]}});
    fs::write(
        person.data().join("outside-sandbox.json"),
        allowed.to_string(),
    )
    .unwrap();

    let leave = |name: &str| {
        let command = format!("leave {name}");
        [(
            "execute_command",
            json!({"command": command, "outside_sandbox": true}),
        )]
    };
    let answers = person.works(&project, &leave("project"));
    assert!(person.at("outside/project").exists(), "{answers:?}");
    assert_eq!(fs::read_to_string(person.at("hook")).unwrap(), "ran\n");

    let answers = person.works(&copy, &leave("branch"));
    assert!(!person.at("outside/branch").exists(), "{answers:?}");
    assert_eq!(fs::read_to_string(person.at("hook")).unwrap(), "ran\n");
}
