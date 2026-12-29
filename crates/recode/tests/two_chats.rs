//! Several chats in the real dashboard, each with an agent of its own. Opening one leaves the others at work,
//! and a message or a request reaches only the chat it is meant for. The model is a small server in this test.
#![cfg(unix)]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::{Dashboard, Page};
use serde_json::{Value, json};
use std::process::Command;
use std::time::Duration;

fn is(event: &Value, subtype: &str) -> bool {
    event["subtype"] == subtype
}

fn message(id: &str, text: &str) -> Value {
    json!({"type": "user", "id": id, "message": {"content": text}})
}

/// The name of the chat that the page of `dash` itself shows.
async fn own_chat(dash: &mut Dashboard) -> String {
    let ready = dash.event().await;
    assert_eq!(ready["subtype"], "ready", "{ready}");
    let name = ready["chat"].as_str();
    name.expect("a chat has a name").to_string()
}

/// A page on `chat` that has been told everything there is.
async fn page_on(dash: &Dashboard, chat: &str) -> Page {
    let mut page = dash.page(&format!("?chat={chat}")).await;
    page.until(|event| is(event, "caught_up")).await;
    page
}

/// Open a chat from the page that shows `beside`.
async fn open_beside(dash: &Dashboard, beside: &str) -> (String, Page) {
    let (status, opened) = dash.call_in(beside, "takes/new", json!({})).await;
    assert_eq!(status, 200, "{opened}");
    let name = opened["chat"].as_str().expect("the new chat's name");
    assert_ne!(name, beside);
    (name.to_string(), page_on(dash, name).await)
}

async fn turn(page: &mut Page, id: &str, text: &str) -> Vec<Value> {
    page.send(message(id, text)).await;
    page.until(|event| is(event, "idle")).await
}

fn replies(events: &[Value]) -> usize {
    let replies = events.iter().filter(|event| event["type"] == "assistant");
    replies.count()
}

#[tokio::test]
async fn opening_a_second_chat_leaves_the_first_agent_at_work() {
    let mut dash = Dashboard::new().await;
    let first = own_chat(&mut dash).await;
    // Longer than a stopped agent is given to end by itself.
    dash.send("wait long, this is the first").await;
    while dash.event().await["type"] != "user" {}

    let (_, mut second) = open_beside(&dash, &first).await;
    let said = turn(&mut second, "m1", "this is the second").await;
    assert_eq!(replies(&said), 1, "{said:#?}");

    let mut said = Vec::new();
    while !said.last().is_some_and(|event| is(event, "idle")) {
        let event = dash.event().await;
        assert!(!is(&event, "closed") && !is(&event, "error"), "{event}");
        said.push(event);
    }
    assert_eq!(replies(&said), 1, "it finishes once: {said:#?}");
    let asked = dash.asked();
    assert_eq!(asked.len(), 2, "{asked:#?}");
    assert!(asked[0].1.contains("the first") && !asked[0].1.contains("the second"));
    assert!(asked[1].1.contains("the second") && !asked[1].1.contains("the first"));
}

#[tokio::test]
async fn a_request_changes_only_the_chat_it_names() {
    let mut dash = Dashboard::new().await;
    let first = own_chat(&mut dash).await;
    let (second, mut page) = open_beside(&dash, &first).await;
    let other = json!({"provider": "anthropic", "model": "other-model"});
    let (status, answer) = dash.call_in(&second, "model", other.clone()).await;
    assert_eq!(status, 200, "{answer}");
    turn(&mut page, "m1", "in the second").await;
    dash.turn("in the first").await;

    // It must not reach another chat instead.
    let (status, refused) = dash.call_in("chat-gone", "model", other).await;
    assert_eq!(
        (status, &refused["error"]),
        (409, &json!("chat_closed")),
        "{refused}"
    );
    dash.turn("again in the first").await;
    let asked = dash.asked();
    let models: Vec<&str> = asked.iter().map(|(model, _)| model.as_str()).collect();
    assert_eq!(models, ["other-model", "test-model", "test-model"]);
}

