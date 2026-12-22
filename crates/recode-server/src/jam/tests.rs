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

struct App {
    base: String,
    token: String,
    client: Client,
    home: TempDir,
    server: tokio::task::JoinHandle<()>,
}

impl App {
    async fn start(labs: bool) -> Self {
        let home = TempDir::new().unwrap();
        Self::start_in(home, labs).await
    }

    async fn start_in(home: TempDir, labs: bool) -> Self {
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

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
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
    async fn swarm(&self, workers: &[&str]) -> String {
        let (_, made) = self.post("/api/swarms", json!({ "goal": "paint" })).await;
        let id = made["swarm"]["id"].as_str().unwrap().to_string();
        for name in workers {
            let add = json!({ "action": "add", "name": name, "role": "Painter", "brief": "x" });
            assert_eq!(self.act(&id, add).await.0, StatusCode::OK);
        }
        id
    }

    async fn act(&self, id: &str, body: Value) -> (StatusCode, Value) {
        self.post(&format!("/api/swarms/{id}/action"), body).await
    }

    async fn watch(&self, id: &str) -> Page {
        Page::open(self.client.get(self.ticket(id).await).send().await.unwrap())
    }

    /// The address of one host stream. It carries a ticket and not the dashboard's token.
    async fn ticket(&self, id: &str) -> String {
        let path = format!("/api/swarms/{id}/canvas/ticket");
        let (status, made) = self.post(&path, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{made}");
        let ticket = made["ticket"].as_str().unwrap();
        format!("{}/api/canvas/{ticket}/live", self.base)
    }

    fn log(&self, id: &str) -> PathBuf {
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
struct Page {
    bytes:
        std::pin::Pin<Box<dyn futures_util::Stream<Item = reqwest::Result<bytes::Bytes>> + Send>>,
    text: String,
}

impl Page {
    fn open(response: reqwest::Response) -> Self {
        assert_eq!(response.status(), StatusCode::OK);
        Self {
            bytes: Box::pin(response.bytes_stream()),
            text: String::new(),
        }
    }

    /// The next event, or `None` when the server ends the stream.
    async fn next(&mut self) -> Option<Value> {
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
    async fn next_of(&mut self, kind: &str) -> Value {
        loop {
            let event = self.next().await.expect("the stream goes on");
            if event["type"] == kind {
                return event;
            }
        }
    }
}

fn dot(id: &str, layer: u8) -> Value {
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

/// A guest's requests: no dashboard token, only the link.
struct Guest<'a> {
    client: &'a Client,
    link: String,
    name: &'a str,
}

impl Guest<'_> {
    fn url(&self, part: &str) -> String {
        let link = self.link.replace("/jam/", "/api/jam/");
        format!("{link}/{part}?name={}&window=ab12cd", self.name)
    }
    async fn post(&self, part: &str, body: Value) -> (StatusCode, Value) {
        let response = self
            .client
            .post(self.url(part))
            .json(&body)
            .send()
            .await
            .unwrap();
        (
            response.status(),
            response.json().await.unwrap_or(Value::Null),
        )
    }
    async fn watch(&self) -> reqwest::Response {
        self.client.get(self.url("live")).send().await.unwrap()
    }
}

async fn invite(app: &App, id: &str, may_draw: bool) -> String {
    let wanted = json!({ "swarm_id": id, "may_draw": may_draw });
    let (status, made) = app.post("/api/jam/invites", wanted).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    made["urls"][0].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_guest_draws_beside_the_agents_and_cannot_touch_their_marks() {
    let app = App::start(true).await;
    let id = app.swarm(&["face"]).await;
    let draw = json!({ "action": "draw", "author": "face", "marks": [dot("smile", 6)] });
    app.act(&id, draw).await;
    let mut host = app.watch(&id).await;
    host.next_of("all").await;

    let sam = Guest {
        client: &app.client,
        link: invite(&app, &id, true).await,
        name: "Sam",
    };
    let mut page = Page::open(sam.watch().await);
    let all = page.next_of("all").await;
    assert_eq!(all["me"], "guest:Sam.ab12cd");
    assert_eq!(
        all["names"],
        json!(["face", "host", "guest:Sam.ab12cd"]),
        "colours go by this"
    );
    assert_eq!(all["marks"][0]["id"], "smile");
    assert!(
        all.get("invites").is_none(),
        "links are for the host's eyes"
    );

    let hat = json!({ "marks": [dot("hat", 7)], "erase": ["face/smile"], "author": "face" });
    let (status, drew) = sam.post("draw", hat).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&drew["drawn"], drew["refused"].as_array().unwrap().len()),
        (&json!(1), 1)
    );
    let event = host.next_of("op").await;
    assert_eq!(event["op"]["by"], "guest:Sam.ab12cd");

    sam.post("cursor", json!({ "x": 12.34, "y": 50 })).await;
    let cursor = host.next_of("cursor").await;
    assert_eq!(
        (&cursor["x"], &cursor["by"]),
        (&json!(12.3), &json!("guest:Sam.ab12cd"))
    );

    // The agent hears about the hat like about anyone else's marks.
    let (_, look) = app
        .act(&id, json!({ "action": "look", "author": "face" }))
        .await;
    assert!(
        look["others_drew"]
            .as_str()
            .unwrap()
            .contains("guest:Sam.ab12cd/hat")
    );
}

#[tokio::test]
async fn a_guests_words_wait_for_the_host() {
    let app = App::start(true).await;
    let id = app.swarm(&["face"]).await;
    app.act(&id, json!({ "action": "canvas" })).await;
    let sam = Guest {
        client: &app.client,
        link: invite(&app, &id, true).await,
        name: "Sam",
    };
    let mut page = Page::open(sam.watch().await);
    page.next_of("all").await;

    let done = json!({ "action": "wait", "timeout_secs": 5 });
    let (_, waited) = app.act(&id, done).await;
    assert_eq!(waited["swarm"]["members"][1]["state"], "done");

    let text = "@face raise the left corner of the mouth";
    assert_eq!(
        sam.post("say", json!({ "text": text })).await.0,
        StatusCode::OK
    );
    let board = |swarm: Value| swarm["swarm"]["posts"].to_string();
    let (_, before) = app.act(&id, json!({ "action": "status" })).await;
    assert!(
        !board(before).contains("left corner"),
        "not on the board yet"
    );

    let all = app.watch(&id).await.next_of("all").await;
    assert_eq!(all["says"][0]["text"], text);
    let say = all["says"][0]["id"].as_u64().unwrap();
    let pass = format!("/api/swarms/{id}/canvas/says/{say}");
    assert_eq!(app.post(&pass, json!({})).await.0, StatusCode::OK);
    let (_, after) = app.act(&id, json!({ "action": "status" })).await;
    assert!(board(after.clone()).contains("From Sam, a guest on the canvas: @face raise"));
    let states = after["swarm"]["members"].as_array().unwrap();
    let face = states.iter().find(|m| m["name"] == "face").unwrap();
    assert_eq!(
        face["state"], "working",
        "a finished member a person names goes back to work"
    );
    // It went once: passing it on again finds nothing.
    assert_eq!(app.post(&pass, json!({})).await.0, StatusCode::NOT_FOUND);

    // The guest is not shown what waits for the host.
    app.act(&id, json!({ "action": "draw", "marks": [dot("last", 1)] }))
        .await;
    loop {
        let event = page.next().await.unwrap();
        assert!(
            !matches!(event["type"].as_str(), Some("says" | "invites")),
            "{event}"
        );
        if event["type"] == "op" {
            break;
        }
    }
}

#[tokio::test]
async fn a_watching_link_only_watches_and_a_closed_one_does_nothing() {
    let app = App::start(true).await;
    let id = app.swarm(&[]).await;
    app.act(&id, json!({ "action": "canvas" })).await;
    let link = invite(&app, &id, false).await;
    let ann = Guest {
        client: &app.client,
        link: link.clone(),
        name: "Ann",
    };
    let mut page = Page::open(ann.watch().await);
    assert_eq!(page.next_of("all").await["may_draw"], false);
    for (part, body) in [
        ("draw", json!({ "marks": [dot("x", 1)] })),
        ("say", json!({ "text": "hello" })),
    ] {
        assert_eq!(
            ann.post(part, body).await.0,
            StatusCode::FORBIDDEN,
            "{part}"
        );
    }

    let closed = app
        .client
        .delete(format!("{}/api/jam/invites/{id}", app.base))
        .header("Origin", &app.base)
        .bearer_auth(&app.token)
        .send()
        .await
        .unwrap();
    assert_eq!(closed.status(), StatusCode::OK);
    while page.next().await.is_some() {}
    assert_eq!(ann.watch().await.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        app.client.get(&link).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn links_need_labs_and_the_dashboard_and_the_canvas_needs_neither_labs_nor_a_link() {
    let app = App::start(false).await;
    let id = app.swarm(&[]).await;
    assert_eq!(
        app.act(&id, json!({ "action": "canvas" })).await.0,
        StatusCode::OK
    );
    let (status, off) = app
        .post("/api/jam/invites", json!({ "swarm_id": id }))
        .await;
    assert_eq!(
        (status, &off["error"]),
        (StatusCode::FORBIDDEN, &json!("labs_off"))
    );

    let canvas = format!("{}/api/swarms/{id}/canvas", app.base);
    let bare = app
        .client
        .get(format!("{canvas}/picture"))
        .send()
        .await
        .unwrap();
    assert_eq!(bare.status(), StatusCode::FORBIDDEN);
    let bare = app
        .client
        .post(format!("{canvas}/ticket"))
        .send()
        .await
        .unwrap();
    assert_eq!(bare.status(), StatusCode::FORBIDDEN);

    // A ticket opens one stream, and an address that has been used is worth nothing.
    let live = app.ticket(&id).await;
    assert!(!live.contains(&app.token));
    let mut page = Page::open(app.client.get(&live).send().await.unwrap());
    assert_eq!(page.next_of("all").await["me"], "host");
    let again = app.client.get(&live).send().await.unwrap();
    assert_eq!(again.status(), StatusCode::NOT_FOUND);

    let on = App::start(true).await;
    let id = on.swarm(&[]).await;
    let bare = on
        .client
        .post(format!("{}/api/jam/invites", on.base))
        .json(&json!({ "swarm_id": id }))
        .send()
        .await
        .unwrap();
    assert_eq!(bare.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_door_answers_the_canvas_and_nothing_else_and_shuts_with_its_last_link() {
    let app = App::start(true).await;
    let id = app.swarm(&[]).await;
    app.act(&id, json!({ "action": "canvas" })).await;
    let wanted = json!({ "swarm_id": id, "may_draw": true, "network": true });
    let (status, made) = app.post("/api/jam/invites", wanted).await;
    if status == StatusCode::BAD_REQUEST {
        // A machine with no network has no address to give, and says so.
        assert!(
            made["error"]
                .as_str()
                .unwrap()
                .contains("no network address"),
            "{made}"
        );
        return;
    }
    let port = super::invites::door_port().expect("an open door");
    let link = made["urls"][0].as_str().unwrap();
    assert!(link.contains(&format!(":{port}/jam/")), "{link}");
    let door = format!("http://127.0.0.1:{port}");
    let token = link.rsplit('/').next().unwrap();

    let sam = Guest {
        client: &app.client,
        link: format!("{door}/jam/{token}"),
        name: "Sam",
    };
    assert_eq!(
        app.client.get(&sam.link).send().await.unwrap().status(),
        StatusCode::OK
    );
    let mut page = Page::open(sam.watch().await);
    assert_eq!(page.next_of("all").await["may_draw"], true);
    assert_eq!(
        sam.post("draw", json!({ "marks": [dot("x", 1)] })).await.0,
        StatusCode::OK
    );
    assert_eq!(page.next_of("op").await["op"]["by"], "guest:Sam.ab12cd");

    // Even with the dashboard's own token, the dashboard is not behind this door.
    for path in [
        "/",
        "/api/swarms",
        "/api/labs",
        "/swarms.js",
        &format!("/api/swarms/{id}/canvas/picture"),
    ] {
        let answer = app
            .client
            .get(format!("{door}{path}"))
            .bearer_auth(&app.token)
            .send();
        assert_eq!(
            answer.await.unwrap().status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }

    super::invites::close(&id);
    let mut open = true;
    for _ in 0..100 {
        open = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok();
        if !open {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!open, "the port is still open");
}
