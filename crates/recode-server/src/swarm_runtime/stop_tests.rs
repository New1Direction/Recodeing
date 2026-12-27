//! A stop reaches every worker of a swarm, and nothing goes on or starts after it.

use super::tests::sample_member;
use super::worker_turn::TurnResult;
use super::worktrees::run_pre_merge_check;
use super::{MemberState, SwarmManager};
use crate::Shared;
use crate::stop_signal::StopSignal;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::time::{Instant, sleep, timeout};

const PATIENCE: Duration = Duration::from_secs(10);

/// Leaves what it was asked and its process id beside the program, in `$here`.
const SAYS_IT_STARTED: &str = r#"here=$(dirname "$0"); echo "$*" >> "$here/asked"
echo $$ >> "$here/started"; "#;

/// A swarm in live mode with the member `builder`, whose worker says that it started and then waits. One turn runs
/// at a time.
pub(super) struct Swarm {
    pub(super) temp: tempfile::TempDir,
    pub(super) state: Arc<Shared>,
    manager: Arc<SwarmManager>,
    id: String,
}

/// Copied by another program: one that this process has open for writing cannot be run.
pub(super) fn write_program(path: &Path, script: &str) {
    let draft = path.with_extension("draft");
    fs::write(&draft, format!("#!/bin/sh\n{script}\n")).unwrap();
    let mut install = std::process::Command::new("install");
    let status = install.args(["-m", "755"]).arg(&draft).arg(path).status();
    assert!(status.unwrap().success());
}

pub(super) async fn until(what: &str, is_so: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !is_so() {
        assert!(Instant::now() < deadline, "not in time: {what}");
        sleep(Duration::from_millis(10)).await;
    }
}

fn is_running(process: &str) -> bool {
    let mut kill = std::process::Command::new("kill");
    kill.args(["-0", process])
        .output()
        .unwrap()
        .status
        .success()
}

impl Swarm {
    pub(super) fn new() -> Self {
        Self::with("exec sleep 600")
    }

    /// Its worker says that it started and then goes on with `script`.
    fn with(script: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let worker = temp.path().join("worker");
        write_program(&worker, &format!("{SAYS_IT_STARTED}{script}"));
        let mut shared =
            Arc::try_unwrap(crate::tests::test_state("mock", None)).unwrap_or_else(|_| panic!());
        let dirs = crate::tests::temp_dirs(&temp.path().join("home"));
        fs::create_dir_all(&dirs.data).unwrap();
        shared.dirs_override = Some(dirs);
        shared.config.intro.mode = "live".into();
        shared.config.executable = worker;
        shared.agent_run_semaphore = Arc::new(Semaphore::new(1));
        *shared.project_dir.write().unwrap() = temp.path().to_path_buf();
        let state = Arc::new(shared);
        let manager = state.swarm_manager.clone();
        let made = manager.create_swarm(&state, None, "Build it", false, None, None);
        let id = made.unwrap().id;
        let mut swarms = manager.swarms.lock().unwrap();
        let members = &mut swarms.get_mut(&id).unwrap().members;
        members.push(sample_member("builder"));
        drop(swarms);
        Self {
            temp,
            state,
            manager,
            id,
        }
    }

    pub(super) async fn action(&self, action: Value) {
        let done = self.manager.handle_action(&self.state, &self.id, &action);
        done.await.unwrap();
    }

    /// Asks `builder` for a turn and waits until its worker, the `number`th one, is there.
    async fn turn(&self, number: usize) -> String {
        let post = json!({ "action": "post", "author": "user", "body": "@builder go on" });
        self.action(post).await;
        until("a worker starts", || self.started().len() == number).await;
        self.started().remove(number - 1)
    }

    pub(super) fn change_member(&self, change: impl FnOnce(&mut super::SwarmMember)) {
        let mut swarms = self.manager.swarms.lock().unwrap();
        let mut members = swarms.get_mut(&self.id).unwrap().members.iter_mut();
        change(members.find(|member| member.name == "builder").unwrap());
    }

