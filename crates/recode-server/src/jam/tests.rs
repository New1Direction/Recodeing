//! The jam over real HTTP: several painters at once, what each kind of person may do, and what a
//! page is sent.

use crate::tests::{spawn_test_server, temp_dirs, test_state};
use futures_util::StreamExt;
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

pub(super) struct App {
    pub(super) base: String,
    pub(super) token: String,
    pub(super) client: Client,
    pub(super) home: TempDir,
    pub(super) server: tokio::task::JoinHandle<()>,
}

impl App {
    pub(super) async fn start(labs: bool) -> Self {
        let home = TempDir::new().unwrap();
        Self::start_in(home, labs).await
    }

    pub(super) async fn start_in(home: TempDir, labs: bool) -> Self {
        let mut state = Arc::try_unwrap(test_state("mock", None)).ok().unwrap();
        state.dirs_override = Some(temp_dirs(&home.path().join("recode-home")));
        state.cloud_access.labs_for_this_run = Some(labs);
        let (base, token, server) = spawn_test_server(state).await;
        let client = Client::builder().no_proxy().build().unwrap();
        Self {
            base,
            token,
            client,
            home,
            server,
        }
    }

    pub(super) async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let response = self
            .client
            .post(format!("{}{path}", self.base))
            .header("Origin", &self.base)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .unwrap();
        (
            response.status(),
            response.json().await.unwrap_or(Value::Null),
        )
    }

    /// A swarm with these workers in it. In the tests a worker's own turn is only pretended.
    pub(super) async fn swarm(&self, workers: &[&str]) -> String {
        let (_, made) = self.post("/api/swarms", json!({ "goal": "paint" })).await;
        let id = made["swarm"]["id"].as_str().unwrap().to_string();
        for name in workers {
            let add = json!({ "action": "add", "name": name, "role": "Painter", "brief": "x" });
            assert_eq!(self.act(&id, add).await.0, StatusCode::OK);
        }
        id
    }

    pub(super) async fn act(&self, id: &str, body: Value) -> (StatusCode, Value) {
        self.post(&format!("/api/swarms/{id}/action"), body).await
    }

    pub(super) async fn watch(&self, id: &str) -> Page {
        Page::open(self.client.get(self.ticket(id).await).send().await.unwrap())
    }

    /// The address of one host stream. It carries a ticket and not the dashboard's token.
    pub(super) async fn ticket(&self, id: &str) -> String {
        let path = format!("/api/swarms/{id}/canvas/ticket");
        let (status, made) = self.post(&path, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{made}");
        let ticket = made["ticket"].as_str().unwrap();
        format!("{}/api/canvas/{ticket}/live", self.base)
    }

    pub(super) fn log(&self, id: &str) -> PathBuf {
        temp_dirs(&self.home.path().join("recode-home"))
            .data
            .join(format!("swarms/canvas/{id}.jsonl"))
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// A page's event stream.
pub(super) struct Page {
    pub(super) bytes:
        std::pin::Pin<Box<dyn futures_util::Stream<Item = reqwest::Result<bytes::Bytes>> + Send>>,
    pub(super) text: String,
}

impl Page {
    pub(super) fn open(response: reqwest::Response) -> Self {
        assert_eq!(response.status(), StatusCode::OK);
        Self {
            bytes: Box::pin(response.bytes_stream()),
            text: String::new(),
        }
    }

    /// The next event, or `None` when the server ends the stream.
    pub(super) async fn next(&mut self) -> Option<Value> {
        loop {
            if let Some(end) = self.text.find("\n\n") {
                let event: String = self.text.drain(..end + 2).collect();
                if let Some(data) = event.trim().strip_prefix("data: ") {
                    return Some(serde_json::from_str(data).unwrap());
                }
                continue;
            }
            let wait = tokio::time::timeout(Duration::from_secs(10), self.bytes.next());
            match wait.await.expect("an event within ten seconds") {
                Some(Ok(more)) => self.text.push_str(std::str::from_utf8(&more).unwrap()),
                _ => return None,
            }
        }
    }

    /// The next event of this type.
    pub(super) async fn next_of(&mut self, kind: &str) -> Value {
        loop {
            let event = self.next().await.expect("the stream goes on");
            if event["type"] == kind {
                return event;
            }
        }
    }
}

pub(super) fn dot(id: &str, layer: u8) -> Value {
    json!({ "id": id, "cx": 100, "cy": 100, "rx": 20, "ry": 20, "fill": "#a33", "layer": layer })
}

#[tokio::test]
async fn three_agents_draw_at_once_and_every_page_sees_the_same_canvas() {
    let app = App::start(false).await;
    let id = app.swarm(&["backdrop", "figure", "hands"]).await;
    let open = json!({ "action": "canvas", "author": "coordinator", "width": 400, "height": 600 });
    let (status, opened) = app.act(&id, open).await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    assert!(
        opened["marks"].as_str().unwrap().contains("rx"),
        "the format comes with it"
    );

    let mut early = app.watch(&id).await;
    assert_eq!(early.next_of("all").await["canvas"]["height"], 600);

    // Three painters, twenty calls each, none waiting for another.
    let painting = ["backdrop", "figure", "hands"].map(|by| {
        let (app, id) = (&app, &id);
        async move {
            for call in 0..20 {
                let marks: Vec<Value> = (0..5).map(|n| dot(&format!("{call}.{n}"), 3)).collect();
                let draw = json!({ "action": "draw", "author": by, "marks": marks });
                let (status, answer) = app.act(id, draw).await;
                assert_eq!(status, StatusCode::OK, "{answer}");
                assert_eq!(answer["drawn"], 5);
            }
        }
    });
    futures_util::future::join_all(painting).await;

    // The page that was open all along got every change once, in order.
    let mut seen = std::collections::BTreeMap::new();
    for expected in 2..=61_u64 {
        let event = early.next_of("op").await;
        assert_eq!(event["op"]["seq"], expected);
        for mark in event["op"]["put"].as_array().unwrap() {
            seen.insert(mark["z"].as_u64().unwrap(), mark.clone());
        }
    }
    // A page opened now starts from the same marks in the same order.
    let all = app.watch(&id).await.next_of("all").await;
    let late: Vec<Value> = all["marks"].as_array().unwrap().clone();
    assert_eq!(late.len(), 300);
    assert_eq!(late, seen.into_values().collect::<Vec<_>>());
}

#[tokio::test]
async fn an_agent_can_look_and_is_told_what_the_others_did() {
    let app = App::start(false).await;
    let id = app.swarm(&["one", "two"]).await;
    let (status, none) = app
        .act(&id, json!({ "action": "look", "author": "one" }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(none["error"].as_str().unwrap().contains("no canvas"));

    // Drawing opens a canvas when there is none, and says so.
    let draw = json!({ "action": "draw", "author": "one", "marks": [dot("sun", 2)] });
    let (_, first) = app.act(&id, draw).await;
    assert!(
        first["canvas"]
            .as_str()
            .unwrap()
            .starts_with("Canvas 1000x1000")
    );

    let (_, second) = app
        .act(
            &id,
            json!({ "action": "draw", "author": "two", "marks": [dot("sea", 1)] }),
        )
        .await;
    assert_eq!(second["others_drew"], "one/sun layer 2 box 80,80,40,40");

    let (status, look) = app
        .act(&id, json!({ "action": "look", "author": "one" }))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        look["png_base64"]
            .as_str()
            .unwrap()
            .starts_with("iVBORw0KGgo")
    );
    assert_eq!(look["others_drew"], "two/sea layer 1 box 80,80,40,40");
    assert!(
        look.get("swarm").is_none(),
        "a look does not carry the whole swarm"
    );

    let near = json!({ "action": "look", "author": "one", "region": [80, 80, 40] });
    assert_eq!(app.act(&id, near).await.0, StatusCode::BAD_REQUEST);

    // A name from outside the swarm cannot draw, and cannot pass for the host.
    let other = json!({ "action": "draw", "author": "nobody", "marks": [dot("x", 1)] });
    assert_eq!(app.act(&id, other).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_canvas_outlives_the_server_and_goes_with_its_swarm() {
    let app = App::start(false).await;
    let id = app.swarm(&["one"]).await;
    let draw = json!({ "action": "draw", "author": "one", "marks": [dot("sun", 2)] });
    app.act(&id, draw).await;
    assert_eq!(
        std::fs::read_to_string(app.log(&id))
            .unwrap()
            .lines()
            .count(),
        2
    );

    // Forgetting what is in memory stands in for a restart: the log is all that is left.
    super::locked(&super::jams().canvases).remove(&id);
    let all = app.watch(&id).await.next_of("all").await;
    assert_eq!(all["marks"][0]["id"], "sun");

    let deleted = app
        .client
        .delete(format!("{}/api/swarms/{id}", app.base))
        .header("Origin", &app.base)
        .bearer_auth(&app.token)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert!(!app.log(&id).exists());
}
