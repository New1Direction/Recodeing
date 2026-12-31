//! Branches of a chat in the real dashboard, with the real program as their agents. The model is a small server in this
//! test.
//!
//! Limits: a dashboard starts no branch while the computer is short of memory, so there the test says so and ends.
#![cfg(unix)]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::Dashboard;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// One with a price, so that it can be held to a limit.
const MODEL: &str = "anthropic/claude-sonnet-5-5";
const PATIENCE: Duration = Duration::from_secs(90);

fn git(folder: &Path, args: &[&str]) -> String {
    let settings = ["user.name=T", "user.email=t@t", "commit.gpgsign=false"];
    let done = Command::new("git")
        .args(settings.iter().flat_map(|setting| ["-c", setting]))
        .args(args)
        .current_dir(folder)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stdout).into_owned();
    assert!(
        done.status.success(),
        "{args:?}: {said}{}",
        String::from_utf8_lossy(&done.stderr)
    );
    said
}

/// The group once nothing of it is at work. `None` when this computer is short of memory.
async fn ended(dash: &Dashboard, take: &str) -> Option<Value> {
    let begun = Instant::now();
    loop {
        let list = dash.get(&format!("debugger/threads/{take}/branches")).await;
        let group = list["groups"][0].clone();
        let state = group["state"].as_str().unwrap();
        if !["preparing", "working"].contains(&state) {
            return Some(group);
        }
        if begun.elapsed() > PATIENCE {
            assert_eq!(group["waits"], "memory", "{group}");
            eprintln!("skipped: this computer is short of memory");
            return None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The event of the message `words`.
async fn message(dash: &Dashboard, take: &str, words: &str) -> i64 {
    let list = dash
        .get(&format!("debugger/threads/{take}/events?limit=500"))
        .await;
    let mut events = list["events"].as_array().unwrap().iter();
    let found = events.find(|event| event["kind"] == "message" && event["label"] == words);
    found.unwrap_or_else(|| panic!("{list}"))["id"]
        .as_i64()
        .unwrap()
}

async fn with_git() -> Dashboard {
    Dashboard::with(|top, _| {
        let project = top.join("project");
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-qm", "one"]);
    })
    .await
}

#[tokio::test]
async fn the_real_agent_goes_on_from_a_step_in_a_copy_and_what_it_made_is_brought_in() {
    let mut dash = with_git().await;
    let project = dash.top.path().join("project");
    dash.turn("say something first").await;
    dash.turn("read a.txt").await;
    dash.turn("third").await;
    let take = dash.history().await[0].1.clone();
    let store = dash.store();
    let original = recode_core::TakeId::parse(&take).unwrap();
    let whole = store.messages(&original).unwrap();
    let event = message(&dash, &take, "third").await;

    let fork = dash
        .get(&format!("debugger/threads/{take}/fork/{event}"))
        .await;
    assert_eq!(
        (&fork["kind"], &fork["instruction"]),
        (&json!("message"), &json!("third"))
    );
    // `test-model` has no price, which matters only for a branch that has it as well.
    assert_eq!(
        (&fork["has_price"], &fork["why_not"]),
        (&json!(false), &json!(null)),
        "{fork}"
    );
    let asked = dash.asked().len();
    let wanted = json!({
        "event": event, "files": "then", "ceiling_micro_usd": 2_000_000, "is_agreed": true,
        "check": "grep written new.txt",
        "branches": [
            { "name": "With a file", "instruction": "write new.txt", "model": MODEL, "effort": "high" },
            { "name": "With a command", "instruction": "please touch made.txt", "model": MODEL },
            { "name": "Without", "instruction": "--say it", "model": MODEL, "without": ["execute_command"] },
        ],
    });
    let (status, group) = dash
        .call(&format!("debugger/threads/{take}/branches"), wanted)
        .await;
    assert_eq!(status, 201, "{group}");
    let Some(group) = ended(&dash, &take).await else {
        return;
    };
    let branch = |n: usize| &group["branches"][n];
    for n in 0..3 {
        assert_eq!(branch(n)["state"], "done", "{group}");
        assert!(
            branch(n)["totals"]["cost_micro_usd"].as_u64().unwrap() > 0,
            "{group}"
        );
    }
    assert_eq!(
        (&group["state"], &group["has_unknown_cost"]),
        (&json!("done"), &json!(false))
    );
    let costs = (0..3).map(|n| branch(n)["totals"]["cost_micro_usd"].as_u64().unwrap());
    assert_eq!(group["spent_micro_usd"], costs.sum::<u64>());
    assert_eq!(branch(0)["files"]["paths"], json!(["new.txt"]), "{group}");
    assert_eq!(branch(1)["files"]["paths"], json!(["made.txt"]), "{group}");
    assert_eq!(branch(2)["files"]["changed"], 0);
    assert_eq!(branch(2)["said"], "A plain reply");
    assert_eq!(
        (
            &branch(0)["totals"]["requests"],
            &branch(0)["totals"]["calls"]
        ),
        (&json!(2), &json!(1))
    );
    let verdicts = (0..3).map(|n| branch(n)["verdict"]["state"].as_str().unwrap());
    assert_eq!(
        verdicts.collect::<Vec<_>>(),
        ["passed", "failed", "failed"],
        "{group}"
    );

    // What their model was sent: the history before the message, and the instruction in its place.
    let sent = dash.asked().split_off(asked);
    assert_eq!(sent.len(), 5, "two with a call, and one without: {sent:?}");
    for (model, messages) in &sent {
        assert_eq!(model, "claude-sonnet-5-5");
        for part in [
            "say something first",
            "read a.txt",
            "what the file says",
            "Reply after the tool",
        ] {
            assert!(messages.contains(part), "{part}: {messages}");
        }
        assert!(!messages.contains("third"), "{messages}");
    }
    assert!(
        sent.iter()
            .any(|(_, messages)| messages.contains("--say it"))
    );
    assert_eq!(store.messages(&original).unwrap(), whole);
    assert!(!project.join("new.txt").exists() && !project.join("made.txt").exists());

    // The debugger opens the chat of a branch as any other.
    let own = branch(0)["take"].as_str().unwrap();
    message(&dash, own, "write new.txt").await;
    let id = group["id"].as_str().unwrap();
    let (status, brought) = dash
        .call(&format!("debugger/branches/{id}/1/apply"), json!({}))
        .await;
    assert_eq!(
        (status, &brought["paths"]),
        (200, &json!(["new.txt"])),
        "{brought}"
    );
    let made = std::fs::read_to_string(project.join("new.txt")).unwrap();
    assert_eq!(made, "written by the agent");
    let undo = json!({ "checkpoint_id": brought["checkpoint"]["id"] });
    assert_eq!(dash.call("changes/rewind", undo).await.0, 200);
    assert_eq!(git(&project, &["status", "--porcelain"]), "");
}

/// The programs in the background that have `name`, and not the shells that started them.
fn in_the_background(name: &str) -> Vec<String> {
    let list = Command::new("ps")
        .args(["-A", "-o", "pid=,stat=,command="])
        .output()
        .unwrap();
    let list = String::from_utf8_lossy(&list.stdout).into_owned();
    let own = list.lines().filter(|line| line.contains(name));
    own.filter(|line| !line.contains(" -c "))
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn what_a_command_of_the_real_agent_leaves_running_ends_with_its_branch() {
    let mut dash = with_git().await;
    dash.turn("say something first").await;
    dash.turn("second").await;
    let take = dash.history().await[0].1.clone();
    let event = message(&dash, &take, "second").await;
    let name = format!("left-by-{}", std::process::id());
    let wanted = json!({
        "event": event, "files": "then", "ceiling_micro_usd": 2_000_000, "is_agreed": true,
        "branches": [
            { "name": "Ends by itself", "instruction": format!("please leave {name}-one"), "model": MODEL },
            { "name": "Is stopped", "instruction": format!("please leave {name}-two and stay"), "model": MODEL },
        ],
    });
    let (status, group) = dash
        .call(&format!("debugger/threads/{take}/branches"), wanted)
        .await;
    assert_eq!(status, 201, "{group}");
    let begun = Instant::now();
    while in_the_background(&format!("{name}-two")).is_empty() {
        if begun.elapsed() > PATIENCE {
            let list = dash.get(&format!("debugger/threads/{take}/branches")).await;
            assert_eq!(list["groups"][0]["waits"], "memory", "{list}");
            eprintln!("skipped: this computer is short of memory");
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let id = group["id"].as_str().unwrap();
    let (status, said) = dash
        .call(
            &format!("debugger/branches/{id}/stop"),
            json!({ "branch": 2 }),
        )
        .await;
    assert_eq!(status, 200, "{said}");
    let group = ended(&dash, &take).await.expect("both have begun");
    let states = [0, 1].map(|n| group["branches"][n]["state"].as_str().unwrap());
    assert_eq!(states, ["done", "stopped"], "{group}");
    let left = in_the_background(&name);
    assert!(left.is_empty(), "{left:#?}");
}
