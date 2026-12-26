//! Walk Away races through the real dashboard: two stand-in agent programs change a project, and the
//! project's own tests decide between them.
#![cfg(unix)]

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

/// Whether what these tests need is on this machine: the sandbox, and npm to run a project's tests.
fn ready() -> bool {
    let confined = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny);
    let npm = std::process::Command::new("npm").arg("--version").output();
    let ready = confined && npm.is_ok_and(|out| out.status.success());
    if !ready {
        eprintln!("skipped: no sandbox or no npm here");
    }
    ready
}

/// The project's tests pass when `answer.txt` says 42. They leave a file behind, as tests do.
const TEST: &str = "echo ran >> leftover.txt; grep -qx 42 answer.txt";

struct Race {
    home: tempfile::TempDir,
    project: PathBuf,
    child: Child,
    origin: String,
    token: String,
    client: reqwest::Client,
}

impl Race {
    /// A dashboard whose `claude` and `codex` are these shell scripts, in a project that starts with
    /// `answer`.
    async fn new(answer: &str, claude: &str, codex: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let (project, bin) = (home.path().join("project"), home.path().join("bin"));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        for (name, script) in [("claude", claude), ("codex", codex)] {
            let path = bin.join(name);
            // Every call is noted. Only one that hands over a task does anything: the dashboard also
            // asks these programs for their version and models.
            let log = home.path().join("calls");
            let text = format!(
                "#!/bin/sh\necho \"$PWD $0 $1\" >> {}\ncase $1 in -p|exec) ;; *) exit 0 ;; esac\n{script}\n",
                log.display()
            );
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let package = json!({"name": "demo", "scripts": {"test": TEST}});
        std::fs::write(project.join("package.json"), package.to_string()).unwrap();
        std::fs::write(project.join("answer.txt"), format!("{answer}\n")).unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "-A"],
            &["commit", "-qm", "start"],
        ] {
            let done = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .current_dir(&project)
                .status();
            assert!(done.unwrap().success());
        }
        let path = std::env::var("PATH").unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(["dashboard", "--project"])
            .arg(&project)
            .current_dir(&project)
            .env("PATH", format!("{}:{path}", bin.display()))
            .env("HOME", home.path())
            .env("RECODE_HOME", home.path().join("state"))
            .env("RECODE_LABS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let link = loop {
            let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line());
            let line = line.await.unwrap().unwrap().expect("a link");
            if let Some(at) = line.find("http://") {
                break line[at..].trim().to_string();
            }
        };
        let (origin, token) = link.split_once("/#").expect("an origin and a token");
        Self {
            origin: origin.to_string(),
            token: token.to_string(),
            client: reqwest::Client::new(),
            home,
            project,
            child,
        }
    }

    async fn call(&self, path: &str, body: Option<Value>) -> Value {
        let url = format!("{}/api/walkaway/{path}", self.origin);
        let request = match body {
            Some(body) => self.client.post(url).json(&body),
            None => self.client.get(url),
        };
        let request = request
            .bearer_auth(&self.token)
            .header("Origin", &self.origin);
        let answer = request.send().await.unwrap();
        assert!(answer.status().is_success(), "{path}: {}", answer.status());
        answer.json().await.unwrap()
    }

    /// Start a race and return the ids of its arms, Claude's first.
    async fn start(&self) -> [String; 2] {
        let arms = json!([
            {"provider": "claude", "model": "a"}, {"provider": "codex", "model": "b"}
        ]);
        let ask = json!({"prompt": "Set the answer", "race_mode": true, "race_arms": arms});
        let launched = self.call("launch", Some(ask)).await;
        [0, 1].map(|at| launched["runs"][at]["id"].as_str().unwrap().to_string())
    }

    async fn arm(&self, id: &str) -> Value {
        self.call(&format!("runs/{id}"), None).await["run"].take()
    }

    async fn wait(&self, id: &str, state: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let run = self.arm(id).await;
            if run["state"] == state {
                return run;
            }
            assert!(Instant::now() < deadline, "not {state}: {run:#}");
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
}

