//! A dashboard that is asked to end stops what it runs, and then ends, although a page is still open.
#![cfg(unix)]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::Dashboard;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(20);
/// Nothing of the command is left that could write `finished`.
const SLOW: &str = "sh -c 'touch started; sleep 8; touch finished' ; :";

fn wait_for(file: &Path) {
    let deadline = Instant::now() + LONG;
    while !file.exists() {
        assert!(Instant::now() < deadline, "no {}", file.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `Dashboard` holds a connection of the page open all the time.
fn send(signal: &str, id: u32) {
    let mut kill = std::process::Command::new("kill");
    let sent = kill.args([&format!("-{signal}"), &id.to_string()]).status();
    assert!(sent.unwrap().success());
}

async fn ends_after(signal: &'static str) {
    let mut dash = Dashboard::new().await;
    let project = dash.top.path().join("project");
    let (id, started) = (dash.child.id().unwrap(), project.join("started"));
    let asked = std::thread::spawn(move || {
        wait_for(&started);
        send(signal, id);
        Instant::now()
    });

    // Whether the page still gets its answer does not matter here.
    let command = json!({"command": SLOW, "confirmed": true});
    let _ = dash.try_call("shell/exec", command).await;
    let asked = asked.join().unwrap();
    let ended = tokio::time::timeout(LONG, dash.child.wait()).await;

    let ended = ended.unwrap_or_else(|_| panic!("{signal}: it goes on"));
    let (ended, took) = (ended.unwrap(), asked.elapsed());
    assert_eq!(ended.code(), Some(0), "{signal}: {ended}");
    assert!(took < Duration::from_secs(8), "{signal}: {took:?}");
    tokio::time::sleep(Duration::from_secs(9).saturating_sub(took)).await;
    let is_finished = project.join("finished").exists();
    assert!(!is_finished, "{signal}: the command went on");
}

#[tokio::test]
async fn a_dashboard_that_is_asked_to_end_stops_what_it_runs() {
    for signal in ["TERM", "HUP", "INT"] {
        ends_after(signal).await;
    }
}

/// The next dashboard is often started at once, on the same port.
#[tokio::test]
async fn the_port_is_free_while_a_dashboard_still_closes() {
    let mut dash = Dashboard::new().await;
    let project = dash.top.path().join("project");
    let deaf = "trap '' TERM; touch started; sleep 4; touch finished";
    let port = dash.port();
    let (id, started) = (dash.child.id().unwrap(), project.join("started"));
    let taken = std::thread::spawn(move || {
        wait_for(&started);
        send("TERM", id);
        let until = Instant::now() + Duration::from_secs(1);
        while std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < until, "the port is taken");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::process::Command::new("kill")
            .args(["-0", &id.to_string()])
            .status()
    });
    let command = json!({"command": deaf, "confirmed": true});
    let _ = dash.try_call("shell/exec", command).await;
    assert!(
        taken.join().unwrap().unwrap().success(),
        "it had ended by then"
    );
    let ended = tokio::time::timeout(LONG, dash.child.wait()).await;
    assert_eq!(ended.unwrap().unwrap().code(), Some(0));
}

/// A sandbox that never answers a command.
const BUSY_SANDBOX: &str = r#"import readline from "node:readline";
import fs from "node:fs";
readline.createInterface({ input: process.stdin }).on("line", (line) => {
  const request = JSON.parse(line);
  if (request.op === "boot") console.log(JSON.stringify({ ok: true, event: "ready", boot_ms: 1 }));
  if (request.op === "exec") fs.writeFileSync(request.command, "");
});
"#;

#[tokio::test]
async fn a_command_in_the_sandbox_does_not_hold_up_the_end() {
    let mut dash = Dashboard::with(|top, command| {
        let driver = top.join("driver.mjs");
        std::fs::write(&driver, BUSY_SANDBOX).unwrap();
        command.env("RECODE_SANDBOX_DRIVER", driver);
    })
    .await;
    let (status, said) = dash.call("sandbox/start", json!({})).await;
    assert_eq!(status, 200, "{said}");
    let started = dash.top.path().join("project/started");
    let command = json!({"command": started, "timeout_ms": 300_000});
    let id = dash.child.id().unwrap();
    let asked = std::thread::spawn(move || {
        wait_for(&started);
        send("TERM", id);
    });
    let _ = dash.try_call("sandbox/exec", command).await;
    asked.join().unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(10), dash.child.wait()).await;
    assert_eq!(ended.expect("it goes on").unwrap().code(), Some(0));
}

/// Looks at the project for a commit in half a minute, as on a slow disk. All else is as fast as ever.
const SLOW_GIT: &str = r#"#!/bin/sh
PATH="${PATH#*:}"
case " $* " in *" --porcelain=v2 "*) touch "$SLOW_GIT_STARTED"; exec sleep 30 ;; esac
exec git "$@"
"#;

/// A thread waits for that answer, which nobody needs once the dashboard has closed.
#[tokio::test]
async fn an_answer_that_nobody_needs_does_not_hold_up_the_end() {
    let mut dash = Dashboard::with(|top, command| {
        let tools = top.join("tools");
        std::fs::create_dir(&tools).unwrap();
        std::fs::write(tools.join("git"), SLOW_GIT).unwrap();
        let may_run = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(tools.join("git"), may_run).unwrap();
        let search = std::env::var("PATH").unwrap();
        command
            .env("PATH", format!("{}:{search}", tools.display()))
            .env("SLOW_GIT_STARTED", top.join("started"));
    })
    .await;
    let (id, started) = (dash.child.id().unwrap(), dash.top.path().join("started"));
    let asked = std::thread::spawn(move || {
        wait_for(&started);
        send("TERM", id);
        Instant::now()
    });
    let wanted = json!({"commit_message": "a page", "push_remote": false, "create_pr": false});
    let _ = dash.try_call("ship/git-pr", wanted).await;
    let asked = asked.join().unwrap();
    let ended = tokio::time::timeout(LONG + LONG, dash.child.wait()).await;
    assert_eq!(ended.expect("it goes on").unwrap().code(), Some(0));
    let took = asked.elapsed();
    assert!(took < Duration::from_secs(12), "{took:?}");
}

/// Installing takes a while, and the page may be loaded again meanwhile.
#[tokio::test]
async fn an_update_goes_on_when_the_page_is_closed() {
    let dash = Dashboard::with(|top, command| {
        let installer = top.join("installer.sh");
        let script = format!(
            "touch '{0}/started'; sleep 2; touch '{0}/installed'\n",
            top.display()
        );
        std::fs::write(&installer, script).unwrap();
        command.env("RECODE_UPDATE_TEST_INSTALLER", installer);
    })
    .await;
    let top = dash.top.path().to_owned();
    let page = dash.try_call("update/apply", json!({"version": "v9.9.9"}));
    let closed = tokio::time::timeout(Duration::from_secs(1), page).await;
    assert!(closed.is_err(), "it had ended by then");
    let (started, installed) = (top.join("started"), top.join("installed"));
    tokio::task::spawn_blocking(move || {
        wait_for(&started);
        wait_for(&installed);
    })
    .await
    .unwrap();
}
