//! A scratch home and project in which the real `recode` runs turns with a scripted model. For the
//! tests of undo, going back and opening again.

#![allow(dead_code)]

use recode_core::TakeId;
use recode_store::{ReelPage, ReelQuery, Store};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Long enough for a slow machine; a hang fails instead of blocking the suite.
pub const PATIENCE: Duration = Duration::from_secs(60);
/// Nothing is asked and nothing is confined: these tests are about what comes after a turn.
pub const OPEN: [&str; 4] = ["--gate", "free", "--booth", "off"];

pub struct Project {
    top: tempfile::TempDir,
    pub root: PathBuf,
}

impl Project {
    /// With the files `a` ("0"), `keep` and `mine`, of which no scripted turn touches `mine`.
    pub fn new() -> Self {
        let top = tempfile::tempdir().unwrap();
        let root = top.path().canonicalize().unwrap().join("project");
        fs::create_dir(&root).unwrap();
        let project = Self { top, root };
        project.write("a", "0\n");
        project.write("keep", "kept\n");
        project.write("mine", "nobody touches this\n");
        project
    }

    pub fn read(&self, file: &str) -> String {
        fs::read_to_string(self.root.join(file)).unwrap()
    }

    /// With the folders it is in.
    pub fn write(&self, file: &str, text: &str) {
        let file = self.root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    pub fn has(&self, file: &str) -> bool {
        self.root.join(file).exists()
    }

    pub fn home(&self) -> &Path {
        self.top.path()
    }

    pub fn database(&self) -> PathBuf {
        self.home().join("recode-home/data/recode.db")
    }

    pub fn store(&self) -> Store {
        Store::open(self.database()).unwrap()
    }

    /// The saved conversations, the newest first.
    pub fn takes(&self) -> Vec<TakeId> {
        let page = ReelPage::first(20);
        let takes = self.store().reel(&ReelQuery::default(), &page).unwrap();
        takes.into_iter().map(|entry| entry.take.id).collect()
    }

    /// Requests made to the model in all conversations.
    pub fn requests(&self) -> usize {
        let store = self.store();
        let calls = |take: &TakeId| store.model_calls(take).unwrap().len();
        self.takes().iter().map(calls).sum()
    }

    /// Writes what the model will say and do, and returns the script's path.
    pub fn script(&self, steps: Value) -> PathBuf {
        let path = self.home().join("script.json");
        let script = json!({"format": "recode-mock@v1", "steps": steps});
        fs::write(&path, script.to_string()).unwrap();
        path
    }

    /// `recode` with `args` in `folder`, without a real home, network or model.
    pub fn recode_in(&self, folder: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        command
            .args(args)
            .current_dir(folder)
            .env_clear()
            .env("HOME", self.home())
            .env("RECODE_HOME", self.home().join("recode-home"))
            .env("TMPDIR", self.home())
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    pub fn recode(&self, args: &[&str]) -> Command {
        self.recode_in(&self.root, args)
    }

    /// One turn with `recode -x`, which must succeed.
    pub fn turn(&self, prompt: &str, steps: Value, more: &[&str]) {
        let output = self.turn_command(prompt, steps, more).output().unwrap();
        assert!(output.status.success(), "{}", said(&output));
    }

    pub fn turn_command(&self, prompt: &str, steps: Value, more: &[&str]) -> Command {
        let script = self.script(steps);
        let script = script.to_str().unwrap();
        let args = [&OPEN[..], &["--mock", script], more, &["-x", prompt]];
        self.recode(&args.concat())
    }

    /// Waits until the running turn has made `file`.
    pub fn wait_for(&self, file: &str) {
        let deadline = Instant::now() + PATIENCE;
        while !self.has(file) {
            assert!(Instant::now() < deadline, "`{file}` never appeared");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// The steps of a turn that runs `command` and then says `reply`.
pub fn runs(command: &str, reply: &str) -> [Value; 2] {
    [
        json!({"tool_calls": [{"name": "execute_command", "input": {"command": command}}]}),
        json!({"text": reply}),
    ]
}

/// A command that makes the file `started`, and ends when the file `go` is there or after a
/// minute.
pub const WAITS: &str =
    "touch started; i=0; while [ ! -e go ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done";

/// Everything a command printed.
pub fn said(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}
