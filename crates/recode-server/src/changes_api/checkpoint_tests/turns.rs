//! A rewind next to a turn of the agent, to another rewind, and to a tab that is closed.

use super::Project;
use crate::theirs::Theirs;
use futures_util::{Sink, Stream, StreamExt};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Message, http::HeaderValue, http::header};

/// Long enough for something that must not happen to show.
const A_MOMENT: Duration = Duration::from_millis(700);

/// Stands in for `recode`: says it is ready, writes to the project for each message it gets, and ends
/// its turn when the message says so.
const AGENT: &str = r#"#!/bin/sh
line() { printf '{"type":"system","subtype":"%s","session_id":"tk_test"%s}\n' "$1" "$2"; }
line init ',"protocol":"recode-line@v1"'
while IFS= read -r message; do
  printf '%s\n' "$message" >> "$0.got"
  case "$message" in
    *finish*) line turn_finished ;;
    *) echo "written by the agent" > a.txt ;;
  esac
done
"#;

fn script(file: PathBuf, text: &str) -> PathBuf {
    std::fs::write(&file, text).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&file, mode).unwrap();
    file
}

fn beside(file: &Path, ending: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(ending);
    name.into()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never happened: {what}");
}

/// A live chat in a project.
struct Chat {
    project: Project,
    agent: PathBuf,
}

impl Chat {
    async fn open() -> Self {
        Self::open_in("live").await
    }

    async fn open_in(mode: &str) -> Self {
        let project = Project::open().await;
        let dir = project.dir.clone();
        drop(project);
        let agent = script(dir.path().join("agent"), AGENT);
        let project = Project::serve(dir, mode, false, agent.clone()).await;
        Self { project, agent }
    }

    /// What the agent was sent so far.
    fn got(&self) -> String {
        std::fs::read_to_string(beside(&self.agent, ".got")).unwrap_or_default()
    }

    /// The page's connection to the chat.
    async fn connect(
        &self,
    ) -> impl Sink<Message, Error = impl std::fmt::Debug> + Stream<Item = impl std::fmt::Debug>
    {
        let address = format!("{}/session", self.project.base.replace("http:", "ws:"));
        let mut request = address.into_client_request().unwrap();
        let headers = request.headers_mut();
        let origin = HeaderValue::from_str(&self.project.base).unwrap();
        headers.insert(header::ORIGIN, origin);
        let protocol = format!("recode-v1.{}", self.project.token);
        let protocol = HeaderValue::from_str(&protocol).unwrap();
        headers.insert(header::SEC_WEBSOCKET_PROTOCOL, protocol);
        tokio_tungstenite::connect_async(request).await.unwrap().0
    }
}

async fn say(page: &mut (impl Sink<Message> + Unpin), text: &str) {
    let line = json!({ "type": "user", "message": { "content": text } }).to_string();
    let sent = futures_util::SinkExt::send(page, Message::Text(line.into())).await;
    assert!(sent.is_ok(), "the message was sent");
}

