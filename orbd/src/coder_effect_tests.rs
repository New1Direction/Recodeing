//! What becomes of a call with something approved: a push that nobody can say arrived, and a command of
//! a connector.

use super::tools::h_tool;
use super::*;
use crate::approved_push::git;
use crate::util::sha256_file;
use std::os::unix::fs::PermissionsExt;

/// A run whose push was approved, and the place that it goes to.
struct Approved {
    top: tempfile::TempDir,
    db: Connection,
}

impl Approved {
    fn new() -> Self {
        let top = tempfile::tempdir().unwrap();
        let path = |name: &str| top.path().join(name).display().to_string();
        let (remote, work, bundle) = (path("remote.git"), path("work"), path("push.bundle"));
        git(&["init", "-q", "--bare", &remote]).unwrap();
        git(&["init", "-q", &work]).unwrap();
        let person = ["-C", &work, "-c", "user.name=t", "-c", "user.email=t@t"];
        let commit = ["commit", "-q", "--allow-empty", "-m", "work"];
        git(&[&person[..], &commit].concat()).unwrap();
        let pushed = "refs/orbd/push";
        git(&["-C", &work, "update-ref", pushed, "HEAD"]).unwrap();
        git(&["-C", &work, "bundle", "create", "-q", &bundle, pushed]).unwrap();
        let payload = json!({
            "kind": "git_push", "remote": remote, "branch": "agent/one", "bundle": bundle,
            "commit": git(&["-C", &work, "rev-parse", "HEAD"]).unwrap(),
            "bundle_sha256": sha256_file(Path::new(&bundle)).unwrap(),
        });
        std::fs::create_dir_all(run_dir(top.path(), "r")).unwrap();
        let db = hconn(top.path()).unwrap();
        db.execute_batch(
            "INSERT INTO agent_runs (id, root_goal_id, orb, goal, model, state, permissions, base_commit,
                verify_command, max_turns, max_tool_calls, max_tokens, max_usd, max_verifications,
                deadline_at, tool_timeout_secs, created_at, updated_at)
             VALUES ('r','g','o','goal','model','Running','standard','base','true',15,30,100000,0.5,2,
                9999999999999,60,0,0);
             INSERT INTO agent_tool_calls (run_id, call_id, turn, name, args, class, state, started_at)
             VALUES ('r','push',1,'execute_command','{}','privileged','AwaitingApproval',0);",
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_approvals (id, run_id, call_id, kind, summary, payload, payload_sha256,
                state, created_at) VALUES ('a','r','push','git_push','push',?1,'','Approved',0)",
            [payload.to_string()],
        )
        .unwrap();
        Self { top, db }
    }

    fn remote(&self) -> PathBuf {
        self.top.path().join("remote.git")
    }

    /// The remote dies when it has the commit, and is gone.
    fn loses_its_remote(&self) {
        let hook = self.remote().join("hooks/post-update");
        std::fs::write(
            &hook,
            "#!/bin/sh\ncd ..; mv remote.git away.git; kill -9 $PPID\n",
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn call(&self) -> Value {
        let epoch = "SELECT epoch FROM agent_lease WHERE id = 1";
        let ctx = Ctx {
            home: self.top.path().to_path_buf(),
            epoch: self.db.query_row(epoch, [], |row| row.get(0)).unwrap(),
            loops: Default::default(),
            verifying: Mutex::default(),
            pilots: Mutex::default(),
        };
        h_tool(&ctx, &json!({ "run": "r", "call_id": "push" })).unwrap()
    }

    fn effect(&self) -> (String, i64) {
        let asked = "SELECT state, executions FROM agent_effects WHERE run_id = 'r'";
        let read = |row: &rusqlite::Row| Ok((row.get(0)?, row.get(1)?));
        self.db.query_row(asked, [], read).unwrap()
    }
}

#[test]
fn a_run_waits_for_a_person_when_nobody_can_say_whether_its_push_arrived() {
    let approved = Approved::new();
    approved.loses_its_remote();
    assert_eq!(approved.call(), json!({ "stop": "Paused" }));
    assert_eq!(approved.effect(), ("Ambiguous".into(), 1));
    let run = load(&approved.db, "r").unwrap();
    assert_eq!(run.state, "Paused");

    // The person looked: it is there.
    resume(&approved.db, "r", Some(("push", "applied"))).unwrap();
    assert_eq!(approved.call()["is_error"], false);
    assert_eq!(approved.effect(), ("Done".into(), 1));
}

/// What it is given does not fit into a pipe, so the rest of it cannot be written when the command ends.
#[test]
fn a_connector_that_does_not_read_what_it_is_given_can_end_well() {
    let approved = Approved::new();
    let command = "[connectors.notify]\ncommand = \"echo told them\"\n";
    std::fs::write(approved.top.path().join("connectors.toml"), command).unwrap();
    let payload = json!({ "kind": "notify", "params": { "text": "x".repeat(1 << 20) } });
    let change = "UPDATE agent_approvals SET kind = 'notify', payload = ?1";
    approved.db.execute(change, [payload.to_string()]).unwrap();
    let answer = approved.call();
    assert_eq!(answer["is_error"], false, "{answer}");
    assert_eq!(answer["output"], "told them");
    assert_eq!(approved.effect(), ("Done".into(), 1));
}

#[test]
fn an_approved_push_that_a_person_wants_again_is_made_again() {
    let approved = Approved::new();
    approved.loses_its_remote();
    assert_eq!(approved.call(), json!({ "stop": "Paused" }));

    let remote = approved.remote().display().to_string();
    git(&["init", "-q", "--bare", &remote]).unwrap();
    resume(&approved.db, "r", Some(("push", "retry"))).unwrap();
    let answer = approved.call();
    assert_eq!(answer["is_error"], false, "{answer}");
    assert_eq!(approved.effect(), ("Done".into(), 2));
    let there = git(&["--git-dir", &remote, "for-each-ref", "--format=%(refname)"]).unwrap();
    assert_eq!(there, "refs/heads/agent/one");
}

/// `orbd` ended while it pushed, and the remote cannot be asked when it goes on.
#[test]
fn a_run_that_was_cut_off_in_its_push_waits_for_a_person_when_the_remote_cannot_be_asked() {
    let approved = Approved::new();
    let started =
        "INSERT INTO agent_effects (idempotency_key, run_id, call_id, kind, params, state,
            executions, created_at) VALUES ('r:push','r','push','git_push','{}','Executing',1,0)";
    approved.db.execute(started, []).unwrap();
    std::fs::rename(approved.remote(), approved.top.path().join("away.git")).unwrap();

    assert_eq!(approved.call(), json!({ "stop": "Paused" }));
    assert_eq!(approved.effect(), ("Ambiguous".into(), 1));
    assert_eq!(load(&approved.db, "r").unwrap().state, "Paused");
}

/// `orbd` ended after it noted that nobody can say, and before it let the run wait for a person.
#[test]
fn a_run_that_was_cut_off_before_it_waited_for_a_person_waits_at_the_next_try() {
    let approved = Approved::new();
    approved.loses_its_remote();
    approved.call();
    let cut_off = "UPDATE agent_runs SET state = 'Running', state_reason = NULL;
        UPDATE agent_tool_calls SET state = 'AwaitingApproval'";
    approved.db.execute_batch(cut_off).unwrap();

    assert_eq!(approved.call(), json!({ "stop": "Paused" }));
    let run = load(&approved.db, "r").unwrap();
    assert_eq!(run.state, "Paused");
    resume(&approved.db, "r", Some(("push", "applied"))).unwrap();
    assert_eq!(approved.effect(), ("Done".into(), 1));
}