    /// The process ids of the workers that were started.
    pub(super) fn started(&self) -> Vec<String> {
        let file: PathBuf = self.temp.path().join("started");
        let ids = fs::read_to_string(file).unwrap_or_default();
        ids.lines().map(str::to_owned).collect()
    }
}

#[tokio::test]
async fn a_turn_begun_after_a_stop_can_be_stopped_too() {
    let swarm = Swarm::new();
    let first = swarm.turn(1).await;
    swarm.action(json!({ "action": "stop" })).await;
    // One runs at a time, so the first turn has ended when the second worker is there.
    let second = swarm.turn(2).await;
    assert!(!is_running(&first));

    swarm.action(json!({ "action": "stop" })).await;

    until("the second worker ends", || !is_running(&second)).await;
}

#[tokio::test]
async fn a_worker_that_is_stopped_can_put_its_things_in_order() {
    let script = r#"sleep 600 & echo $! > "$here/helper"
trap 'sleep 0.2; echo x > "$here/in-order"; exit 1' TERM; echo x > "$here/ready"; while :; do sleep 0.02; done"#;
    let swarm = Swarm::with(script);
    let beside = |name: &str| swarm.temp.path().join(name);
    let worker = swarm.turn(1).await;
    until("the worker listens", || beside("ready").exists()).await;
    let helper = fs::read_to_string(beside("helper")).unwrap();

    swarm.action(json!({ "action": "stop" })).await;

    until("the worker ends", || !is_running(&worker)).await;
    assert!(beside("in-order").exists(), "it was given no time");
    let what = "what it had started ends";
    until(what, || !is_running(helper.trim())).await;
}

#[tokio::test]
async fn a_turn_that_ends_with_the_stop_wakes_nobody() {
    let swarm = Swarm::new();
    let stop = StopSignal::default();
    stop.stop();
    let result = TurnResult {
        clean_reply: "@builder go on".into(),
        is_error: false,
        mark_done: false,
        observed_tools: Vec::new(),
    };

    let woken = swarm
        .manager
        .finish_turn(None, &swarm.id, "coordinator", 0, result, &stop);

    assert!(woken.is_none(), "{woken:?}");
    swarm.change_member(|builder| assert_eq!(builder.state, MemberState::Waiting));
}

#[tokio::test]
async fn a_turn_that_was_asked_for_before_the_stop_does_not_begin() {
    let swarm = Swarm::new();
    swarm.change_member(|builder| builder.state = MemberState::Stopped);

    swarm
        .manager
        .spawn_worker_turn(&swarm.state, &swarm.id, "builder");
    tokio::task::yield_now().await;

    // One runs at a time, so the turn has ended when there is room for another.
    let room = timeout(PATIENCE, swarm.state.agent_run_semaphore.acquire()).await;
    assert!(room.is_ok());
    assert!(swarm.started().is_empty());
}

#[tokio::test]
async fn a_check_before_a_merge_that_leaves_something_running_does_not_pass() {
    let folder = tempfile::tempdir().unwrap();
    let limit = Duration::from_secs(1);
    let line = "(sleep 3; touch late) & exit 0";
    let refused = run_pre_merge_check(line, folder.path(), limit).await;
    let refused = refused.unwrap_err();
    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
        assert!(refused.contains("Pre-merge check failed"), "{refused}");
        assert!(
            run_pre_merge_check("true", folder.path(), Duration::from_secs(20))
                .await
                .is_err()
        );
        return;
    }
    assert!(refused.contains("left work running"), "{refused}");
    let silent = "sleep 10 >/dev/null 2>&1 & exit 0";
    let refused = run_pre_merge_check(silent, folder.path(), limit).await;
    assert!(refused.unwrap_err().contains("left work running"));
    sleep(Duration::from_secs(3)).await;
    assert!(!folder.path().join("late").exists());
    let passed = run_pre_merge_check("true", folder.path(), Duration::from_secs(20)).await;
    assert_eq!(passed, Ok(()));
}