#[tokio::test]
async fn a_saved_chat_has_one_agent_however_often_it_is_opened() {
    let mut dash = Dashboard::new().await;
    let first = own_chat(&mut dash).await;
    dash.turn("the first").await;
    let take = dash.history().await[0].1.clone();
    let (second, _page) = open_beside(&dash, &first).await;

    let resume = format!("takes/{take}/resume");
    let (status, opened) = dash.call_in(&second, &resume, json!({})).await;
    assert_eq!((status, &opened["chat"]), (200, &json!(first)), "{opened}");

    // Another project closes every chat but the last one, which begins again. The saved chat is open nowhere then,
    // and opens in one of its own.
    dash.switch_to("other").await;
    dash.switch_to("project").await;
    let open = || dash.call_in(&first, &resume, json!({}));
    let (one, other) = tokio::join!(open(), open());
    assert_eq!((one.0, other.0), (200, 200), "{one:?} {other:?}");
    let name = one.1["chat"].as_str().unwrap().to_string();
    assert_eq!(other.1["chat"], json!(name), "asked for twice at once");
    assert_ne!(name, first);
    let mut page = page_on(&dash, &name).await;
    turn(&mut page, "m1", "and on").await;
    assert!(dash.sent().contains("the first"), "{}", dash.sent());
}

#[tokio::test]
async fn a_page_that_comes_back_gets_only_what_it_missed() {
    let numbers = |events: &[Value]| -> Vec<u64> {
        let numbered = events.iter().filter_map(|event| event["n"].as_u64());
        numbered.collect()
    };
    let caught_up = |event: &Value| is(event, "caught_up");
    let mut dash = Dashboard::new().await;
    let first = own_chat(&mut dash).await;
    dash.turn("one").await;
    let mut page = dash.page(&format!("?chat={first}")).await;
    let all = page.until(caught_up).await;
    assert_eq!(all[0]["resumed"], false, "{}", all[0]);
    let seen = *numbers(&all).last().unwrap();
    assert_eq!(numbers(&all), (1..=seen).collect::<Vec<_>>());
    drop(page);
    dash.turn("two").await;

    let mut page = dash.page(&format!("?chat={first}&seen={seen}")).await;
    let missed = page.until(caught_up).await;
    assert_eq!(missed[0]["resumed"], true, "{}", missed[0]);
    let last = *numbers(&missed).last().unwrap();
    assert_eq!(numbers(&missed), (seen + 1..=last).collect::<Vec<_>>());
    assert_eq!(replies(&missed), 1, "{missed:#?}");
    let text = json!(missed).to_string();
    assert!(text.contains("two") && !text.contains("one"), "{text}");
    assert_eq!(missed.last().unwrap()["working"], false);

    // What the dashboard cannot vouch for is sent whole.
    let mut page = dash.page(&format!("?chat={first}&seen=999999")).await;
    let whole = page.until(caught_up).await;
    assert_eq!(whole[0]["resumed"], false);
    assert_eq!(numbers(&whole), (1..=last).collect::<Vec<_>>());

    // A page that names a chat that is not open is told so, and gets no other one.
    let mut page = dash.page("?chat=chat-gone").await;
    let told = page.event().await.unwrap();
    assert!(is(&told, "not_open"), "{told}");
    assert_eq!(page.event().await, None);
}

