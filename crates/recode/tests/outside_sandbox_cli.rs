//! A command that asks to run outside the sandbox, through the real `recode` binary and the
//! real booth, started the way the dashboard and the Mac app start their chat: `--gate
//! workspace --booth required --live-input --stream-json`.
//!
//! The model is a mock script. The commands under test are two small programs on the PATH:
//! `leave <name>` creates a file in a folder the booth does not let commands write, and
//! `reach <port>` connects to a listener this test runs on 127.0.0.1. The file is there, and the
//! listener is reached, only if the command ran outside the booth. Nothing leaves this machine.
//! Skips on a host that cannot confine commands.

#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const ALWAYS_LEAVE: &str = "Always allow leave outside the sandbox";
const ALWAYS_REACH: &str = "Always allow reach outside the sandbox";
const NETWORK: &str = "Allow the network in this folder";

fn booth_works_here() -> bool {
    let works = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny);
    if !works {
        eprintln!("skipped: this host cannot confine commands");
    }
    works
}

/// A command that connects to a server on this machine, and what says that it got there.
fn listens() -> (String, Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (reached, connections) = mpsc::channel();
    std::thread::spawn(move || {
        for _ in listener.incoming() {
            if reached.send(()).is_err() {
                return;
            }
        }
    });
    (format!("reach {port}"), connections)
}