/// What the race says of one arm.
fn arm<'a>(run: &'a Value, id: &str) -> &'a Value {
    let arms = run["race"]["arms"].as_array().expect("a race");
    arms.iter()
        .find(|arm| arm["run_id"] == id)
        .expect("the arm")
}

#[tokio::test]
async fn the_arm_whose_tests_pass_wins_over_a_faster_one_whose_tests_fail() {
    if !ready() {
        return;
    }
    let mut race = Race::new("0", "echo 41 > answer.txt", "sleep 1; echo 42 > answer.txt").await;
    let [wrong, right] = race.start().await;
    race.wait(&wrong, "COMPLETED").await;
    let run = race.wait(&right, "COMPLETED").await;
    assert_eq!(
        run["race"]["winner_run_id"],
        right.as_str(),
        "{:#}",
        run["race"]
    );
    assert_eq!(arm(&run, &right)["check"], "passed");
    assert_eq!(arm(&run, &right)["check_command"], "npm test");
    assert_eq!(run["proof_card"]["tests_status"], "passed");
    // What the tests left behind is not part of what the arm made.
    assert_eq!(run["proof_card"]["changed_files"], json!(["answer.txt"]));
    let folder = Path::new(run["worktree_path"].as_str().unwrap());
    assert!(!folder.join("leftover.txt").exists());
    assert_eq!(
        std::fs::read_to_string(folder.join("answer.txt")).unwrap(),
        "42\n"
    );
    assert_eq!(arm(&run, &wrong)["check"], "failed");
    // The project itself was not touched.
    let answer = std::fs::read_to_string(race.project.join("answer.txt")).unwrap();
    let calls = std::fs::read_to_string(race.home.path().join("calls")).unwrap();
    assert_eq!(answer, "0\n", "{calls}");
    // Each agent was given its task once, in a folder of its own.
    let task = |call: &&str| call.ends_with(" -p") || call.ends_with(" exec");
    let tasks: Vec<_> = calls.lines().filter(task).collect();
    assert_eq!(tasks.len(), 2, "{calls}");
    assert!(
        tasks
            .iter()
            .all(|call| call.contains("/.recode/worktrees/wa-")),
        "{calls}"
    );
    race.child.kill().await.unwrap();
}

#[tokio::test]
async fn an_arm_that_breaks_the_tests_or_does_nothing_never_wins() {
    if !ready() {
        return;
    }
    let mut race = Race::new("42", "echo 41 > answer.txt", "sleep 1").await;
    let [broke, idle] = race.start().await;
    race.wait(&broke, "COMPLETED").await;
    let run = race.wait(&idle, "COMPLETED").await;
    assert_eq!(arm(&run, &broke)["check"], "failed", "{:#}", run["race"]);
    assert_eq!(arm(&run, &idle)["check"], "unknown");
    assert_eq!(run["race"]["winner_run_id"], Value::Null);
    race.child.kill().await.unwrap();
}

#[tokio::test]
async fn nobody_wins_while_an_arm_is_still_running_and_a_stopped_arm_loses() {
    if !ready() {
        return;
    }
    let go = "while [ ! -e ../../../go ]; do sleep 0.05; done; echo half > other.txt; exit 3";
    let mut race = Race::new("0", "echo 42 > answer.txt", go).await;
    let [done, late] = race.start().await;
    race.wait(&done, "COMPLETED").await;
    let run = race.arm(&done).await;
    assert_eq!(arm(&run, &done)["check"], "passed", "{:#}", run["race"]);
    assert_eq!(
        run["race"]["winner_run_id"],
        Value::Null,
        "the other still runs"
    );
    std::fs::write(race.project.join("go"), "").unwrap();
    race.wait(&late, "FAILED").await;
    let run = race.arm(&done).await;
    assert_eq!(
        run["race"]["winner_run_id"],
        done.as_str(),
        "{:#}",
        run["race"]
    );
    race.child.kill().await.unwrap();
}
