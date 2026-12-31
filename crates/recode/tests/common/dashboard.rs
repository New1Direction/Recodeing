//! Drives the real dashboard, with a small server in the place of the model.
#![allow(dead_code)]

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

/// Answers as Anthropic's API does: after a tool call when the person asks to read or write, late when they ask
/// to wait, with a break before the end when they ask it to speak slowly, and with an error when they ask it to
/// break.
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
    // The program can say something of its own after what the person said.
    let mut messages = request["messages"].as_array().unwrap().iter();
    let last = messages.rfind(|message| message["role"] == "user");
    let last = last.unwrap().clone();
    let model = request["model"].clone();
    requests.lock().unwrap().push(request);
    let last = last["content"].to_string();
    if last.contains("break") {
        let refused = b"HTTP/1.1 400 x\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}";
        let _ = stream.write_all(refused).await;
        return;
    }
    if last.contains("wait long") {
        tokio::time::sleep(Duration::from_secs(5)).await;
    } else if last.contains("wait") {
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
    let write = json!({"path": "new.txt", "content": "written by the agent"});
    let (text, calls) = if last.contains("tool_result") {
        ("Reply after the tool", vec![])
    } else if last.contains("read a.txt") {
        let input = json!({"path": "a.txt"});
        ("Let me look.", vec![("read_file", input)])
    } else if last.contains("write new.txt") {
        ("Writing it.", vec![("write_file", write)])
    } else if let Some((_, rest)) = last.split_once("please touch ") {
        let path = rest.split(['"', '\\', ' ', '\n']).next().unwrap();
        let input = json!({"command": format!("touch {path}")});
        ("Leaving.", vec![("execute_command", input)])
    } else if let Some((_, rest)) = last.split_once("please leave ") {
        // A program that puts itself in the background, as a database does. Its name is for the list of processes.
        let name = rest.split(['"', '\\', ' ', '\n']).next().unwrap();
        let program = "exit 0 if fork; POSIX::setsid(); exit 0 if fork; \
            close STDIN; close STDOUT; close STDERR; sleep 60";
        let stays = match last.contains("and stay") {
            true => "; sleep 20",
            false => "",
        };
        let input = json!({"command": format!("perl -MPOSIX -e '{program}' {name}{stays}")});
        ("Leaving one.", vec![("execute_command", input)])
    } else if let Some((_, rest)) = last.split_once("please add to ") {
        let path = rest.split(['"', '\\', ' ', '\n']).next().unwrap();
        let input = json!({"command": format!("echo more >> {path}")});
        ("Adding a line.", vec![("execute_command", input)])
    } else if last.contains("run something long") {
        let input = json!({"command": long_command()});
        (
            "Running it.",
            vec![("execute_command", input), ("write_file", write)],
        )
    } else {
        ("A plain reply", vec![])
    };
    // $10 with `claude-sonnet-5-5`.
    let output = if last.contains("costly") {
        1_000_000
    } else {
        1
    };
    let mut events = vec![
        json!({"type": "message_start", "message": {"id": "m", "type": "message", "role": "assistant",
            "model": model, "content": [], "stop_reason": null,
            "usage": {"input_tokens": 1, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    let stop = if calls.is_empty() {
        "end_turn"
    } else {
        "tool_use"
    };
    for (at, (name, input)) in (1..).zip(calls) {
        events.push(
            json!({"type": "content_block_start", "index": at, "content_block":
            {"type": "tool_use", "id": format!("toolu_{at}"), "name": name, "input": {}}}),
        );
        events.push(json!({"type": "content_block_delta", "index": at, "delta":
            {"type": "input_json_delta", "partial_json": input.to_string()}}));
        events.push(json!({"type": "content_block_stop", "index": at}));
    }
    events.push(json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": output}}));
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
    let slowly = last.contains("speak slowly");
    let end = slowly.then(|| body.find("event: content_block_stop"));
    let (first, rest) = body.split_at(end.flatten().unwrap_or(body.len()));
    let _ = stream.write_all((head + first).as_bytes()).await;
    if !rest.is_empty() {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let _ = stream.write_all(rest.as_bytes()).await;
    }
}

/// A `sleep` that no other test program has.
pub fn long_sleep() -> String {
    format!("sleep 31.{}", std::process::id())
}

/// What the model runs when it is asked to run something long. It says when it has begun.
pub fn long_command() -> String {
    let sleep = long_sleep();
    format!("echo begun | tee begun.txt; {sleep}; touch late.txt")
}

/// Whether `event` is the one that the agent or the dashboard calls `subtype`.
pub fn is(event: &Value, subtype: &str) -> bool {
    event["subtype"] == subtype
}

/// A message of the person's, as the page sends it.
pub fn message(id: &str, text: &str) -> Value {
    json!({"type": "user", "id": id, "message": {"content": text}})
}

/// What a person does after reading the settings file of a project.
pub fn trust(top: &Path, folder: &str) {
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

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Connect as a page does. `query` says which chat, and what of it the page has already.
async fn connect(origin: &str, token: &str, query: &str) -> Socket {
    let mut request = format!("{}/session{query}", origin.replace("http:", "ws:"))
        .into_client_request()
        .unwrap();
    let headers = request.headers_mut();
    headers.insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
    let protocol = HeaderValue::from_str(&format!("recode-v1.{token}")).unwrap();
    headers.insert(header::SEC_WEBSOCKET_PROTOCOL, protocol);
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

/// The next event, or `None` when the dashboard closed the connection.
async fn next_event(socket: &mut Socket) -> Option<Value> {
    loop {
        match timeout(WAIT, socket.next()).await.unwrap() {
            Some(Ok(Message::Text(text))) => return Some(serde_json::from_str(&text).unwrap()),
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return None,
            Some(Ok(_)) => {}
        }
    }
}

/// One more page on the dashboard, beside the one that `Dashboard` holds itself.
pub struct Page(Socket);

impl Page {
    /// The next event, or `None` when the dashboard closed the connection.
    pub async fn event(&mut self) -> Option<Value> {
        next_event(&mut self.0).await
    }

    /// The events up to the first one that `last` is true for, which comes last.
    pub async fn until(&mut self, last: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut events = Vec::new();
        loop {
            let event = self.event().await;
            let event = event.unwrap_or_else(|| panic!("closed after {events:#?}"));
            let is_last = last(&event);
            events.push(event);
            if is_last {
                return events;
            }
        }
    }

    pub async fn send(&mut self, line: Value) {
        self.send_text(&line.to_string()).await;
    }

    pub async fn send_text(&mut self, text: &str) {
        self.0.send(Message::Text(text.into())).await.unwrap();
    }

    /// Send a message, and give what the page is told until the agent waits for the next one.
    pub async fn turn(&mut self, id: &str, text: &str) -> Vec<Value> {
        self.send(message(id, text)).await;
        self.until(|event| is(event, "idle")).await
    }
}

/// The real dashboard on a project in a folder of its own.
pub struct Dashboard {
    pub top: tempfile::TempDir,
    pub child: Child,
    origin: String,
    token: String,
    socket: Socket,
    requests: Requests,
}

impl Dashboard {
    pub async fn new() -> Self {
        Self::with(|_, _| {}).await
    }

    /// Like `new`, after `prepare` was given the folder that holds everything and the command.
    pub async fn with(prepare: impl FnOnce(&Path, &mut Command)) -> Self {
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        command
            .args(["dashboard", "--project"])
            .arg(&project)
            .args(["--provider", "anthropic", "--model", "test-model"])
            .current_dir(&project)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", top.path())
            .env("RECODE_HOME", top.path().join("state"))
            .env("RECODE_PRESS_AUTOSTART", "0")
            .env("ANTHROPIC_API_KEY", "not-a-real-key")
            .env("ANTHROPIC_BASE_URL", format!("http://{model}"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(temp) = std::env::var_os("TMPDIR") {
            command.env("TMPDIR", temp);
        }
        prepare(top.path(), &mut command);
        let mut child = command.spawn().unwrap();
        // The dashboard still prints a reminder after the link. Keep the pipe open
        // with the child when the reader goes out of scope.
        let mut lines = BufReader::new(child.stdout.as_mut().unwrap()).lines();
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
        let socket = connect(origin, token, "").await;
        Self {
            origin: origin.to_string(),
            token: token.to_string(),
            top,
            child,
            socket,
            requests,
        }
    }

    pub fn port(&self) -> u16 {
        let port = self.origin.rsplit(':').next().unwrap();
        port.parse().unwrap()
    }

    pub async fn event(&mut self) -> Value {
        next_event(&mut self.socket).await.unwrap()
    }

    /// Open one more page. `query` says which chat, and what of it the page has already.
    pub async fn page(&self, query: &str) -> Page {
        self.page_of(&self.token, query).await
    }

    /// Like `page`, for whoever has the link with `token`.
    pub async fn page_of(&self, token: &str, query: &str) -> Page {
        Page(connect(&self.origin, token, query).await)
    }

    /// End the link with the id `share`.
    pub async fn revoke(&self, share: &str) {
        let request = reqwest::Client::new().delete(format!("{}/api/shares/{share}", self.origin));
        let request = request
            .bearer_auth(&self.token)
            .header("Origin", &self.origin);
        assert_eq!(request.send().await.unwrap().status().as_u16(), 200);
    }

    /// The name of the chat that this page itself shows. Ask before anything else.
    pub async fn own_chat(&mut self) -> String {
        let ready = self.event().await;
        assert_eq!(ready["subtype"], "ready", "{ready}");
        let name = ready["chat"].as_str();
        name.expect("a chat has a name").to_string()
    }

    /// A page on `chat` that has been told everything there is.
    pub async fn page_on(&self, chat: &str) -> Page {
        let mut page = self.page(&format!("?chat={chat}")).await;
        page.until(|event| is(event, "caught_up")).await;
        page
    }

    pub async fn send(&mut self, text: &str) {
        let line = json!({"type": "user", "message": {"content": text}}).to_string();
        self.socket.send(Message::Text(line.into())).await.unwrap();
    }

    /// Send a message and return the ids of the agent's replies, when it is done.
    pub async fn turn(&mut self, text: &str) -> Vec<String> {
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

    pub async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.call(&format!("takes/{path}"), body).await
    }

    pub async fn call(&self, path: &str, body: Value) -> (u16, Value) {
        self.try_call(path, body).await.unwrap()
    }

    /// Like `call`, from the page that shows `chat`.
    pub async fn call_in(&self, chat: &str, path: &str, body: Value) -> (u16, Value) {
        let request = reqwest::Client::new().post(format!("{}/api/{path}", self.origin));
        let request = request
            .bearer_auth(&self.token)
            .header("Origin", &self.origin)
            .header("x-recode-chat", chat);
        let answer = request.json(&body).send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap())
    }

    /// Like `call`, for a dashboard that may end before it answers.
    pub async fn try_call(&self, path: &str, body: Value) -> reqwest::Result<(u16, Value)> {
        let request = reqwest::Client::new().post(format!("{}/api/{path}", self.origin));
        let request = request
            .bearer_auth(&self.token)
            .header("Origin", &self.origin);
        let answer = request.json(&body).send().await?;
        Ok((answer.status().as_u16(), answer.json().await?))
    }

    /// What the page would be told by `path`.
    pub async fn get(&self, path: &str) -> Value {
        self.get_in(None, path).await
    }

    /// Like `get`, from the page that shows `chat`.
    pub async fn get_in(&self, chat: Option<&str>, path: &str) -> Value {
        let request = reqwest::Client::new().get(format!("{}/api/{path}", self.origin));
        let mut request = request.bearer_auth(&self.token);
        if let Some(chat) = chat {
            request = request.header("x-recode-chat", chat);
        }
        let answer = request.send().await.unwrap();
        assert_eq!(answer.status().as_u16(), 200, "{path}");
        answer.json().await.unwrap()
    }

    /// The titles in History, newest first, and the ids to open them with.
    pub async fn history(&self) -> Vec<(String, String)> {
        let listed = self.get("takes").await;
        let text = |value: &Value| value.as_str().unwrap().to_string();
        let takes = listed["takes"].as_array().unwrap().iter();
        takes
            .map(|take| (text(&take["title"]), text(&take["id"])))
            .collect()
    }

    /// Open the folder `name`, which is made when it is not there.
    pub async fn switch_to(&self, name: &str) {
        let path = self.top.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        let (status, switched) = self.call("workspaces/switch", json!({"path": path})).await;
        assert_eq!(status, 200, "{switched}");
    }

    /// The models that were asked, in order, each with the messages it was sent.
    pub fn asked(&self) -> Vec<(String, String)> {
        let requests = self.requests.lock().unwrap();
        let of = |request: &Value| {
            let model = request["model"].as_str().unwrap().to_string();
            (model, request["messages"].to_string())
        };
        requests.iter().map(of).collect()
    }

    /// What the model was told before the conversation, in the last request.
    pub fn prompt(&self) -> String {
        self.requests.lock().unwrap().last().unwrap()["system"].to_string()
    }

    /// What the model was sent last, as text.
    pub fn sent(&self) -> String {
        self.requests.lock().unwrap().last().unwrap()["messages"].to_string()
    }

    pub fn store(&self) -> recode_store::Store {
        let file: PathBuf = Path::new(self.top.path()).join("state/data/recode.db");
        recode_store::Store::open(file).unwrap()
    }
}
