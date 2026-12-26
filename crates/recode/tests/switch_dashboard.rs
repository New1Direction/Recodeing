//! After a switch to another project folder, the dashboard's pages are about that folder. The sandbox
//! is a small script in this test; its copy of the project is the real one.
#![cfg(unix)]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::Dashboard;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Answers every command with the names of the files the sandbox was given. Starting takes as long as
/// a file says that is next to the script.
const SANDBOX: &str = r#"
import fs from "node:fs";
import readline from "node:readline";
let folder;
for await (const line of readline.createInterface({ input: process.stdin })) {
  const { op, id, mount_dir } = JSON.parse(line);
  const say = (answer) => process.stdout.write(JSON.stringify({ ok: true, id, ...answer }) + "\n");
  if (op === "boot") {
    folder = mount_dir;
    const slow = new URL("slow", import.meta.url);
    while (fs.existsSync(slow)) await new Promise((done) => setTimeout(done, 20));
    say({ event: "ready", boot_ms: 1 });
  }
  if (op === "exec") say({ stdout: fs.readdirSync(folder).sort().join(" "), exit_code: 0 });
  if (op === "stop") process.exit(0);
}
"#;

/// The dashboard on `project`, which has `a.txt`, and `other` with `b.txt` beside it. `None` where
/// there is no Node.js to run the script.
async fn dashboard() -> Option<Dashboard> {
    let node = std::process::Command::new("node").arg("-v").output();
    node.ok()?;
    let dash = Dashboard::with(|top, command| {
        let script = top.join("sandbox.mjs");
        std::fs::write(&script, SANDBOX).unwrap();
        command.env("RECODE_SANDBOX_DRIVER", script);
        write(top, "other/b.txt", "");
    });
    Some(dash.await)
}

