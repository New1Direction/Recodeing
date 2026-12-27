//! A stand-in `claude`, which runs its prompt as a shell script, and the runs of a dashboard that starts it.
//!
//! A test that needs it runs again in a process of its own, with that program first on `PATH` and an empty
//! home folder.
// Not every test program needs all of it.
#![allow(dead_code)]

use recode_core::walkaway::{RunEvent, WalkAwayRunState};
use recode_server::walkaway::{LaunchWalkAwayRequest, WalkAwayManager, WalkAwayRunView};
use recode_store::{Store, StoredWalkAwayRun};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const AGAIN: &str = "WALKAWAY_SPEND_HOME";
pub const LIMIT: Duration = Duration::from_secs(20);
const CLAUDE: &str = "#!/bin/sh\n[ \"$1\" = -p ] || exit 0\nexec /bin/sh -c \"$2\"\n";
pub const DOLLAR: u64 = 1_000_000;

/// `test` in a process of its own, with `home` as its home folder.
pub fn again(test: &str, home: &Path) -> Command {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("claude"), CLAUDE).unwrap();
    std::fs::set_permissions(bin.join("claude"), PermissionsExt::from_mode(0o755)).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([test, "--exact", "--nocapture"])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", home)
        .env("RECODE_HOME", home.join("state"))
        // This child uses only the stand-in under its own temporary home.
        .env("RECODE_EXTERNAL_WALKAWAY", "1")
        .env(AGAIN, home);
    command
}

/// The home folder when this is the process of its own. Otherwise runs `test` in one, and says `None`.
pub fn home(test: &str) -> Option<PathBuf> {
    if let Some(home) = std::env::var_os(AGAIN) {
        return Some(home.into());
    }
    let home = tempfile::tempdir().unwrap();
    let out = again(test, home.path()).output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    assert!(
        out.status.success() && text.contains("1 passed"),
        "{test}:\n{text}"
    );
    None
}

/// A dashboard's runs, in a home folder that outlives them.
pub struct Bench {
    pub home: PathBuf,
    pub manager: Arc<WalkAwayManager>,
}

impl Bench {
    pub fn open(home: &Path) -> Self {
        let project = home.join("project");
        if !project.exists() {
            std::fs::create_dir(&project).unwrap();
            std::fs::write(project.join("a.txt"), "a\n").unwrap();
            for args in [
                &["init", "-q"][..],
                &["add", "-A"],
                &["commit", "-qm", "start"],
            ] {
                let done = Command::new("git")
                    .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                    .args(args)
                    .current_dir(&project)
                    .status();
                assert!(done.unwrap().success());
            }
        }
        Self {
            home: home.to_path_buf(),
            manager: Arc::new(WalkAwayManager::open_with_launcher(
                Some(home.join("data")),
                &home.join("bin/recode"),
            )),
        }
    }

    /// Start a run whose agent does what `script` says.
    pub async fn start(&self, provider: &str, script: &str, cap: u64) -> String {
        let ask = LaunchWalkAwayRequest {
            prompt: script.into(),
            provider: Some(provider.into()),
            model: Some("m".into()),
            spend_cap_micro_usd: Some(cap),
            ..LaunchWalkAwayRequest::default()
        };
        let project = self.home.join("project");
        let runs = self.manager.launch(&project, ask).await.unwrap();
        runs[0].id.clone()
    }

    pub async fn when(&self, id: &str, is: impl Fn(&WalkAwayRunView) -> bool) -> WalkAwayRunView {
        let deadline = Instant::now() + LIMIT;
        loop {
            let run = self.manager.get_run(id).unwrap().run;
            if is(&run) {
                return run;
            }
            assert!(Instant::now() < deadline, "still {run:#?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub async fn ended(&self, id: &str) -> WalkAwayRunView {
        self.when(id, |run| run.state != WalkAwayRunState::Running)
            .await
    }

    /// Discard a run at work, and return what is saved of it once it has stopped.
    pub async fn discard(self, id: &str) -> StoredWalkAwayRun {
        let mut events = self.manager.subscribe();
        self.manager.archive_and_prune(id).unwrap();
        let stopped = async {
            loop {
                if let RunEvent::StateChanged { to, .. } = events.recv().await.unwrap() {
                    break to;
                }
            }
        };
        let state = tokio::time::timeout(LIMIT, stopped).await;
        assert_eq!(state.expect("it stops"), WalkAwayRunState::Cancelled);
        self.close().get_walkaway_run(id).unwrap().unwrap()
    }

    /// What is saved of a run now.
    pub fn saved(&self, id: &str) -> StoredWalkAwayRun {
        let store = Store::open(self.home.join("data/walkaway.db")).unwrap();
        store.get_walkaway_run(id).unwrap().unwrap()
    }

    pub fn says(&self, id: &str, text: &str) -> bool {
        let run = self.manager.get_run(id).unwrap();
        run.transcript.iter().any(|line| line.text.contains(text))
    }

    /// Close the dashboard and open what it saved.
    pub fn close(self) -> Store {
        self.manager.shutdown_all();
        Store::open(self.home.join("data/walkaway.db")).unwrap()
    }
}

/// A line as `claude` prints it when it is done, with what the whole run cost.
pub fn result(dollars: &str) -> String {
    format!(r#"echo '{{"type":"result","total_cost_usd":{dollars}}}'"#)
}

/// A line as `recode` prints it after each request, with the cost so far.
pub fn meter(dollars: &str) -> String {
    format!(r#"echo '{{"type":"system","subtype":"meter","total_cost_usd":{dollars}}}'"#)
}

/// What `claude` says and does when it has reached the limit that it was given: the first time it is asked in this
/// home folder. The second time it ends its work, and has cost the same.
pub fn at_its_limit_once(home: &Path, dollars: &str) -> String {
    let been = home.join("been").display().to_string();
    let stopped = format!(
        r#"echo '{{"type":"result","subtype":"error_max_budget_usd","total_cost_usd":{dollars}}}'"#
    );
    let done = result(dollars);
    format!("if [ -e '{been}' ]; then {done}; else touch '{been}'; {stopped}; exit 1; fi")
}

pub const WORK_ON: &str = r#"while :; do echo '{"type":"assistant"}'; sleep 0.05; done"#;
