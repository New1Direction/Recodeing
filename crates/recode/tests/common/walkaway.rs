//! Drives Walk Away through the real dashboard, with shell scripts in the place of the agents.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

/// The project's tests pass when `answer.txt` says 42. They leave a file behind, as tests do.
pub const TEST: &str = "echo ran >> leftover.txt; grep -qx 42 answer.txt";

/// The dashboard with Walk Away, and shell scripts in the place of the agents it starts.
pub struct Race {
    pub home: tempfile::TempDir,
    pub project: PathBuf,
    pub child: Child,
    origin: String,
    token: String,
    client: reqwest::Client,
}

impl Race {
    /// A dashboard whose `claude` and `codex` are these shell scripts, in a project that starts with
    /// `answer`.
    pub async fn new(answer: &str, claude: &str, codex: &str) -> Self {
        Self::with(answer, &[("claude", claude), ("codex", codex)]).await
    }

    /// Like `new`, with these scripts, each by the name of the agent it stands in for.
    pub async fn with(answer: &str, agents: &[(&str, &str)]) -> Self {
        Self::under(answer, agents, &[]).await
    }

    /// Like `with`, and the dashboard was started with these variables as well.
    pub async fn under(answer: &str, agents: &[(&str, &str)], variables: &[(&str, &str)]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let (project, bin) = (home.path().join("project"), home.path().join("bin"));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        for (name, script) in agents {
            let path = bin.join(name);
            // Every call is noted. Only one that hands over a task does anything: the dashboard also
            // asks these programs for their version and models.
            let log = home.path().join("calls");
            let text = format!(
                "#!/bin/sh\necho \"$PWD $0 $1\" >> {}\ncase $1 in -p|exec|run|--prompt=*) ;; *) exit 0 ;; esac\n{script}\n",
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
        // The built-in driver must use the dashboard's executable, never
        // a same-named file found on PATH. Only the access suite supplies one.
        let mut dashboard = if agents.iter().any(|(name, _)| *name == "recode") {
            let mut harness = Command::new(std::env::current_exe().unwrap());
            harness
                .args([
                    "--exact",
                    "serve_access_fixture",
                    "--ignored",
                    "--nocapture",
                ])
                .env("RECODE_TEST_DASHBOARD_EXE", bin.join("recode"));
            harness
        } else {
            let mut real = Command::new(env!("CARGO_BIN_EXE_recode"));
            real.args(["dashboard", "--project"]).arg(&project);
            real
        };
        let mut child = dashboard
            .current_dir(&project)
            // Only this child opts into the external stand-ins installed in the temp bin.
            .env("RECODE_EXTERNAL_WALKAWAY", "1")
            .env("PATH", format!("{}:{path}", bin.display()))
            .env("HOME", home.path())
            .env("RECODE_HOME", home.path().join("state"))
            .envs(variables.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        // The dashboard still prints a reminder after the link. Keep the pipe open
        // with the child when the reader goes out of scope.
        let mut lines = BufReader::new(child.stdout.as_mut().unwrap()).lines();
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

    pub async fn call(&self, path: &str, body: Option<Value>) -> Value {
        let (answer, said) = self.ask(path, body).await;
        assert!((200..300).contains(&answer), "{path}: {answer}");
        said
    }

    /// The status of the answer, and what it says.
    pub async fn ask(&self, path: &str, body: Option<Value>) -> (u16, Value) {
        let url = format!("{}/api/walkaway/{path}", self.origin);
        let request = match body {
            Some(body) => self.client.post(url).json(&body),
            None => self.client.get(url),
        };
        let request = request
            .bearer_auth(&self.token)
            .header("Origin", &self.origin);
        let answer = request.send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap())
    }

    /// Choose an access level on the page.
    pub async fn choose(&self, level: &str) {
        let ask = json!({"gate_mode": level, "confirm_full_access": true});
        let request = self
            .client
            .post(format!("{}/api/permissions", self.origin))
            .json(&ask)
            .bearer_auth(&self.token)
            .header("Origin", &self.origin);
        let answer = request.send().await.unwrap();
        assert!(answer.status().is_success(), "{level}: {}", answer.status());
    }

    /// Start a race and return the ids of its arms, Claude's first.
    pub async fn start(&self) -> [String; 2] {
        self.start_with(["claude", "codex"]).await
    }

    /// Start a race between these two and return the ids of their arms.
    pub async fn start_with(&self, [first, second]: [&str; 2]) -> [String; 2] {
        let arms = json!([
            {"provider": first, "model": "a"}, {"provider": second, "model": "b"}
        ]);
        let ask = json!({"prompt": "Set the answer", "race_mode": true, "race_arms": arms});
        let launched = self.call("launch", Some(ask)).await;
        [0, 1].map(|at| launched["runs"][at]["id"].as_str().unwrap().to_string())
    }

    pub async fn arm(&self, id: &str) -> Value {
        self.call(&format!("runs/{id}"), None).await["run"].take()
    }

    /// Stop a run.
    pub async fn stop(&self, id: &str) {
        let url = format!("{}/api/walkaway/runs/{id}", self.origin);
        let request = self.client.delete(url).bearer_auth(&self.token);
        let answer = request.header("Origin", &self.origin).send().await.unwrap();
        assert!(answer.status().is_success(), "{}", answer.status());
    }

    pub async fn wait(&self, id: &str, state: &str) -> Value {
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
