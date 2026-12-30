//! What a page is told of a chat of which the dashboard does not keep all lines any more.

use super::*;

/// So much is said in `chat` that nothing from before is kept any more.
async fn goes_on_for_long(chat: &Chat) {
    for at in 0..1000 {
        let line = json!({"type": "system", "subtype": "tool_started", "call_id": at});
        chat.inner.lock().await.record(line.to_string()).await;
    }
}

/// The messages that a page is told of after everything else, the newest first, and those that it is told were taken. It
/// has the lines up to `seen`.
async fn told(dash: &Dashboard, chat: &Arc<Chat>, seen: Option<u64>) -> (Vec<Value>, Value) {
    let wanted = json!({"chat": chat.id, "seen": seen});
    let wanted = serde_json::from_value(wanted).unwrap();
    let joined = chat.join(&dash.state, ShareRole::Owner, &wanted).await;
    let first = joined.unwrap_or_else(|refused| panic!("{refused:?}")).first;
    let last = first.iter().rev();
    let last = last.map(|line| serde_json::from_str::<Value>(line).unwrap());
    let mut last = last.take_while(|line| line["type"] == "dashboard");
    let caught_up = last.next().unwrap();
    let sent = last.filter(|line| line["subtype"] == "sent");
    let names = sent.map(|line| line["id"].clone()).collect();
    (names, caught_up["taken"].clone())
}

/// Only the newest thousand lines are kept, and what was said of a message that waits may not be among them any more. The
/// page would take it for lost.
#[tokio::test]
async fn a_page_that_opens_in_a_long_turn_is_told_what_waits_for_its_end() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    dash.say(&chat, "hold").await;
    until("it has read it", async || said(&chat, "user").await).await;
    dash.say(&chat, "then the docs").await;
    let docs = vec![json!("then the docs")];
    let all_lines = told(&dash, &chat, None).await;
    assert_eq!(all_lines, (docs.clone(), Value::Null), "once");

    goes_on_for_long(&chat).await;
    assert_eq!(told(&dash, &chat, None).await, (docs, json!(["hold"])));
    // A page that was away for a moment has seen that it waits. What it sent since then, and is not named, never arrived.
    let last = chat.inner.lock().await.history.last();
    let nothing_new = told(&dash, &chat, Some(last)).await;
    assert_eq!(nothing_new, (vec![], json!(["hold"])));

    dash.go_on("end");
    dash.go_on("read");
    until("it is done", async || !is_at_work(&chat).await).await;
    let both = json!(["hold", "then the docs"]);
    assert_eq!(told(&dash, &chat, None).await, (vec![], both));
}

#[tokio::test]
async fn what_an_agent_will_not_take_is_not_said_to_wait_for_it() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    dash.say(&chat, "hold").await;
    until("it has read it", async || said(&chat, "user").await).await;
    dash.say(&chat, "later").await;
    dash.stop(&chat).await;
    dash.say(&chat, "work").await;
    goes_on_for_long(&chat).await;
    dash.go_on("end");
    dash.go_on("read");
    until("it has read all", async || said(&chat, "user").await).await;
    let stopped = told(&dash, &chat, None).await;
    assert_eq!(stopped, (vec![], json!(["hold", "work"])));

    dash.say(&chat, "later, too").await;
    dash.say(&chat, "broken").await;
    until("it has ended", async || has_ended(&chat).await).await;
    let ended = told(&dash, &chat, None).await;
    assert_eq!(ended, (vec![], json!(["hold", "work", "broken"])));
}

/// The helpers of an agent work on while one of them asks.
#[tokio::test]
async fn a_question_that_waits_for_long_is_there_for_a_page_that_opens() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    dash.say(&chat, "work").await;
    until("it has read it", async || said(&chat, "user").await).await;
    let agent_says = async |what: &str| {
        let line = json!({"type": "system", "subtype": what, "id": "q1"});
        let mut guard = chat.inner.lock().await;
        guard.take_line(line.to_string(), &line).await;
    };
    let times_told = async || {
        let first = dash.join(&chat, None).await.0.first;
        let is_it = |line: &&String| line.contains(r#""id":"q1""#);
        first.iter().filter(is_it).count()
    };
    goes_on_for_long(&chat).await;
    agent_says("ask").await;
    assert_eq!(times_told().await, 1, "its line is there");
    goes_on_for_long(&chat).await;
    assert_eq!(times_told().await, 1, "its line is not kept any more");
    agent_says("ask_closed").await;
    goes_on_for_long(&chat).await;
    assert_eq!(times_told().await, 0, "it was answered");
}