fn write(top: &Path, name: &str, text: &str) {
    let file = top.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

/// What a person does after reading the settings file of a project.
fn trust(top: &Path, folder: &str) {
    let run = |args: &[&str]| -> Value {
        let done = std::process::Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(["mcp", "project-trust"])
            .args(args)
            .current_dir(top.join(folder))
            .env("RECODE_HOME", top.join("state"))
            .output()
            .unwrap();
        serde_json::from_slice(&done.stdout).unwrap()
    };
    let review = run(&["inspect"])["settings_review_id"].clone();
    let granted = run(&["grant", "--settings-review-id", review.as_str().unwrap()]);
    assert_eq!(granted["settings_status"], "trusted", "{granted}");
}

async fn files(dash: &Dashboard) -> (u16, Value) {
    let (status, ran) = dash.call("sandbox/exec", json!({"command": "ls"})).await;
    let what = if status == 200 { "stdout" } else { "error" };
    (status, ran[what].clone())
}

#[tokio::test]
async fn a_sandbox_works_on_the_project_that_is_open() {
    let Some(dash) = dashboard().await else {
        return;
    };
    let start = async || dash.call("sandbox/start", json!({})).await.0;
    let shown = async || dash.get("sandbox").await["status"].clone();
    dash.switch_to("other").await;
    assert_eq!(start().await, 200);
    assert_eq!(files(&dash).await, (200, json!("b.txt")));

    // It belongs to that folder: elsewhere it is neither shown nor used, and it is there again when
    // the person comes back.
    dash.switch_to("project").await;
    assert_eq!(shown().await, "stopped");
    assert_eq!(files(&dash).await, (400, json!("sandbox_not_running")));
    dash.switch_to("other").await;
    assert_eq!(shown().await, "running");
    assert_eq!(files(&dash).await, (200, json!("b.txt")));

    // There is one at a time.
    dash.switch_to("project").await;
    assert_eq!(start().await, 200);
    assert_eq!(files(&dash).await, (200, json!("a.txt")));
    dash.switch_to("other").await;
    assert_eq!(shown().await, "stopped");
}

#[tokio::test]
async fn a_switch_while_a_sandbox_starts_does_not_leave_it_to_the_other_project() {
    let Some(dash) = dashboard().await else {
        return;
    };
    let slow = dash.top.path().join("slow");
    std::fs::write(&slow, "").unwrap();
    let start = dash.call("sandbox/start", json!({}));
    let switch = async {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        dash.switch_to("other").await;
        std::fs::remove_file(&slow).unwrap();
    };
    let ((status, started), ()) = tokio::join!(start, switch);
    assert_eq!(status, 400, "{started}");
    assert!(
        started["message"].as_str().unwrap().contains("switched"),
        "{started}"
    );
    assert_eq!(dash.get("sandbox").await["status"], "stopped");
    assert_eq!(files(&dash).await, (400, json!("sandbox_not_running")));
}

#[tokio::test]
async fn presets_themes_models_and_mode_settings_are_those_of_the_open_project() {
    let dash = Dashboard::with(|top, _| {
        for (folder, name, threshold) in [("project", "first", 0.61), ("other", "second", 0.93)] {
            let sandbox = json!({"id": format!("{name}-box"), "name": name});
            write(
                top,
                &format!("{folder}/.recode/sandboxes/{name}.json"),
                &sandbox.to_string(),
            );
            let model = json!({"provider": "anthropic", "model": format!("{name}-model")});
            let ui = json!({"ui": {"custom_models": [model], "decider_threshold": threshold}});
            write(
                top,
                &format!("{folder}/.recode/settings.json"),
                &ui.to_string(),
            );
            trust(top, folder);
        }
    })
    .await;
    for (folder, own, foreign, threshold) in [
        ("project", "first", "second", 0.61),
        ("other", "second", "first", 0.93),
    ] {
        dash.switch_to(folder).await;
        let presets = dash.get("sandbox").await["presets"].to_string();
        assert!(
            presets.contains(&format!("{own}-box")) && !presets.contains(&format!("{foreign}-box")),
            "{folder}: {presets}"
        );
        let models = dash.get("providers").await["models"].to_string();
        assert!(
            models.contains(&format!("{own}-model"))
                && !models.contains(&format!("{foreign}-model")),
            "{folder}: {models}"
        );
        let themes = dash.get("themes").await["project_themes_dir"].clone();
        assert!(
            themes.as_str().unwrap().contains(&format!("/{folder}/")),
            "{folder}: {themes}"
        );
        let mode = dash.get("orchestrator/config").await["decider"]["threshold"].clone();
        assert_eq!(mode, json!(threshold), "{folder}");
    }
}

#[tokio::test]
async fn a_prompt_is_routed_by_the_open_projects_address_only() {
    let mut asked = Vec::new();
    let mut addresses = Vec::new();
    for _ in 0..2 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        addresses.push(listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        asked.push(count.clone());
        // It hangs up, so the dashboard decides by itself. That it was asked is what counts.
        tokio::spawn(async move {
            while listener.accept().await.is_ok() {
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
    }
    let dash = Dashboard::with(|top, _| {
        for (folder, address) in ["project", "other"].iter().zip(&addresses) {
            let ui = json!({"ui": {"decider_url": format!("http://{address}/v1/systemone")}});
            write(
                top,
                &format!("{folder}/.recode/settings.json"),
                &ui.to_string(),
            );
            trust(top, folder);
        }
    })
    .await;
    let counts = || -> Vec<usize> {
        asked
            .iter()
            .map(|count| count.load(Ordering::SeqCst))
            .collect()
    };
    let prompt = json!({"prompt": "Rename the login form"});
    dash.switch_to("other").await;
    assert_eq!(dash.call("orchestrator/route", prompt.clone()).await.0, 200);
    let after_switch = counts();
    assert!(
        after_switch[0] == 0 && after_switch[1] > 0,
        "{after_switch:?}"
    );
    dash.switch_to("project").await;
    assert_eq!(dash.call("orchestrator/route", prompt).await.0, 200);
    assert!(
        counts()[0] > 0 && counts()[1] == after_switch[1],
        "{:?}",
        counts()
    );
}
