//! What a page is told while the conversation goes on.

use super::*;
use crate::debugger_api::viewed;
use std::time::Duration;

/// A page that follows a conversation.
pub(super) struct Page {
    answer: reqwest::Response,
    read: String,
}

impl Page {
    /// Of the stream with this name.
    pub(super) async fn of(chat: &Recorded, name: &str) -> Self {
        Self::at(chat, &format!("/api/debugger/threads/{}/{name}", chat.take)).await
    }

    pub(super) async fn at(chat: &Recorded, address: &str) -> Self {
        let answer = chat
            .client
            .get(format!("{}{address}", chat.origin))
            .bearer_auth("secret")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        let kind = answer.headers()["content-type"]
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(kind, "text/event-stream");
        Self {
            answer,
            read: String::new(),
        }
    }

    pub(super) async fn next(&mut self) -> Value {
        let read = async {
            loop {
                if let Some((event, rest)) = self.read.split_once("\n\n") {
                    let data = event.strip_prefix("data: ").map(str::to_owned);
                    self.read = rest.to_owned();
                    if let Some(data) = data {
                        return serde_json::from_str(&data).unwrap();
                    }
                    continue;
                }
                let chunk = self
                    .answer
                    .chunk()
                    .await
                    .unwrap()
                    .expect("the stream ended");
                self.read.push_str(std::str::from_utf8(&chunk).unwrap());
            }
        };
        let read = tokio::time::timeout(Duration::from_secs(10), read);
        read.await.expect("nothing came")
    }

    /// Reads until `is_it` is told.
    async fn until(&mut self, is_it: impl Fn(&Value) -> bool) -> Value {
        loop {
            let news = self.next().await;
            if is_it(&news) {
                return news;
            }
        }
    }
}

/// Whether `news` has the event of a call in this state.
fn has(news: &Value, label: &str, state: u64) -> bool {
    let changed = news["changed"].as_array().into_iter().flatten();
    { changed }.any(|event| event[10] == label && event[5] == state)
}

#[tokio::test]
async fn a_page_is_told_what_happens_when_it_happens() {
    let mut chat = worked().await;
    let known = chat.get("").await["summary"]["events"].as_u64().unwrap();
    let (mut one, mut two) = (Page::of(&chat, "live").await, Page::of(&chat, "live").await);
    let first = one.next().await;
    assert_eq!(first["events"], known);
    assert_eq!(first["is_behind"], false);
    assert_eq!(first["is_open"], false);
    two.next().await;

    chat.begin("again");
    chat.asks(vec![call(
        "d1",
        "execute_command",
        json!({"command": "ls"}),
    )]);
    chat.starts("d1");
    let news = one.until(|news| has(news, "ls", 0)).await;
    assert_eq!(news["is_open"], true);
    chat.ends("d1", "a.txt", End::Done);
    one.until(|news| has(news, "ls", 1)).await;
    chat.asks(vec![Block::text("done")]);
    chat.end();
    let last = one.until(|news| news["is_open"] == false).await;
    assert!(last["events"].as_u64().unwrap() > known);
    // The other page was told the same.
    two.until(|news| has(news, "ls", 1)).await;
}

#[tokio::test]
async fn a_page_can_follow_before_anything_was_recorded() {
    let mut chat = Recorded::new().await;
    let folder = recode_debugger::folder(&chat.store, &chat.take).unwrap();
    // A chat of which only the journal knows anything, until it goes on with a recording.
    let recording = folder.join(recode_debugger::trace::FILE);
    let kept = fs::read(&recording).unwrap();
    fs::remove_file(&recording).unwrap();
    let mut page = Page::of(&chat, "live").await;
    assert_eq!(page.next().await["events"], 0);
    chat.begin("is anybody there?");
    let news = page.until(|news| news["events"] != 0).await;
    assert_eq!(news["changed"][0][10], "is anybody there?");
    fs::write(&recording, kept).unwrap();
}

#[tokio::test]
async fn nobody_reads_on_when_no_page_is_left() {
    let mut chat = worked().await;
    let mut page = Page::of(&chat, "live").await;
    page.next().await;
    assert_eq!(chat.state.debugger.reading(), 1);
    drop(page);
    // The thread notices at the latest when the next thing is recorded.
    chat.begin("go on");
    chat.end();
    let ended = async {
        while chat.state.debugger.reading() > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            chat.trace.note(What::Paused);
            chat.trace.note(What::Resumed);
        }
    };
    let ended = tokio::time::timeout(Duration::from_secs(10), ended);
    ended.await.expect("somebody still reads");
    // And whoever asks then reads on.
    let events = chat.get("").await["summary"]["events"].as_u64().unwrap();
    chat.begin("once more");
    assert!(chat.get("").await["summary"]["events"].as_u64().unwrap() > events);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_look_that_takes_long_does_not_hold_up_the_others() {
    let chat = worked().await;
    let viewed = viewed::open(&chat.state, chat.take.as_str()).await;
    let viewed = viewed.ok().unwrap();
    let (tells, has_begun) = tokio::sync::oneshot::channel();
    let (lets_go, may_end) = std::sync::mpsc::channel();
    let long = viewed.ask_beside(move |index, _| {
        let _ = tells.send(());
        let was_let_go = may_end.recv_timeout(Duration::from_secs(20)).is_ok();
        Ok((was_let_go, index.summary()?.events))
    });
    let long = tokio::spawn(long);
    has_begun.await.unwrap();
    let events = chat.get("").await["summary"]["events"].as_u64().unwrap();
    lets_go.send(()).unwrap();
    assert_eq!(long.await.unwrap().ok().unwrap(), (true, events));
}
