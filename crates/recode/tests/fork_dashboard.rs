//! Saved conversations in the real dashboard. A fork holds everything up to the chosen reply, and the
//! model is sent all of it. History lists those of the project that is open. The model is a small
//! server in this test.
#![cfg(unix)]

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Message, http::HeaderValue, http::header};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const WAIT: Duration = Duration::from_secs(20);

type Requests = Arc<Mutex<Vec<Value>>>;

/// Answers as Anthropic's API does: after a tool call when the person asks to read, late when they ask
/// to wait, and with an error when they ask it to break.
async fn answer(mut stream: TcpStream, requests: Requests) {
    let mut reader = BufReader::new(&mut stream);
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
        if line == "\r\n" {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.unwrap();
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 x\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await;
        return;
    };
    let last = request["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    requests.lock().unwrap().push(request);
    let last = last["content"].to_string();
    if last.contains("break") {
        let refused = b"HTTP/1.1 400 x\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}";
        let _ = stream.write_all(refused).await;
        return;
    }
    if last.contains("wait") {
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
    let (text, call) = match (last.contains("tool_result"), last.contains("read a.txt")) {
        (true, _) => ("Reply after reading", None),
        (_, true) => ("Let me look.", Some(json!({"path": "a.txt"}).to_string())),
        _ => ("A plain reply", None),
    };
    let mut events = vec![
        json!({"type": "message_start", "message": {"id": "m", "type": "message", "role": "assistant",
            "model": "test-model", "content": [], "stop_reason": null,
            "usage": {"input_tokens": 1, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    let stop = if call.is_some() {
        "tool_use"
    } else {
        "end_turn"
    };
    if let Some(input) = call {
        events.push(
            json!({"type": "content_block_start", "index": 1, "content_block":
            {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {}}}),
        );
        events.push(json!({"type": "content_block_delta", "index": 1, "delta":
            {"type": "input_json_delta", "partial_json": input}}));
        events.push(json!({"type": "content_block_stop", "index": 1}));
    }
    events.push(json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 1}}));
    events.push(json!({"type": "message_stop"}));
    let lines = events.iter().map(|event| {
        format!(
            "event: {}\ndata: {event}\n\n",
            event["type"].as_str().unwrap()
        )
    });
    let body: String = lines.collect();
    let head = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all((head + &body).as_bytes()).await;
}

struct Dashboard {
    top: tempfile::TempDir,
    _child: Child,
    origin: String,
    token: String,
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    requests: Requests,
}

impl Dashboard {
    async fn new() -> Self {
        let top = tempfile::tempdir().unwrap();
        let project = top.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("a.txt"), "what the file says\n").unwrap();
        let requests = Requests::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = listener.local_addr().unwrap();
        let seen = requests.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(answer(stream, seen.clone()));
            }
        });
        let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(["dashboard", "--project"])
            .arg(&project)
            .args(["--provider", "anthropic", "--model", "test-model"])
            .current_dir(&project)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", top.path())
            .env("RECODE_HOME", top.path().join("state"))
            .env("ANTHROPIC_API_KEY", "not-a-real-key")
            .env("ANTHROPIC_BASE_URL", format!("http://{model}"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let link = loop {
            let line = timeout(WAIT, lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let Some(at) = line.find("http://") {
                break line[at..].trim().to_string();
            }
        };
        let (origin, token) = link.split_once("/#").unwrap();
        let mut request = format!("{}/session", origin.replace("http:", "ws:"))
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
        let protocol = HeaderValue::from_str(&format!("recode-v1.{token}")).unwrap();
        headers.insert(header::SEC_WEBSOCKET_PROTOCOL, protocol);
        let (socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        Self {
            origin: origin.to_string(),
            token: token.to_string(),
            top,
            _child: child,
            socket,
            requests,
        }
    }

    async fn event(&mut self) -> Value {
        loop {
            let message = timeout(WAIT, self.socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let Message::Text(text) = message {
                return serde_json::from_str(&text).unwrap();
            }
        }
    }

    async fn send(&mut self, text: &str) {
        let line = json!({"type": "user", "message": {"content": text}}).to_string();
        self.socket.send(Message::Text(line.into())).await.unwrap();
    }

    /// Send a message and return the ids of the agent's replies, when it is done.
    async fn turn(&mut self, text: &str) -> Vec<String> {
        self.send(text).await;
        let mut ids = Vec::new();
        loop {
            let event = self.event().await;
            if event["type"] == "assistant" {
                ids.push(event["message"]["id"].as_str().unwrap().to_string());
            }
            if event["type"] == "system" && event["subtype"] == "idle" && !ids.is_empty() {
                return ids;
            }
        }
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.call(&format!("takes/{path}"), body).await
    }

    async fn call(&self, path: &str, body: Value) -> (u16, Value) {
        let request = reqwest::Client::new().post(format!("{}/api/{path}", self.origin));
        let request = request
            .bearer_auth(&self.token)
            .header("Origin", &self.origin);
        let answer = request.json(&body).send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap())
    }

    /// The titles in History, newest first, and the ids to open them with.
    async fn history(&self) -> Vec<(String, String)> {
        let request = reqwest::Client::new().get(format!("{}/api/takes", self.origin));
        let answer = request.bearer_auth(&self.token).send().await.unwrap();
        let listed: Value = answer.json().await.unwrap();
        let text = |value: &Value| value.as_str().unwrap().to_string();
        let takes = listed["takes"].as_array().unwrap().iter();
        takes
            .map(|take| (text(&take["title"]), text(&take["id"])))
            .collect()
    }

    /// Open the folder `name`, which is made when it is not there.
    async fn switch_to(&self, name: &str) {
        let path = self.top.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        let (status, switched) = self.call("workspaces/switch", json!({"path": path})).await;
        assert_eq!(status, 200, "{switched}");
    }

    /// What the model was sent last, as text.
    fn sent(&self) -> String {
        self.requests.lock().unwrap().last().unwrap()["messages"].to_string()
    }

    fn store(&self) -> recode_store::Store {
        let file: PathBuf = Path::new(self.top.path()).join("state/data/recode.db");
        recode_store::Store::open(file).unwrap()
    }
}

#[tokio::test]
async fn a_fork_holds_everything_up_to_the_reply_and_the_original_stays() {
    let mut dash = Dashboard::new().await;
    // Longer than the excerpt that a fork used to be.
    let long = format!("first {} END-OF-FIRST", "word ".repeat(400));
    dash.turn(&long).await;
    let replies = dash.turn("read a.txt").await;
    assert_eq!(replies.len(), 2, "one with the tool call, one after it");
    dash.turn("third").await;
    let store = dash.store();
    let page = recode_store::ReelPage::first(10);
    let original = store.reel(&Default::default(), &page).unwrap()[0]
        .take
        .clone();
    let whole = store.messages(&original.id).unwrap();

    // The reply that called the tool: its result comes along, or the copy could not go on.
    let (status, fork) = dash.post("fork", json!({"message": replies[0]})).await;
    assert_eq!(status, 200, "{fork}");
    let id = fork["take"]["id"]
        .as_str()
        .expect("a conversation of its own")
        .to_string();
    assert_ne!(id, original.id.as_str());
    let shown = fork["messages"].to_string();
    for part in [
        "END-OF-FIRST",
        "read a.txt",
        "Let me look.",
        "what the file says",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    assert!(
        !shown.contains("Reply after reading") && !shown.contains("third"),
        "{shown}"
    );

    // The page can fork again from what it was given.
    let again = fork["messages"].as_array().unwrap().iter();
    let ids: Vec<&Value> = again
        .filter(|m| m["type"] == "assistant")
        .map(|m| &m["message"]["id"])
        .collect();
    assert_eq!(ids[1], replies[0].as_str());

    dash.turn("another way").await;
    let sent = dash.sent();
    for part in [
        "END-OF-FIRST",
        "Let me look.",
        "tool_use",
        "what the file says",
        "another way",
    ] {
        assert!(sent.contains(part), "{part}: {sent}");
    }
    assert!(
        !sent.contains("third") && !sent.contains("Reply after reading"),
        "{sent}"
    );
    assert_eq!(store.messages(&original.id).unwrap(), whole);

    // The original goes on where it was.
    let (status, _) = dash
        .post(&format!("{}/resume", original.id), json!({}))
        .await;
    assert_eq!(status, 200);
    dash.turn("fourth").await;
    let sent = dash.sent();
    assert!(
        sent.contains("third") && !sent.contains("another way"),
        "{sent}"
    );
}

#[tokio::test]
async fn the_whole_conversation_is_forked_under_the_name_it_is_given() {
    let mut dash = Dashboard::new().await;
    let (status, nothing) = dash.post("fork", json!({})).await;
    assert_eq!(
        (status, &nothing["error"]),
        (409, &json!("nothing_to_fork")),
        "{nothing}"
    );

    let replies = dash.turn("one").await;
    let (status, fork) = dash
        .post("fork", json!({"title": "Try it with Redis"}))
        .await;
    assert_eq!(status, 200, "{fork}");
    assert_eq!(fork["take"]["title"], "Try it with Redis");
    let (status, fork) = dash.post("fork", json!({"message": replies[0]})).await;
    assert_eq!(status, 200, "{fork}");
    assert_eq!(fork["take"]["title"], "Fork of Try it with Redis");

    let elsewhere = recode_core::MessageId::new();
    let (status, error) = dash
        .post("fork", json!({"message": elsewhere.as_str()}))
        .await;
    assert_eq!(
        (status, &error["error"]),
        (404, &json!("message_not_found")),
        "{error}"
    );

    // While the agent works its turn would be cut off, so nothing is forked and it goes on.
    dash.send("wait a little").await;
    while dash.event().await["type"] != "user" {}
    let (status, error) = dash.post("fork", json!({})).await;
    assert_eq!(
        (status, &error["error"]),
        (409, &json!("turn_running")),
        "{error}"
    );
    while dash.event().await["type"] != "assistant" {}
    let takes = dash
        .store()
        .reel(&Default::default(), &recode_store::ReelPage::first(10))
        .unwrap();
    assert_eq!(takes.len(), 3);
}

#[tokio::test]
async fn a_conversation_whose_last_turn_failed_goes_on_in_a_fork() {
    let mut dash = Dashboard::new().await;
    let replies = dash.turn("one").await;
    dash.send("break").await;
    while dash.event().await["subtype"] != "closed" {}

    // From the reply before it, and with the message that failed.
    for (fork, failed) in [(json!({"message": replies[0]}), false), (json!({}), true)] {
        let (status, fork) = dash.post("fork", fork).await;
        assert_eq!(status, 200, "{fork}");
        assert_eq!(
            fork["messages"].to_string().contains("break"),
            failed,
            "{fork}"
        );
        if !failed {
            dash.turn("two").await;
            let sent = dash.sent();
            assert!(sent.contains("one") && !sent.contains("break"), "{sent}");
            let (status, _) = dash
                .post(
                    &format!("{}/resume", fork["forked_from"].as_str().unwrap()),
                    json!({}),
                )
                .await;
            assert_eq!(status, 200);
        }
    }
}

#[tokio::test]
async fn a_conversation_in_a_project_switched_to_can_be_forked() {
    let mut dash = Dashboard::new().await;
    let other = dash.top.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let (status, switched) = dash.call("workspaces/switch", json!({"path": other})).await;
    assert_eq!(status, 200, "{switched}");
    let replies = dash.turn("one").await;
    let (status, fork) = dash.post("fork", json!({"message": replies[0]})).await;
    assert_eq!(status, 200, "{fork}");
    dash.turn("two").await;
    assert!(dash.sent().contains("one"));
}

#[tokio::test]
async fn history_follows_a_switch_to_another_project() {
    let titles = |listed: &[(String, String)]| -> Vec<String> {
        listed.iter().map(|(title, _)| title.clone()).collect()
    };
    let mut dash = Dashboard::new().await;
    dash.turn("in the first").await;
    dash.switch_to("other").await;
    assert_eq!(titles(&dash.history().await), [""; 0]);
    dash.turn("in the second").await;
    let second = dash.history().await;
    assert_eq!(titles(&second), ["in the second"]);

    // It can be read and opened from there, and goes on.
    let request = reqwest::Client::new().get(format!("{}/api/takes/{}", dash.origin, second[0].1));
    let read = request.bearer_auth(&dash.token).send().await.unwrap();
    assert_eq!(read.status().as_u16(), 200);
    let (status, opened) = dash
        .post(&format!("{}/resume", second[0].1), json!({}))
        .await;
    assert_eq!(status, 200, "{opened}");
    dash.turn("more").await;
    let sent = dash.sent();
    assert!(
        sent.contains("in the second") && sent.contains("more"),
        "{sent}"
    );

    // And back. What belongs to the other folder does not open here.
    dash.switch_to("project").await;
    let first = dash.history().await;
    assert_eq!(titles(&first), ["in the first"]);
    let (status, refused) = dash
        .post(&format!("{}/resume", second[0].1), json!({}))
        .await;
    assert_eq!(status, 404, "{refused}");
    let (status, _) = dash
        .post(&format!("{}/resume", first[0].1), json!({}))
        .await;
    assert_eq!(status, 200);
    dash.turn("again").await;
    assert!(dash.sent().contains("in the first"));
}

#[tokio::test]
async fn history_shows_a_project_that_was_not_used_for_a_while() {
    let mut dash = Dashboard::new().await;
    dash.turn("long ago").await;
    let store = dash.store();
    let model = recode_core::ModelRef::new("anthropic", "test-model");
    for _ in 0..60 {
        let take = recode_store::NewTake::new(
            "/elsewhere",
            "/elsewhere",
            Default::default(),
            model.clone(),
        );
        store.create_take(&take).unwrap();
    }
    let listed = dash.history().await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].0, "long ago");
}
