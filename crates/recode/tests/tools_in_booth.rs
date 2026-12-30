//! npm, and a server that a test starts, in the sandbox and with the real programs. What they need and do not
//! get there is said at once, and npm's cache in the home folder is out of reach, so a project has its own.
#![cfg(unix)]

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// Whether the sandbox can take the network away on this machine.
fn confines() -> bool {
    let confines = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny);
    if !confines {
        eprintln!("skipped: no sandbox here");
    }
    confines
}

fn has(program: &str) -> bool {
    let run = Command::new(program).arg("--version").output();
    let there = run.is_ok_and(|out| out.status.success());
    if !there {
        eprintln!("skipped: no {program} here");
    }
    there
}

/// A person's folders. They are in the real home folder: the sandbox lets commands write anywhere in the temp
/// folder, so there npm's usual cache would work.
struct Person {
    folder: tempfile::TempDir,
}

impl Person {
    fn new() -> Self {
        let home = std::env::var_os("HOME").expect("a home folder");
        let folder = tempfile::Builder::new()
            .prefix(".recode-npm-test-")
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
        project
    }

    /// Run `command` as the agent would, in the sandbox, and return what the model is told.
    fn run(&self, project: &Path, network: &str, command: &str) -> String {
        let script = self.folder.path().join("script.json");
        let call = json!({"name": "execute_command", "input": {"command": command, "timeout_ms": 120_000}});
        let steps = json!([{"tool_calls": [call]}, {"text": "done"}]);
        let text = json!({"format": "recode-mock@v1", "steps": steps}).to_string();
        std::fs::write(&script, text).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_recode"))
            .arg("--mock")
            .arg(&script)
            .args(["--gate", "free", "--booth", "required"])
            .args(["--booth-network", network, "--stream-json", "-x", "go on"])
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
            let said = block["content"].as_str().map(str::to_owned);
            (block["type"] == "tool_result")
                .then(|| said.unwrap_or_else(|| block["content"].to_string()))
        });
        results
            .next_back()
            .unwrap_or_else(|| panic!("no result: {out:?}"))
    }
}

/// The part of a result that says what the sandbox had to do with it.
fn note(said: &str) -> &str {
    said.split_once("--- booth ---")
        .map_or("", |(_, note)| note)
}

const SETTINGS: &str = "for name in npm_config_fetch_retries PIP_RETRIES CARGO_NET_RETRY UV_HTTP_RETRIES; \
                        do echo \"$name=$(printenv $name)\"; done";

#[test]
fn package_managers_do_not_try_again_without_the_network() {
    if !confines() {
        return;
    }
    let person = Person::new();
    let project = person.project("one");
    let said = person.run(&project, "deny", SETTINGS);
    for name in [
        "npm_config_fetch_retries",
        "PIP_RETRIES",
        "CARGO_NET_RETRY",
        "UV_HTTP_RETRIES",
    ] {
        assert!(said.contains(&format!("{name}=0\n")), "{name}: {said}");
    }
    // With the network there is something to try again for.
    let said = person.run(&project, "allow", SETTINGS);
    assert!(
        said.contains("PIP_RETRIES=\n") && !said.contains("=0"),
        "{said}"
    );
}

#[test]
fn npm_says_at_once_that_there_is_no_network() {
    if !confines() || !has("npm") {
        return;
    }
    let person = Person::new();
    let project = person.project("one");
    std::fs::write(
        project.join("package.json"),
        "{\"name\":\"one\",\"version\":\"1.0.0\"}",
    )
    .unwrap();
    let start = Instant::now();
    let said = person.run(&project, "deny", "npm install left-pad");
    // It took more than 45 seconds with npm's own settings.
    assert!(
        start.elapsed().as_secs() < 20,
        "{:?}: {said}",
        start.elapsed()
    );
    assert!(note(&said).contains("network"), "{said}");
    assert!(!said.contains("root-owned"), "{said}");
}

#[test]
fn a_project_has_an_npm_cache_of_its_own() {
    if !confines() {
        return;
    }
    let person = Person::new();
    let (one, two) = (person.project("one"), person.project("two"));
    let show = "touch \"$npm_config_cache/here\" && echo \"cache=$npm_config_cache\"";
    let cache = |said: &str| {
        let line = said.lines().find_map(|line| line.strip_prefix("cache="));
        PathBuf::from(line.unwrap_or_else(|| panic!("no cache: {said}")))
    };
    // Neither names npm nor has a package.json.
    let said = person.run(&one, "deny", "echo \"cache=$npm_config_cache.\"");
    assert!(said.contains("cache=.\n"), "{said}");

    std::fs::write(one.join("package.json"), "{}").unwrap();
    let first = cache(&person.run(&one, "deny", show));
    assert!(
        first.starts_with(person.folder.path().join("state/cache/npm")),
        "{first:?}"
    );
    assert!(first.join("here").is_file());
    let again = cache(&person.run(&one, "deny", &format!("npx --version; {show}")));
    assert_eq!(again, first);
    // In a folder of the project that has the file, and with the network on.
    std::fs::create_dir(two.join("web")).unwrap();
    std::fs::write(two.join("web/package.json"), "{}").unwrap();
    if cfg!(target_os = "macos") {
        assert_eq!(cache(&person.run(&one, "allow", show)), first);
    }
    let named = format!(
        "true npm; {show}; touch '{}/planted' && echo PLANTED",
        first.display()
    );
    let said = person.run(&two, "deny", &named);
    assert_ne!(cache(&said), first, "each project has its own");
    assert!(!said.contains("PLANTED"), "{said}");
}

/// A package from a file needs no network, and npm keeps it in its cache like any other.
#[test]
fn npm_installs_without_touching_the_persons_cache() {
    if !confines() || !has("npm") {
        return;
    }
    let person = Person::new();
    let project = person.project("one");
    std::fs::write(
        project.join("package.json"),
        "{\"name\":\"one\",\"version\":\"1.0.0\"}",
    )
    .unwrap();
    std::fs::create_dir(project.join("dep")).unwrap();
    std::fs::write(
        project.join("dep/package.json"),
        "{\"name\":\"dep\",\"version\":\"1.0.0\"}",
    )
    .unwrap();
    let command = "touch \"$HOME/x\" || { npm pack ./dep && npm install ./dep-1.0.0.tgz; }";
    let said = person.run(&project, "deny", command);
    assert!(
        said.contains("touch: "),
        "the home folder is out of reach: {said}"
    );
    assert!(said.contains("exit code 0"), "{said}");
    assert!(project.join("node_modules/dep/package.json").is_file());
    // The person's own cache was not made.
    assert!(!person.folder.path().join("home/.npm").exists());
}

#[test]
fn a_server_that_may_not_start_is_told_from_a_broken_test() {
    if !confines() || !has("node") {
        return;
    }
    let person = Person::new();
    let project = person.project("one");
    let test = "const {test} = require('node:test');\nconst net = require('node:net');\n\
                test('serves', (t, done) => {\n  const server = net.createServer();\n  \
                server.on('error', done);\n  server.listen(0, '127.0.0.1', () => server.close(done));\n});\n";
    std::fs::write(project.join("serve.test.js"), test).unwrap();
    let said = person.run(&project, "deny", "node --test");
    assert!(
        said.contains("listen EPERM") || said.contains("listen EACCES"),
        "{said}"
    );
    assert!(note(&said).contains("network"), "{said}");
    assert!(
        !note(&said).contains("may write"),
        "it is not about files: {said}"
    );
    let said = person.run(&project, "allow", "node --test");
    assert!(
        said.contains("exit code 0") && note(&said).is_empty(),
        "{said}"
    );
}
