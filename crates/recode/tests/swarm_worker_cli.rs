//! A swarm worker as the dashboard really starts it: the `recode` binary runs the dashboard, the
//! dashboard runs `recode` again for the worker, and the worker talks to a scripted model server.
//! The server's own tests pretend a worker's turn, so only this one sees the command line.

use serde_json::{Value, json};
use std::{fs, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;

#[allow(dead_code)]
#[path = "../../recode-llm/tests/it/common.rs"]
mod test_server;

/// A reply that calls the `swarm` tool.
fn call(id: &str, input: Value) -> test_server::Reply {
    let reply = json!({"model": "fixture-model", "choices": [{"index": 0,
        "finish_reason": "tool_calls", "message": {"role": "assistant", "content": null,
        "tool_calls": [{"id": id, "type": "function",
            "function": {"name": "swarm", "arguments": input.to_string()}}]}}]});
    test_server::Reply::json(200, &reply.to_string())
}

#[tokio::test]
async fn a_worker_started_by_the_dashboard_draws_on_the_canvas_and_sees_it() {
    let finished = json!({"model": "fixture-model", "choices": [{"index": 0,
        "finish_reason": "stop",
        "message": {"role": "assistant", "content": "@coordinator [DONE] painted."}}]});
    let mark = json!({"id": "sun", "cx": 50, "cy": 50, "rx": 20, "ry": 20, "fill": "#e0a526"});
    let model = test_server::TestServer::start(vec![
        call("c1", json!({"action": "draw", "marks": [mark]})),
        call("c2", json!({"action": "look"})),
        test_server::Reply::json(200, &finished.to_string()),
    ])
    .await;
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    fs::create_dir(&project).unwrap();
    let mut dashboard = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(["dashboard", "--port", "0", "--provider", "local"])
        .args(["--model", "fixture-model", "--project"])
        .arg(&project)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home.path())
        .env("RECODE_HOME", home.path().join("state"))
        .env("RECODE_PRESS_AUTOSTART", "0")
        // The model server gives its answers in order, to whoever asks. Only the worker is to ask.
        .env("RECODE_NO_MODEL_CHECK", "1")
        .env("RECODE_LOCAL_CHAT_URL", format!("{}/v1", model.url()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(dashboard.stdout.take().unwrap()).lines();
    let link = loop {
        let line = timeout(Duration::from_secs(20), lines.next_line()).await;
        let line = line.expect("the dashboard's link").unwrap().unwrap();
        if let Ok(link) = url::Url::parse(line.trim()) {
            break link;
        }
    };
    let origin = link.origin().ascii_serialization();
    let token = link.fragment().unwrap().to_string();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = async |path: String, body: Value| -> Value {
        let request = client
            .post(format!("{origin}{path}"))
            .header("Origin", &origin);
        let response = request
            .bearer_auth(&token)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body: Value = response.json().await.unwrap();
        assert!(status.is_success(), "{path}: {body}");
        body
    };

    let made = post("/api/swarms".into(), json!({"goal": "Paint a sun"})).await;
    let action = format!(
        "/api/swarms/{}/action",
        made["swarm"]["id"].as_str().unwrap()
    );
    let open = json!({"action": "canvas", "width": 100, "height": 100});
    post(action.clone(), open).await;
    let add = json!({"action": "add", "name": "painter", "role": "Painter", "brief": "The sun."});
    post(action.clone(), add).await;
    let ended = post(
        action.clone(),
        json!({"action": "wait", "timeout_secs": 60}),
    )
    .await;

    let painter = &ended["swarm"]["members"][1];
    assert_eq!(painter["state"], "done", "{}", ended["swarm"]["posts"]);
    let sent = model.requests();
    assert_eq!(sent.len(), 3);
    let brief = sent[0].json()["messages"].to_string();
    assert!(
        brief.contains("shares one live canvas"),
        "the brief says there is a canvas"
    );
    assert!(
        sent[1].json()["messages"]
            .to_string()
            .contains("\\\"drawn\\\": 1")
    );
    let after_look = sent[2].json()["messages"].to_string();
    assert!(
        after_look.contains("data:image/png;base64,iVBORw0KGgo"),
        "the look came as an image"
    );

    dashboard.kill().await.unwrap();
}
