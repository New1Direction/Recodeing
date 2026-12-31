//! Runs in a database of their own: steering and review, the journal, classification and budgets.

use super::journal::append_msg;
use super::socket::h_state;
use super::state::budget_block;
use super::{
    Ctx, Effect, Run, classify, continue_run, emit, history, load, parse_effect, parse_test_counts,
    resume, review_result, safe_to_retry, steer,
};
use crate::db;
use crate::host::HOST_MIGRATIONS;
use crate::util::{nonce, now_ms, sha256_file, sha256_hex};
use rusqlite::params;
use serde_json::json;
use std::sync::Mutex;

#[test]
fn operator_steering_waits_for_all_tools_and_review_binds_evidence() {
    let dir = std::env::temp_dir().join(format!("orbd-operator-{}", nonce()));
    std::fs::create_dir_all(&dir).unwrap();
    let c = db::open_with(&dir.join("host.db"), HOST_MIGRATIONS).unwrap();
    c.execute("INSERT INTO agent_runs (id, root_goal_id, orb, goal, model, state, permissions, base_commit, verify_command,
            max_turns, max_tool_calls, max_tokens, max_usd, max_verifications, deadline_at, tool_timeout_secs, created_at, updated_at)
            VALUES ('r','g','o','goal','model','Running','standard','base','true',15,30,100000,0.5,2,9999999999999,60,0,0)", []).unwrap();
    let ctx = Ctx {
        home: dir.clone(),
        epoch: 0,
        loops: Default::default(),
        verifying: Mutex::default(),
        pilots: Mutex::default(),
    };
    append_msg(
        &c,
        "r",
        "assistant",
        None,
        Some(&json!([{"id":"a"},{"id":"b"}])),
        None,
    )
    .unwrap();
    steer(&c, "r", "keep the API stable").unwrap();
    steer(&c, "r", "include the boundary case").unwrap();
    assert!(steer(&c, "r", " ").is_err());
    assert!(review_result(&c, "r", true, "too early").is_err());
    append_msg(&c, "r", "tool", Some("first result"), None, Some("a")).unwrap();
    assert_eq!(
        h_state(&ctx, &json!({"run":"r"})).unwrap()["messages"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    append_msg(&c, "r", "tool", Some("second result"), None, Some("b")).unwrap();
    c.execute("UPDATE agent_runs SET state='Paused' WHERE id='r'", [])
        .unwrap();
    assert_eq!(
        h_state(&ctx, &json!({"run":"r"})).unwrap()["messages"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    resume(&c, "r", None).unwrap();
    let messages = h_state(&ctx, &json!({"run":"r"})).unwrap()["messages"].clone();
    assert_eq!(messages[3]["content"], "keep the API stable");
    assert_eq!(messages[4]["content"], "include the boundary case");
    assert_eq!(
        h_state(&ctx, &json!({"run":"r"})).unwrap()["messages"],
        messages,
        "instructions must not redeliver"
    );
    assert_eq!(
        load(&c, "r").unwrap().max_usd,
        0.5,
        "steering never increases budget"
    );
    c.execute("UPDATE agent_runs SET state='Failed' WHERE id='r'", [])
        .unwrap();
    assert!(review_result(&c, "r", true, "failed").is_err());
    review_result(&c, "r", false, "needs a new attempt").unwrap();
    assert!(steer(&c, "r", "late").is_err());

    let diff = dir.join("final.diff");
    std::fs::write(&diff, "reviewed patch").unwrap();
    let receipt = dir.join("receipt.json");
    std::fs::write(&receipt, json!({"diff":{"path":diff}}).to_string()).unwrap();
    let manifest =
        json!({"files":[{"path":"final.diff","sha256":sha256_file(&diff).unwrap()}]}).to_string();
    std::fs::write(dir.join("manifest.json"), &manifest).unwrap();
    c.execute(
        "INSERT INTO proof_bundles VALUES ('r',1,?1,?2,1,0)",
        params![dir.to_str(), sha256_hex(manifest.as_bytes())],
    )
    .unwrap();
    c.execute("UPDATE agent_runs SET state='Completed', receipt_path=?1, receipt_sha256=?2, diff_path=?3, diff_sha256=?4 WHERE id='r'",
        params![receipt.to_str(), sha256_file(&receipt).unwrap(), diff.to_str(), sha256_file(&diff).unwrap()]).unwrap();
    review_result(&c, "r", true, "reviewed proof and patch").unwrap();
    assert_eq!(load(&c, "r").unwrap().state, "Completed");
    assert_eq!(
        c.query_row("SELECT count(*) FROM agent_effects", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    std::fs::write(dir.join("manifest.json"), "{\"files\":[]}").unwrap();
    assert!(review_result(&c, "r", true, "tampered manifest").is_err());
    std::fs::write(dir.join("manifest.json"), manifest).unwrap();
    std::fs::write(&diff, "different patch").unwrap();
    assert!(review_result(&c, "r", true, "tampered diff").is_err());
    std::fs::write(&receipt, "{}").unwrap();
    assert!(review_result(&c, "r", true, "tampered receipt").is_err());
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM agent_events WHERE type='result_reviewed'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    assert!(continue_run(&c, "r", " ", 900).is_err());
    c.execute("INSERT INTO agent_runs (id,root_goal_id,orb,goal,model,state,permissions,base_commit,verify_command,max_turns,max_tool_calls,max_tokens,max_usd,max_verifications,deadline_at,tool_timeout_secs,created_at,updated_at) SELECT 'other',root_goal_id,orb,goal,model,'Paused',permissions,base_commit,verify_command,max_turns,max_tool_calls,max_tokens,max_usd,max_verifications,deadline_at,tool_timeout_secs,created_at,updated_at FROM agent_runs WHERE id='r'", []).unwrap();
    assert!(
        continue_run(&c, "r", "another change", 900).is_err(),
        "a continuation must not share an occupied workspace"
    );
    assert_eq!(load(&c, "r").unwrap().state, "Completed");
    c.execute(
        "UPDATE agent_runs SET state='Cancelled' WHERE id='other'",
        [],
    )
    .unwrap();
    continue_run(&c, "r", "another change", 900).unwrap();
    assert_eq!(load(&c, "r").unwrap().state, "Running");
    assert_eq!(
        history(&c, "r").unwrap().last().unwrap()["content"],
        "another change"
    );
    assert_eq!(load(&c, "r").unwrap().max_usd, 0.5);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Regression: the CLI (create_run) and agentd append events for the same
/// run on different connections; sequence allocation must not race.
#[test]
fn concurrent_event_writers_never_collide() {
    let dir = std::env::temp_dir().join(format!("orbd-emit-{}", nonce()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("host.db");
    db::open_with(&path, HOST_MIGRATIONS).unwrap().execute(
        "INSERT INTO agent_runs (id, root_goal_id, orb, goal, model, state, permissions, base_commit, verify_command,
               max_turns, max_tool_calls, max_tokens, max_usd, max_verifications, deadline_at, tool_timeout_secs, created_at, updated_at)
             VALUES ('run-x', 'g', 'o', 'x', 'm', 'Running', 'standard', 'b', 'true', 1, 1, 1, 1.0, 1, 0, 1, 0, 0)", [],
    ).unwrap();
    let threads: Vec<_> = (0..4)
        .map(|t| {
            let path = path.clone();
            std::thread::spawn(move || {
                let c = db::open_with(&path, HOST_MIGRATIONS).unwrap();
                c.pragma_update(None, "busy_timeout", 60_000).unwrap(); // nobody pauses here, unlike in real use
                for i in 0..150 {
                    emit(&c, "run-x", "g", "t", json!({ "t": t, "i": i })).unwrap();
                    append_msg(&c, "run-x", "user", Some("m"), None, None).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().expect("a writer failed (sequence collision)");
    }
    let c = db::open_with(&path, HOST_MIGRATIONS).unwrap();
    for table in ["agent_events", "agent_messages"] {
        let (n, max): (i64, i64) = c
            .query_row(
                &format!("SELECT count(*), max(seq) FROM {table} WHERE run_id = 'run-x'"),
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((n, max), (600, 600), "{table}: sequence must be contiguous");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

fn run(perms: &str) -> Run {
    Run {
        id: "r".into(),
        root_goal_id: "g".into(),
        orb: "o".into(),
        goal: "x".into(),
        model: "m".into(),
        state: "Running".into(),
        state_reason: None,
        permissions: perms.into(),
        base_commit: "b".into(),
        verify_command: "bun test".into(),
        protect: vec![],
        require: vec![],
        push_remote: None,
        push_prefix: "agent/".into(),
        max_turns: 1,
        max_tool_calls: 1,
        max_tokens: 1,
        max_usd: 1.0,
        max_verifications: 1,
        deadline_at: 0,
        tool_timeout_secs: 1,
        turns: 0,
        tool_calls: 0,
        prompt_tokens: 0,
        completion_tokens: 0,
        cost_usd: 0.0,
        lost_model_calls: 0,
        lost_cost_upper_usd: 0.0,
        network: "full".into(),
        network_restored: false,
        max_runner_jobs: 1,
        runner_jobs: 0,
        verify_runner: None,
        verifications: 0,
        pause_requested: false,
        cancel_requested: false,
        receipt_path: None,
        engine: "orbd".into(),
        engine_session: None,
        handoff_from: None,
        kind: "change".into(),
        project: None,
        parent_run: None,
        restrictions: None,
    }
}

fn class(perms: &str, name: &str, args: &str) -> (String, Option<String>) {
    classify(&run(perms), name, args, None)
}

#[test]
fn classifies_tools_and_commands() {
    assert_eq!(class("standard", "read_file", r#"{"path":"a"}"#).0, "read");
    assert_eq!(
        class(
            "standard",
            "edit_file",
            r#"{"path":"a","old_str":"","new_str":"x"}"#
        )
        .0,
        "mutate"
    );
    assert_eq!(
        class("standard", "execute_command", r#"{"command":"bun test"}"#).0,
        "exec"
    );
    for c in [
        "rm -rf build",
        "rm -r x",
        "git reset --hard HEAD~1",
        "git clean -fdx",
        "git checkout .",
        "chmod -R 777 .",
        "DROP TABLE users",
        "dd if=/dev/zero of=x",
    ] {
        assert_eq!(
            class(
                "standard",
                "execute_command",
                &json!({ "command": c }).to_string()
            )
            .0,
            "destructive",
            "{c}"
        );
    }
    for c in [
        "rm file.txt",
        "git checkout -b agent/x",
        "ls -la",
        "grep -r foo .",
    ] {
        assert_eq!(
            class(
                "standard",
                "execute_command",
                &json!({ "command": c }).to_string()
            )
            .0,
            "exec",
            "{c}"
        );
    }
    assert_eq!(
        class(
            "standard",
            "execute_command",
            r#"{"command":"git push origin HEAD:agent/x"}"#
        )
        .0,
        "privileged"
    );
    assert_eq!(
        class(
            "standard",
            "execute_command",
            r#"{"command":"orb-effect payment '{\"amount\":1}'"}"#
        )
        .0,
        "privileged"
    );
    // Effects hidden inside compound commands are rejected outright.
    for c in [
        "git add . && git push origin HEAD:agent/x",
        "echo $(git push origin x)",
        "true; orb-effect deploy '{}'",
        "git push --force origin HEAD:agent/x",
    ] {
        let (k, p) = class(
            "standard",
            "execute_command",
            &json!({ "command": c }).to_string(),
        );
        assert_eq!(k, "invalid", "{c}");
        assert!(p.is_some());
    }
    // Validation and permissions.
    assert!(
        class("standard", "read_file", "{}")
            .1
            .unwrap()
            .contains("missing")
    );
    assert!(
        class("standard", "nope", "{}")
            .1
            .unwrap()
            .contains("tool not found")
    );
    assert!(
        class("standard", "read_file", "{not json")
            .1
            .unwrap()
            .contains("not valid JSON")
    );
    assert!(
        class(
            "read-only",
            "edit_file",
            r#"{"path":"a","old_str":"","new_str":"x"}"#
        )
        .1
        .unwrap()
        .contains("permission denied")
    );
    assert!(
        class("read-only", "read_file", r#"{"path":"a"}"#)
            .1
            .is_none()
    );
}

#[test]
fn parses_push_refspecs() {
    assert_eq!(
        parse_effect("git push origin HEAD:agent/x"),
        Some(Ok(Effect::GitPush {
            src: "HEAD".into(),
            dst: "agent/x".into()
        }))
    );
    assert_eq!(
        parse_effect("git push origin agent/y"),
        Some(Ok(Effect::GitPush {
            src: "agent/y".into(),
            dst: "agent/y".into()
        }))
    );
    assert_eq!(
        parse_effect("git push origin HEAD:refs/heads/agent/z"),
        Some(Ok(Effect::GitPush {
            src: "HEAD".into(),
            dst: "agent/z".into()
        }))
    );
    assert!(matches!(parse_effect("git push"), Some(Err(_))));
    assert_eq!(parse_effect("git status"), None);
}

#[test]
fn retry_safety_and_test_parsing() {
    assert!(safe_to_retry("bun test", "bun test"));
    assert!(safe_to_retry("git status", "make check"));
    assert!(!safe_to_retry("git status > out.txt", "make check"));
    assert!(!safe_to_retry("sleep 5 && echo x > f", "bun test"));
    assert!(!safe_to_retry("npm install", "bun test"));
    assert_eq!(
        parse_test_counts(" 3 pass\n 2 fail\nRan 5 tests"),
        (Some(3), Some(2))
    );
    assert_eq!(
        parse_test_counts("test result: ok. 7 passed; 0 failed; 0 ignored"),
        (Some(7), Some(0))
    );
    assert_eq!(
        parse_test_counts("==== 4 passed, 1 failed in 0.1s"),
        (Some(4), Some(1))
    );
}

#[test]
fn budgets_block_in_order() {
    let mut r = run("standard");
    r.max_turns = 5;
    r.max_tokens = 100;
    r.max_usd = 1.0;
    r.deadline_at = now_ms() + 60_000;
    assert!(budget_block(&r).is_none());
    r.cost_usd = 1.0;
    assert!(budget_block(&r).unwrap().contains("spend"));
    r.cost_usd = 0.0;
    r.prompt_tokens = 100;
    assert!(budget_block(&r).unwrap().contains("tokens"));
    r.prompt_tokens = 0;
    r.turns = 5;
    assert!(budget_block(&r).unwrap().contains("turns"));
    r.turns = 0;
    r.deadline_at = now_ms() - 1;
    assert!(budget_block(&r).unwrap().contains("deadline"));
}