/// A home, a project, a folder outside the booth, and `leave` on the PATH.
struct Fixture {
    temp: tempfile::TempDir,
    outside: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        // Outside every place the booth always allows (the project and the temp folders).
        let outside = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        fs::create_dir(temp.path().join("project")).unwrap();
        let bin = temp.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let leave = bin.join("leave");
        fs::write(
            &leave,
            format!("#!/bin/sh\ntouch '{}'/\"$1\"\n", outside.path().display()),
        )
        .unwrap();
        fs::set_permissions(&leave, fs::Permissions::from_mode(0o755)).unwrap();
        let reach = bin.join("reach");
        fs::write(
            &reach,
            "#!/bin/bash\nexec 3<>/dev/tcp/127.0.0.1/\"$1\" || exit 7\necho hello >&3\n",
        )
        .unwrap();
        fs::set_permissions(&reach, fs::Permissions::from_mode(0o755)).unwrap();
        Self { temp, outside }
    }

    fn project(&self) -> PathBuf {
        self.temp.path().join("project")
    }

    fn left(&self, name: &str) -> bool {
        self.outside.path().join(name).exists()
    }

    fn saved(&self) -> PathBuf {
        self.temp
            .path()
            .join("recode-home/data/outside-sandbox.json")
    }

    /// A mock model that runs each command in turn. `true` asks to run it outside the sandbox.
    fn script(&self, runs: &[(&str, bool)]) -> PathBuf {
        let mut steps: Vec<Value> = runs
            .iter()
            .map(|(command, outside)| {
                let mut input = json!({"command": command});
                if *outside {
                    input["outside_sandbox"] = json!(true);
                }
                json!({"tool_calls": [{"name": "execute_command", "input": input}]})
            })
            .collect();
        steps.push(json!({"text": "Done."}));
        let path = self.temp.path().join("script.json");
        fs::write(
            &path,
            json!({"format": "recode-mock@v1", "steps": steps}).to_string(),
        )
        .unwrap();
        path
    }

    fn command(&self, script: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        command
            .current_dir(self.project())
            .env_clear()
            .env("HOME", self.temp.path())
            .env("RECODE_HOME", self.temp.path().join("recode-home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.temp.path().join("bin").display()),
            )
            .args(["--gate", "workspace", "--booth", "required", "--mock"])
            .arg(script);
        command
    }

    /// Start a chat the way the dashboard does.
    fn chat(&self, script: &Path) -> Chat {
        self.chat_with(script, &[], &self.project())
    }

    fn chat_with(&self, script: &Path, flags: &[&str], folder: &Path) -> Chat {
        let mut child = self
            .command(script)
            .current_dir(folder)
            .args(flags)
            .args(["--live-input", "--stream-json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        let mut chat = Chat { child, lines };
        chat.send(&json!({"type": "user", "message": {"content": "Run them"}}));
        chat
    }
}

impl Fixture {
    /// `recode access` in the project. Returns what it said, errors too, and whether it worked.
    fn access(&self, args: &[&str]) -> (String, bool) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        let command = command.current_dir(self.project()).env_clear();
        let home = self.temp.path();
        let command = command
            .env("HOME", home)
            .env("RECODE_HOME", home.join("recode-home"));
        let done = command.arg("access").args(args).output().unwrap();
        let text = [done.stdout, done.stderr].concat();
        (String::from_utf8(text).unwrap(), done.status.success())
    }

    fn networks(&self) -> PathBuf {
        self.temp
            .path()
            .join("recode-home/data/sandbox-network.json")
    }

    /// Runs `commands` in a new chat that is to ask nothing.
    fn runs_unasked(&self, commands: &[(&str, bool)], flags: &[&str]) -> String {
        let mut chat = self.chat_with(&self.script(commands), flags, &self.project());
        let lines = chat.until_ask_or_idle();
        assert!(asks(&lines).is_empty(), "{lines:?}");
        chat.end();
        tool_results(&lines)
    }

    /// The answers offered to a command that asks to leave, in a new chat in `folder`.
    fn offers(&self, command: &str, flags: &[&str], folder: &Path) -> Value {
        let mut chat = self.chat_with(&self.script(&[(command, true)]), flags, folder);
        let lines = chat.until_ask_or_idle();
        let ask = lines.last().unwrap();
        let options = ask["question"]["options"].clone();
        chat.answer(ask, "Deny");
        chat.until_ask_or_idle();
        chat.end();
        options
    }
}

struct Chat {
    child: Child,
    lines: Receiver<String>,
}

impl Chat {
    fn send(&mut self, value: &Value) {
        let stdin = self.child.stdin.as_mut().unwrap();
        stdin.write_all(format!("{value}\n").as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    /// Every line up to and including the first `ask` or `idle`.
    fn until_ask_or_idle(&mut self) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let Ok(line) = self.lines.recv_timeout(Duration::from_secs(20)) else {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("the chat went quiet; saw {seen:?}");
            };
            let value: Value = serde_json::from_str(&line).unwrap();
            let stop = value["subtype"] == "ask" || value["subtype"] == "idle";
            seen.push(value);
            if stop {
                return seen;
            }
        }
    }

    fn answer(&mut self, ask: &Value, value: &str) {
        self.send(&json!({"type": "answer", "id": ask["id"], "value": value}));
    }

    fn end(mut self) {
        self.send(&json!({"type": "shutdown"}));
        assert!(self.child.wait().unwrap().success());
    }
}

fn asks(lines: &[Value]) -> Vec<&Value> {
    lines
        .iter()
        .filter(|line| line["subtype"] == "ask")
        .collect()
}

/// The text of every tool result in the stream.
fn tool_results(lines: &[Value]) -> String {
    lines
        .iter()
        .filter(|line| line["type"] == "user")
        .map(|line| line["message"]["content"].to_string())
        .collect()
}

#[test]
fn a_chat_asks_before_a_command_leaves_the_sandbox_and_always_is_kept_for_the_project() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let script = fx.script(&[
        ("leave first", false),
        ("leave second", true),
        ("leave third", true),
    ]);
    let mut chat = fx.chat(&script);

    // The first command did not ask: the booth kept it in, and its output says how to ask.
    let lines = chat.until_ask_or_idle();
    assert!(!fx.left("first"));
    assert!(
        tool_results(&lines).contains("outside_sandbox: true"),
        "the refused write points at the way out: {}",
        tool_results(&lines)
    );

    // The second asked, so the person is asked.
    let ask = lines.last().unwrap();
    assert_eq!(ask["subtype"], "ask", "{lines:?}");
    assert_eq!(
        ask["question"]["title"],
        "Run this command outside the sandbox?"
    );
    assert_eq!(
        ask["question"]["options"],
        json!(["Allow once", NETWORK, ALWAYS_LEAVE, "Deny"])
    );
    assert!(!fx.left("second"), "nothing runs before the answer");
    chat.answer(ask, ALWAYS_LEAVE);

    // The third is the same program: it leaves without a question.
    let rest = chat.until_ask_or_idle();
    assert!(asks(&rest).is_empty(), "{rest:?}");
    assert!(fx.left("second"));
    assert!(fx.left("third"));
    assert!(
        tool_results(&rest).contains("the person approved this command to run outside the sandbox"),
        "{}",
        tool_results(&rest)
    );
    chat.end();

    // The answer is kept for this project, in the person's own data folder.
    let saved: Value = serde_json::from_str(&fs::read_to_string(fx.saved()).unwrap()).unwrap();
    let project = fx.project().canonicalize().unwrap().display().to_string();
    assert_eq!(saved["projects"][&project], json!(["leave"]));

    // A new chat in the same project is not asked.
    let script = fx.script(&[("leave fourth", true)]);
    let mut later = fx.chat(&script);
    let lines = later.until_ask_or_idle();
    assert!(asks(&lines).is_empty(), "{lines:?}");
    assert!(fx.left("fourth"));
    later.end();
}