#[tokio::test]
async fn a_turn_does_not_start_while_a_rewind_is_under_way() {
    let chat = Chat::open().await;
    let mut page = Box::pin(chat.connect().await);
    let saved = chat.project.checkpoint("good").await;
    chat.project.write("a.txt", "an hour of work\n");
    let (rewind, held) = chat.project.held_rewind(&saved).await;

    say(&mut page, "write something").await;
    tokio::time::sleep(A_MOMENT).await;
    assert_eq!(chat.got(), "", "the agent waits");
    drop(held);
    let (status, body) = rewind.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    until("the agent gets the message", || !chat.got().is_empty()).await;
    let agents = || chat.project.read("a.txt").unwrap() == "written by the agent\n";
    until("the agent writes", agents).await;

    say(&mut page, "finish").await;
    let safety = body["rewind"]["safety_checkpoint"].clone();
    let undo = json!({ "checkpoint_id": safety });
    // The turn is over a moment after the agent says so.
    let mut status = StatusCode::CONFLICT;
    for _ in 0..100 {
        status = chat.project.post("rewind", undo.clone()).await.0;
        if status != StatusCode::CONFLICT {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(status, StatusCode::OK);
    assert_eq!(chat.project.read("a.txt").unwrap(), "an hour of work\n");
}

#[tokio::test]
async fn a_rewind_is_refused_during_a_real_turn() {
    let chat = Chat::open().await;
    let mut page = Box::pin(chat.connect().await);
    let saved = chat.project.checkpoint("good").await;
    say(&mut page, "write something").await;
    let agents = || chat.project.read("a.txt").unwrap() == "written by the agent\n";
    until("the agent writes", agents).await;
    let body = json!({ "checkpoint_id": saved });
    let (status, body) = chat.project.post("rewind", body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "turn_running");
    assert!(agents(), "nothing was put back");
}

#[tokio::test]
async fn a_second_rewind_waits_for_the_first() {
    let chat = Chat::open().await;
    let project = &chat.project;
    project.write("a.txt", "one\n");
    let one = project.checkpoint("one").await;
    project.write("a.txt", "two\n");
    let two = project.checkpoint("two").await;
    project.write("a.txt", "an hour of work\n");
    let (first, held) = project.held_rewind(&one).await;

    let body = json!({ "checkpoint_id": two });
    let request = project.request("rewind", &body);
    let second = tokio::spawn(async move {
        let reply = request.send().await.unwrap();
        (reply.status(), reply.json::<Value>().await.unwrap())
    });
    tokio::time::sleep(A_MOMENT).await;
    assert!(!second.is_finished(), "one at a time");
    assert_eq!(project.read("a.txt").unwrap(), "an hour of work\n");
    drop(held);
    let (status, first) = first.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{first}");
    let (status, second) = second.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(project.read("a.txt").unwrap(), "two\n");
    let safety = |body: &Value| {
        body["rewind"]["safety_checkpoint"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    project.rewind(&safety(&second)).await;
    assert_eq!(project.read("a.txt").unwrap(), "one\n");
    project.rewind(&safety(&first)).await;
    assert_eq!(project.read("a.txt").unwrap(), "an hour of work\n");
}

/// A project can lie in a folder that the commands of an agent somewhere else may write.
#[tokio::test]
async fn a_chat_does_not_start_behind_a_link_in_the_place_of_its_project() {
    for mode in ["live", "demo"] {
        let chat = Chat::open_in(mode).await;
        let root = chat.project.root();
        let theirs = Theirs::like(&root, "main");
        theirs.take_place(&root);

        let mut page = Box::pin(chat.connect().await);
        let told = tokio::time::timeout(A_MOMENT, page.next()).await;
        // The page can be told that there is no session, and closed: then this message goes nowhere.
        let line = json!({ "type": "user", "message": { "content": "write something" } });
        let line = Message::Text(line.to_string().into());
        let _ = futures_util::SinkExt::send(&mut page, line).await;
        tokio::time::sleep(A_MOMENT).await;

        assert_eq!(chat.got(), "", "{mode}: no agent was started");
        theirs.assert_untouched();
        let told = format!("{told:?}");
        assert!(told.contains("Could not start Recode"), "{mode}: {told}");
    }
}

#[tokio::test]
async fn a_rewind_goes_on_when_the_tab_is_closed() {
    let chat = Chat::open().await;
    let saved = chat.project.checkpoint("good").await;
    chat.project.write("a.txt", "an hour of work\n");
    let (rewind, held) = chat.project.held_rewind(&saved).await;
    rewind.abort();
    assert!(rewind.await.unwrap_err().is_cancelled());
    tokio::time::sleep(A_MOMENT).await;
    drop(held);
    let project = &chat.project;
    until("the files go back", || {
        project.read("a.txt").unwrap() == "a1\n" && project.read("b.txt").unwrap() == "b1\n"
    })
    .await;
}