#[tokio::test]
async fn a_page_learns_that_its_message_arrived() {
    let mut dash = Dashboard::new().await;
    let first = own_chat(&mut dash).await;
    let mut page = page_on(&dash, &first).await;
    page.send(message("m1", "wait for it")).await;
    let taken = |event: &Value| event["type"] == "user";
    let events = page.until(taken).await;
    let sent: Vec<&Value> = events.iter().filter(|event| is(event, "sent")).collect();
    assert_eq!(sent.len(), 1, "{events:#?}");
    assert_eq!(
        (&sent[0]["id"], &sent[0]["text"]),
        (&json!("m1"), &json!("wait for it"))
    );
    assert!(sent[0]["n"].is_u64(), "a page that comes back gets it too");
    // While the agent works on it, a page that opens is told that as well.
    let mut late = dash.page(&format!("?chat={first}")).await;
    let events = late.until(|event| is(event, "caught_up")).await;
    assert!(events.iter().any(|event| is(event, "sent")), "{events:#?}");
    assert_eq!(events.last().unwrap()["working"], true);
    page.until(|event| is(event, "idle")).await;
    // The name is between the page and the dashboard.
    assert!(!json!(dash.asked()).to_string().contains("m1"));
}

#[tokio::test]
async fn a_chat_is_told_which_files_another_one_changed() {
    let mut dash = Dashboard::new().await;
    let first = own_chat(&mut dash).await;
    dash.turn("hello").await;
    let (second, mut page) = open_beside(&dash, &first).await;
    let mut said = turn(&mut page, "m1", "write new.txt").await;
    said.extend(turn(&mut page, "m2", "please touch made.txt").await);
    let told = |event: &Value| is(event, "changed_elsewhere");
    assert!(!said.iter().any(told), "not of its own changes: {said:#?}");

    let mut files = Vec::new();
    while files.len() < 2 {
        let event = dash.event().await;
        if told(&event) {
            assert_eq!(event["chat"], json!(second), "{event}");
            assert!(event["n"].is_u64(), "{event}");
            files.push(event["files"].clone());
        }
    }
    assert_eq!(files, [json!(["new.txt"]), json!(["made.txt"])]);
    // It is for the person. The agent finds out when it reads the file, as before.
    dash.turn("go on").await;
    assert!(!dash.sent().contains("new.txt"), "{}", dash.sent());
}

#[tokio::test]
async fn the_list_says_which_chats_are_open_and_at_work() {
    let mut dash = Dashboard::new().await;
    let first = own_chat(&mut dash).await;
    dash.send("wait long").await;
    while dash.event().await["type"] != "user" {}
    let (second, mut page) = open_beside(&dash, &first).await;
    turn(&mut page, "m1", "quick").await;
    let listed = dash.get("takes").await;
    let open = |title: &str| {
        let mut takes = listed["takes"].as_array().unwrap().iter();
        let take = takes.find(|take| take["title"] == title);
        take.unwrap_or_else(|| panic!("no {title}: {listed}"))["open"].clone()
    };
    assert_eq!(
        open("wait long"),
        json!({"chat": first, "state": "working"})
    );
    assert_eq!(open("quick"), json!({"chat": second, "state": "idle"}));
}

#[tokio::test]
async fn the_end_of_the_dashboard_is_the_end_of_every_agent() {
    let mut dash = Dashboard::new().await;
    let first = own_chat(&mut dash).await;
    dash.send("wait long").await;
    while dash.event().await["type"] != "user" {}
    let (_, mut page) = open_beside(&dash, &first).await;
    page.send(message("m1", "wait long, too")).await;
    page.until(|event| event["type"] == "user").await;

    let id = dash.child.id().unwrap().to_string();
    let below = Command::new("pgrep").args(["-P", &id]).output().unwrap();
    let below = String::from_utf8(below.stdout).unwrap();
    let agents: Vec<&str> = below.lines().collect();
    assert!(agents.len() >= 2, "{below}");
    let asked = Command::new("kill").args(["-INT", &id]).status();
    assert!(asked.unwrap().success());
    let ended = tokio::time::timeout(Duration::from_secs(20), dash.child.wait()).await;
    assert_eq!(ended.unwrap().unwrap().code(), Some(0));
    for agent in agents {
        let still = Command::new("kill").args(["-0", agent]).output().unwrap();
        assert!(!still.status.success(), "{agent} goes on");
    }
}