#[test]
fn a_denied_command_stays_in_and_allow_once_does_not_carry_over() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let script = fx.script(&[
        ("leave first", true),
        ("leave second", true),
        ("leave third", true),
    ]);
    let mut chat = fx.chat(&script);

    let lines = chat.until_ask_or_idle();
    chat.answer(lines.last().unwrap(), "Deny");
    let lines = chat.until_ask_or_idle();
    assert!(!fx.left("first"));
    chat.answer(lines.last().unwrap(), "Allow once");
    let lines = chat.until_ask_or_idle();

    assert!(fx.left("second"));
    assert_eq!(
        lines.last().unwrap()["subtype"],
        "ask",
        "once is once: {lines:?}"
    );
    assert!(!fx.left("third"));
    chat.answer(lines.last().unwrap(), "Deny");
    chat.until_ask_or_idle();
    chat.end();
    assert!(!fx.saved().exists(), "nothing was allowed for good");
}

#[test]
fn a_command_reaches_the_network_only_after_the_person_lets_it_out() {
    if !booth_works_here() {
        return;
    }
    let (reach, connections) = listens();
    let fx = Fixture::new();
    let script = fx.script(&[(&reach, false), (&reach, true)]);
    let mut chat = fx.chat(&script);

    // Inside the booth the connection is refused, and the output says how to ask.
    let lines = chat.until_ask_or_idle();
    assert!(connections.try_recv().is_err(), "the booth has no network");
    assert!(
        tool_results(&lines).contains("outside_sandbox: true"),
        "{}",
        tool_results(&lines)
    );

    let ask = lines.last().unwrap();
    assert_eq!(ask["subtype"], "ask", "{lines:?}");
    assert_eq!(
        ask["question"]["options"],
        json!(["Allow once", NETWORK, ALWAYS_REACH, "Deny"])
    );
    assert!(
        connections.try_recv().is_err(),
        "nothing runs before the answer"
    );
    chat.answer(ask, "Allow once");
    chat.until_ask_or_idle();

    connections
        .recv_timeout(Duration::from_secs(5))
        .expect("the approved command reached the listener");
    chat.end();
}

#[test]
fn a_run_with_nobody_to_ask_keeps_the_command_in_and_says_how_to_go_on() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let script = fx.script(&[("leave first", true)]);

    let output = fx
        .command(&script)
        .args(["--stream-json", "-p", "run it"])
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!fx.left("first"));
    assert!(stdout.contains("without `outside_sandbox`"), "{stdout}");
}

#[test]
fn one_answer_lets_the_commands_of_a_folder_reach_the_network_and_nothing_else() {
    if !booth_works_here() {
        return;
    }
    let (reach, connections) = listens();
    let connected = || connections.recv_timeout(Duration::from_secs(5)).is_ok();
    let fx = Fixture::new();
    let script = fx.script(&[(&reach, true), (&reach, false), ("leave out", false)]);
    let mut chat = fx.chat(&script);
    let lines = chat.until_ask_or_idle();
    chat.answer(lines.last().unwrap(), NETWORK);

    let rest = chat.until_ask_or_idle();

    assert!(asks(&rest).is_empty(), "{rest:?}");
    assert!(connected() && connected(), "{}", tool_results(&rest));
    assert!(tool_results(&rest).contains("ran in the sandbox, with the network on"));
    assert!(!fx.left("out"), "it may still write in the project only");
    chat.end();
    let saved: Value = serde_json::from_str(&fs::read_to_string(fx.networks()).unwrap()).unwrap();
    let project = fx.project().canonicalize().unwrap().display().to_string();
    assert_eq!(saved, json!({"version": 1, "projects": {project: "allow"}}));

    // Later: a chat in this folder, and a run that nobody watches.
    fx.runs_unasked(&[(&reach, true), (&reach, false)], &[]);
    assert!(connected() && connected());
    let done = fx
        .command(&fx.script(&[(&reach, false)]))
        .args(["-x", "go"])
        .output();
    let told = String::from_utf8(done.unwrap().stderr).unwrap();
    assert!(connected(), "{told}");
    assert!(
        told.contains("network allow (your answer for this folder)"),
        "{told}"
    );

    // Another folder has no such answer, and here it can be taken back.
    let other = fx.temp.path().join("other");
    fs::create_dir(&other).unwrap();
    let all = json!(["Allow once", NETWORK, ALWAYS_REACH, "Deny"]);
    assert_eq!(fx.offers(&reach, &[], &other), all);
    let (said, _) = fx.access(&["network", "off"]);
    assert!(
        said.contains("Commands in this folder have no network now."),
        "{said}"
    );
    assert_eq!(fx.offers(&reach, &[], &fx.project()), all);
    assert!(connections.try_recv().is_err());
}

