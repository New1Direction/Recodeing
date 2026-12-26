//! Saved conversations in the real dashboard. A fork holds everything up to the chosen reply, and the
//! model is sent all of it. History lists those of the project that is open. The model is a small
//! server in this test.
#![cfg(unix)]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::Dashboard;
use serde_json::{Value, json};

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
        !shown.contains("Reply after the tool") && !shown.contains("third"),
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
        !sent.contains("third") && !sent.contains("Reply after the tool"),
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
    let read = dash.get(&format!("takes/{}", second[0].1)).await;
    assert!(read.to_string().contains("in the second"), "{read}");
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
        let id = store.create_take(&take).unwrap().id;
        let message = recode_core::Message::user("elsewhere");
        store.append_message(&id, &message).unwrap();
    }
    let listed = dash.history().await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].0, "long ago");
}
