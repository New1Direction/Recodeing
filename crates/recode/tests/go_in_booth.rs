//! Go in the sandbox, with the real program: its build cache in the home folder is out of reach, so a
//! command gets one that belongs to its project.
#![cfg(unix)]

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Whether what these tests need is on this machine: the sandbox, and Go.
fn ready() -> bool {
    let confined = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny);
    let go = Command::new("go").arg("version").output();
    let ready = confined && go.is_ok_and(|out| out.status.success());
    if !ready {
        eprintln!("skipped: no sandbox or no Go here");
    }
    ready
}

/// A person's folders. They are in the real home folder: the sandbox lets commands write anywhere in
/// the temp folder, so there Go's usual cache would work.
struct Person {
    folder: tempfile::TempDir,
}

impl Person {
    fn new() -> Self {
        let home = std::env::var_os("HOME").expect("a home folder");
        let folder = tempfile::Builder::new()
            .prefix(".recode-go-test-")
            .tempdir_in(home)
            .unwrap();
        for name in ["home", "state"] {
            std::fs::create_dir(folder.path().join(name)).unwrap();
        }
        Self { folder }
    }

    fn project(&self, name: &str) -> PathBuf {
        let project = self.folder.path().join(name);
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("go.mod"), "module demo\n\ngo 1.21\n").unwrap();
        let test = "package demo\n\nimport \"testing\"\n\nfunc TestIt(t *testing.T) {}\n";
        std::fs::write(project.join("it_test.go"), test).unwrap();
        project
    }

    /// Run `command` as the agent would, in the sandbox, and return what the model is told.
    fn run(&self, project: &Path, command: &str) -> String {
        let script = self.folder.path().join("script.json");
        let call = json!({"name": "execute_command", "input": {"command": command, "timeout_ms": 120_000}});
        let steps = json!([{"tool_calls": [call]}, {"text": "done"}]);
        let text = json!({"format": "recode-mock@v1", "steps": steps}).to_string();
        std::fs::write(&script, text).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_recode"))
            .arg("--mock")
            .arg(&script)
            .args([
                "--gate",
                "free",
                "--booth",
                "required",
                "--stream-json",
                "-x",
                "go on",
            ])
            .current_dir(project)
            .env("HOME", self.folder.path().join("home"))
            .env("RECODE_HOME", self.folder.path().join("state"))
            .env_remove("XDG_CACHE_HOME")
            .output()
            .unwrap();
        let lines = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut results = lines.lines().filter_map(|line| {
            let line: Value = serde_json::from_str(line).ok()?;
            let block = &line["message"]["content"][0];
            (block["type"] == "tool_result").then(|| block["content"].to_string())
        });
        results
            .next_back()
            .unwrap_or_else(|| panic!("no result: {out:?}"))
    }

    /// The project caches there are.
    fn caches(&self) -> Vec<PathBuf> {
        let folder = self.folder.path().join("state/cache/go");
        let Ok(entries) = std::fs::read_dir(folder) else {
            return Vec::new();
        };
        let paths = entries.map(|entry| entry.unwrap().path());
        paths.filter(|path| path.is_dir()).collect()
    }
}

#[test]
fn go_tests_run_in_the_sandbox_without_touching_the_persons_cache() {
    if !ready() {
        return;
    }
    let person = Person::new();
    let project = person.project("one");
    let said = person.run(&project, "touch \"$HOME/x\" || go test ./...");
    assert!(
        said.contains("touch: "),
        "the home folder is out of reach: {said}"
    );
    assert!(
        said.contains("exit code 0") && said.contains("ok"),
        "{said}"
    );
    assert_eq!(person.caches().len(), 1);
    // The next command finds what this one built.
    let said = person.run(&project, "go test ./...");
    assert!(said.contains("(cached)"), "{said}");
    assert_eq!(person.caches().len(), 1);
    // The person's own cache was not made or changed.
    let mut home = std::fs::read_dir(person.folder.path().join("home")).unwrap();
    assert!(home.next().is_none());
}

#[test]
fn a_project_cannot_write_the_cache_of_another() {
    if !ready() {
        return;
    }
    let person = Person::new();
    let (one, two) = (person.project("one"), person.project("two"));
    person.run(&one, "go version");
    let [first] = &person.caches()[..] else {
        panic!("one cache")
    };
    let first = first.display();
    let said = person.run(
        &two,
        &format!("go version; touch '{first}/planted' && echo PLANTED"),
    );
    assert!(!said.contains("PLANTED"), "{said}");
    assert_eq!(person.caches().len(), 2, "each has its own");
}