#[test]
fn a_command_that_needs_a_file_elsewhere_is_asked_about_as_before() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let mut chat = fx.chat(&fx.script(&[("leave one", true), ("leave one", true)]));
    let lines = chat.until_ask_or_idle();
    chat.answer(lines.last().unwrap(), NETWORK);

    let lines = chat.until_ask_or_idle();

    assert!(!fx.left("one"), "it stayed in the sandbox");
    assert!(tool_results(&lines).contains("send it again as it was"));
    let ask = lines.last().unwrap();
    let options = &ask["question"]["options"];
    assert_eq!(options, &json!(["Allow once", ALWAYS_LEAVE, "Deny"]));
    chat.answer(ask, "Allow once");
    chat.until_ask_or_idle();
    assert!(fx.left("one"));
    chat.end();
}

#[test]
fn a_flag_and_the_projects_own_limit_stand_above_the_answer() {
    if !booth_works_here() {
        return;
    }
    let (reach, connections) = listens();
    let fx = Fixture::new();
    let without = json!(["Allow once", ALWAYS_REACH, "Deny"]);
    let deny = ["--booth-network", "deny"];
    assert_eq!(fx.offers(&reach, &deny, &fx.project()), without);

    let (said, worked) = fx.access(&["network", "on"]);
    assert!(worked && said.contains("may use the network now"), "{said}");
    assert!(said.contains("stay in the sandbox"), "{said}");
    let said = fx.runs_unasked(&[(&reach, false)], &deny);
    assert!(said.contains("off the network"), "{said}");

    let settings = fx.project().join(".recode");
    fs::create_dir(&settings).unwrap();
    fs::write(
        settings.join("settings.json"),
        r#"{"booth": {"network": "deny"}}"#,
    )
    .unwrap();
    assert_eq!(fx.offers(&reach, &[], &fx.project()), without);
    let said = fx.runs_unasked(&[(&reach, false)], &[]);
    assert!(said.contains("off the network"), "{said}");
    for args in [&["network", "on"][..], &[], &["network"]] {
        let (said, worked) = fx.access(args);
        assert!(
            worked && said.contains("this project's settings file says `deny`"),
            "{said}"
        );
    }
    assert!(connections.try_recv().is_err());
}

#[test]
fn access_says_who_decides_about_the_network_and_leaves_a_damaged_file_alone() {
    let fx = Fixture::new();
    let shows = |expected: &str| {
        let (said, worked) = fx.access(&[]);
        assert!(worked && said.contains(expected), "{said}");
    };
    shows("Network for commands in this folder: off (nobody turned it on).");
    shows("recode access network on");
    let settings = fx.temp.path().join("recode-home/config/settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(&settings, r#"{"booth": {"network": "allow"}}"#).unwrap();
    shows("Network for commands in this folder: on (`booth.network` in your settings).");
    let (said, _) = fx.access(&["network", "off"]);
    assert!(said.contains("`booth.network` in your settings"), "{said}");
    fs::write(&settings, "{}").unwrap();
    fx.access(&["network", "on"]);
    shows("Network for commands in this folder: on (you allowed it here).");

    // Without a sandbox it says that there is nothing to stay in.
    let no_sandbox = "no sandbox at full access";
    assert!(!fx.access(&["network", "on"]).0.contains(no_sandbox));
    fx.access(&["full"]);
    for args in [&["network", "on"][..], &["network"], &[]] {
        let (said, _) = fx.access(args);
        assert!(said.contains(no_sandbox), "{said}");
    }
    fx.access(&["project"]);

    let (said, worked) = fx.access(&["full", "on"]);
    assert!(!worked && said.contains("recode access network"), "{said}");
    fs::write(fx.networks(), "{ not json").unwrap();
    for args in [["network", "on"], ["network", "off"]] {
        let (said, worked) = fx.access(&args);
        assert!(!worked && said.contains("sandbox-network.json"), "{said}");
        assert_eq!(fs::read_to_string(fx.networks()).unwrap(), "{ not json");
    }
    shows("None of them may until the file is fixed or removed");
}
