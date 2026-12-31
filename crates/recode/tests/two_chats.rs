//! Several chats in the real dashboard, each with an agent of its own. Opening one leaves the others at work,
//! and a message or a request reaches only the chat it is meant for. The model is a small server in this test.
#![cfg(unix)]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::{Dashboard, Page, is, message};
use serde_json::{Value, json};
use std::process::Command;
use std::time::Duration;

/// Open a chat from the page that shows `beside`.
async fn open_beside(dash: &Dashboard, beside: &str) -> (String, Page) {
    let (status, opened) = dash.call_in(beside, "takes/new", json!({})).await;
    assert_eq!(status, 200, "{opened}");
    let name = opened["chat"].as_str().expect("the new chat's name");
    assert_ne!(name, beside);
    (name.to_string(), dash.page_on(name).await)
}

/// What a page that asks for `query` is told first.
async fn ready(dash: &Dashboard, query: &str) -> Value {
    let ready = dash.page(query).await.event().await.unwrap();
    assert!(is(&ready, "ready"), "{ready}");
    ready
}

fn replies(events: &[Value]) -> usize {
    let replies = events.iter().filter(|event| event["type"] == "assistant");
    replies.count()
}

#[tokio::test]
async fn opening_a_second_chat_leaves_the_first_agent_at_work() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    // Longer than a stopped agent is given to end by itself.
    dash.send("wait long, this is the first").await;
    while dash.event().await["type"] != "user" {}

    let (_, mut second) = open_beside(&dash, &first).await;
    let said = second.turn("m1", "this is the second").await;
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
    let first = dash.own_chat().await;
    let (second, mut page) = open_beside(&dash, &first).await;
    let other = json!({"provider": "anthropic", "model": "other-model"});
    let (status, answer) = dash.call_in(&second, "model", other.clone()).await;
    assert_eq!(status, 200, "{answer}");
    page.turn("m1", "in the second").await;
    dash.turn("in the first").await;

    // It must not reach another chat instead.
    let mix = json!({"provider": "anthropic", "model": "other-model",
        "subagent_provider": "gemini", "subagent_model": "helper-model"});
    for (path, body) in [("model", other), ("orchestrator/models", mix)] {
        let (status, refused) = dash.call_in("chat-gone", path, body).await;
        assert_eq!(
            (status, &refused["error"]),
            (409, &json!("chat_closed")),
            "{path}: {refused}"
        );
    }
    let chosen = dash.get_in(Some(&first), "providers").await;
    assert_eq!(chosen["subagent_model"], Value::Null, "nor be kept");
    dash.turn("again in the first").await;
    let asked = dash.asked();
    let models: Vec<&str> = asked.iter().map(|(model, _)| model.as_str()).collect();
    assert_eq!(models, ["other-model", "test-model", "test-model"]);
}

#[tokio::test]
async fn a_page_is_told_the_models_of_its_own_chat() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    let (second, _) = open_beside(&dash, &first).await;
    let mix = json!({"provider": "anthropic", "model": "other-model",
        "subagent_provider": "gemini", "subagent_model": "helper-model"});
    let (status, answer) = dash.call_in(&second, "orchestrator/models", mix).await;
    assert_eq!(status, 200, "{answer}");
    let helper = json!(["gemini", "helper-model"]);
    let none = json!([null, null]);
    for (chat, lead, helper) in [(first, "test-model", none), (second, "other-model", helper)] {
        let listed = dash.get_in(Some(&chat), "providers").await;
        assert_eq!(listed["orchestrator_model"], lead, "{chat}");
        let ready = ready(&dash, &format!("?chat={chat}")).await;
        assert_eq!(ready["model"], lead, "{chat}");
        let told = json!([ready["subagent_provider"], ready["subagent_model"]]);
        assert_eq!(told, helper, "{chat}");
    }
}

#[tokio::test]
async fn a_page_is_told_which_project_is_open_now() {
    let dash = Dashboard::new().await;
    let named = async || {
        ready(&dash, "").await["project"]
            .as_str()
            .map(str::to_owned)
    };
    assert!(named().await.unwrap().ends_with("/project"));
    dash.switch_to("other").await;
    assert!(named().await.unwrap().ends_with("/other"));
}

#[tokio::test]
async fn undo_and_redo_are_for_a_turn_of_the_chat_that_asks() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    let project = dash.top.path().join("project");
    let there = || ["new.txt", "second.txt"].map(|file| project.join(file).exists());
    dash.turn("write new.txt").await;
    let (second, mut page) = open_beside(&dash, &first).await;
    let (third, _page) = open_beside(&dash, &second).await;
    page.turn("m1", "please touch second.txt").await;
    assert_eq!(there(), [true, true]);

    let undo = async |chat: &str| dash.call_in(chat, "undo/apply", json!({})).await;
    let (status, undone) = undo(&first).await;
    assert_eq!((status, there()), (200, [false, true]), "{undone}");
    let (status, refused) = undo(&first).await;
    assert_eq!((status, there()), (409, [false, true]), "{refused}");
    let (status, refused) = undo(&third).await;
    assert_eq!((status, there()), (409, [false, true]), "{refused}");
    let (status, refused) = undo("chat-gone").await;
    assert_eq!((status, &refused["error"]), (409, &json!("chat_closed")));
    let (status, also) = undo(&second).await;
    assert_eq!((status, there()), (200, [false, false]), "{also}");

    // The page says which turn it wants back. The newest that was undone is the second chat's.
    let again = json!({"id": undone["outcome"]["id"]});
    let (status, redone) = dash.call_in(&first, "undo/redo", again.clone()).await;
    assert_eq!((status, there()), (200, [true, false]), "{redone}");
    let (status, refused) = dash.call_in(&first, "undo/redo", again).await;
    assert_eq!((status, there()), (409, [true, false]), "{refused}");
}

/// What the newest answer of `chat` changed.
async fn newest(dash: &Dashboard, chat: &str) -> Value {
    dash.get_in(Some(chat), "undo").await["newest"].clone()
}

#[tokio::test]
async fn a_page_is_told_what_the_newest_answer_of_its_own_chat_changed() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    let nothing = newest(&dash, &first).await;
    assert_eq!(nothing, Value::Null, "there is no answer yet");
    dash.turn("write new.txt").await;
    let (second, mut page) = open_beside(&dash, &first).await;
    page.turn("m1", "please touch second.txt").await;
    let changed = |file: &str| json!({"files": [file], "missed": []});
    assert_eq!(newest(&dash, &first).await, changed("new.txt"));
    assert_eq!(newest(&dash, &second).await, changed("second.txt"));

    // Files that are not committed yet were changed by an earlier answer, not by this one.
    page.turn("m2", "I only ask").await;
    assert_eq!(
        newest(&dash, &second).await,
        json!({"files": [], "missed": []})
    );
    assert_eq!(newest(&dash, &first).await, changed("new.txt"));
}

#[tokio::test]
async fn undo_leaves_alone_what_another_chat_changed_while_the_turn_ran() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    let project = dash.top.path().join("project");
    let there = || ["first.txt", "second.txt"].map(|file| project.join(file).exists());
    let (second, mut page) = open_beside(&dash, &first).await;
    let (third, mut asks) = open_beside(&dash, &second).await;

    // The turns of the first and the third chat run around the one of the second.
    dash.send("wait long, please touch first.txt").await;
    asks.send(message("m1", "wait long, I only ask")).await;
    while dash.event().await["type"] != "user" {}
    asks.until(|event| event["type"] == "user").await;
    page.turn("m1", "please touch second.txt").await;
    while !is(&dash.event().await, "idle") {}
    asks.until(|event| is(event, "idle")).await;
    assert_eq!(there(), [true, true]);

    let undo = async |chat: &str| dash.call_in(chat, "undo/apply", json!({})).await;
    let (status, refused) = undo(&third).await;
    assert_eq!((status, there()), (409, [true, true]), "{refused}");
    let (status, undone) = undo(&first).await;
    assert_eq!((status, there()), (200, [false, true]), "{undone}");
    assert_eq!(undone["left"], json!(["second.txt"]));
    let (status, undone) = undo(&second).await;
    assert_eq!((status, there()), (200, [false, false]), "{undone}");
}

#[tokio::test]
async fn undo_is_refused_when_another_chat_changed_the_same_file_meanwhile() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    let (_, mut page) = open_beside(&dash, &first).await;
    dash.send("wait long, please add to a.txt").await;
    while dash.event().await["type"] != "user" {}
    page.turn("m1", "please add to a.txt").await;
    while !is(&dash.event().await, "idle") {}

    let (status, refused) = dash.call_in(&first, "undo/apply", json!({})).await;
    assert_eq!(status, 409, "{refused}");
    assert!(refused["error"].as_str().unwrap().contains("a.txt"));
    let file = std::fs::read_to_string(dash.top.path().join("project/a.txt")).unwrap();
    assert_eq!(file, "what the file says\nmore\nmore\n");
}

#[tokio::test]
async fn a_saved_chat_has_one_agent_however_often_it_is_opened() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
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
    let mut page = dash.page_on(&name).await;
    page.turn("m1", "and on").await;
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
    let first = dash.own_chat().await;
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

    // One that names the connection it had gets another one in its place.
    let line = whole[0]["line"].as_str().expect("its name");
    let mut again = dash
        .page(&format!("?chat={first}&seen={last}&line={line}"))
        .await;
    assert_eq!(again.until(caught_up).await.len(), 2, "it missed nothing");
    while page.event().await.is_some() {}
    assert_eq!(replies(&again.turn("m3", "three").await), 1);

    // A page that names a chat that is not open is told so, and gets no other one.
    let mut page = dash.page("?chat=chat-gone").await;
    let told = page.event().await.unwrap();
    assert!(is(&told, "not_open"), "{told}");
    assert_eq!(page.event().await, None);
}

#[tokio::test]
async fn a_page_learns_that_its_message_arrived() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    let mut page = dash.page_on(&first).await;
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

/// The agent says which line of its input it has no room for.
#[tokio::test]
async fn a_page_learns_which_messages_there_is_no_room_for() {
    let mut dash = Dashboard::new().await;
    let chat = dash.own_chat().await;
    let mut page = dash.page_on(&chat).await;
    page.turn("m1", "hello").await;
    // The person was in another chat, which the agent is told in a line of its own.
    let mut long = message("m2", "wait long");
    long["came_back"] = json!(true);
    page.send(long).await;
    page.until(|event| event["type"] == "user").await;
    for at in 1..=18 {
        let mut waits = message(&format!("w{at}"), "and this");
        waits["delivery"] = json!("line_up");
        page.send(waits).await;
    }
    let mut told = page.until(|event| is(event, "input_error")).await;
    told.extend(page.until(|event| is(event, "input_error")).await);
    let refused = told.iter().filter(|event| is(event, "input_error"));
    let refused: Vec<&Value> = refused.map(|event| &event["line"]).collect();
    let line_of = |id: &str| {
        let sent = told.iter().find(|event| event["id"] == id);
        &sent.unwrap_or_else(|| panic!("no {id}: {told:#?}"))["input_line"]
    };
    assert_eq!(refused, [line_of("w17"), line_of("w18")]);
}

#[tokio::test]
async fn a_page_on_an_empty_chat_comes_back_as_it_was() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    let (second, _) = open_beside(&dash, &first).await;
    let mut page = dash.page(&format!("?chat={second}")).await;
    let told = page.until(|event| is(event, "caught_up")).await;
    let seen = &told.last().unwrap()["seen"];
    let ready = ready(&dash, &format!("?chat={second}&seen={seen}")).await;
    assert_eq!(ready["resumed"], true, "{ready}");
}

#[tokio::test]
async fn an_agent_hears_of_the_other_chats_when_the_person_comes_back_to_it() {
    let back = |id: &str, text: &str| json!({"type": "user", "id": id, "came_back": true, "message": {"content": text}});
    let idle = |event: &Value| is(event, "idle");
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    let mut page = dash.page_on(&first).await;
    page.turn("m1", "this is the first").await;
    let (_, mut second) = open_beside(&dash, &first).await;
    second.turn("m2", "this is the second").await;

    // The list of conversations is a part of the prompt. It is read once, so that the prompt stays the same.
    page.turn("m3", "on it goes").await;
    assert!(!dash.prompt().contains("the second"), "{}", dash.prompt());
    page.send(back("m4", "here again")).await;
    page.until(idle).await;
    assert!(dash.prompt().contains("the second"), "{}", dash.prompt());

    // Not in the middle of a turn: the prompt stays the same from its first request to its last.
    let (_, mut third) = open_beside(&dash, &first).await;
    third.turn("m5", "this is the third").await;
    page.send(message("m6", "wait, then please read a.txt"))
        .await;
    page.until(|event| event["type"] == "user").await;
    page.send(back("m7", "one more thing")).await;
    page.until(idle).await;
    assert!(dash.sent().contains("one more thing"));
    assert!(!dash.prompt().contains("the third"), "{}", dash.prompt());
}

#[test]
fn an_agent_at_work_does_not_read_the_list_again() {
    let home = tempfile::tempdir().unwrap();
    let file = |name: &str, text: String| {
        let path = home.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    };
    let steps = json!([{"text": "Finished.", "delay_ms": 800}]);
    let script = json!({"format": "recode-mock@v1", "steps": steps});
    let script = file("script.json", script.to_string());
    let lines = [message("m1", "Work"), json!({"type": "reread_memory"})];
    let lines = file("lines", lines.map(|line| format!("{line}\n")).concat());
    let recode = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        command.args(args).current_dir(home.path());
        command.env("HOME", home.path());
        command.env("RECODE_HOME", home.path().join("state"));
        command
    };
    let said = recode(&["--live-input", "--stream-json", "--mock"])
        .arg(script)
        .stdin(std::fs::File::open(lines).unwrap())
        .output()
        .unwrap();
    let said = String::from_utf8(said.stdout).unwrap();
    let said: Vec<Value> = said
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let refused = said.iter().find(|event| is(event, "input_error"));
    let refused = refused.unwrap_or_else(|| panic!("{said:#?}")).to_string();
    assert!(refused.contains("while a turn is running"), "{refused}");
    assert_eq!(said.last().unwrap()["result"], "Finished.");

    let report = recode(&["capabilities"]).output().unwrap().stdout;
    let report: Value = serde_json::from_slice(&report).unwrap();
    assert_eq!(report["live_json_input"]["reread_memory"], true);
}

#[tokio::test]
async fn a_chat_is_told_which_files_another_one_changed() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    dash.turn("hello").await;
    let (second, mut page) = open_beside(&dash, &first).await;
    let mut said = page.turn("m1", "write new.txt").await;
    said.extend(page.turn("m2", "please touch made.txt").await);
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
    let first = dash.own_chat().await;
    dash.send("wait long").await;
    while dash.event().await["type"] != "user" {}
    let (second, mut page) = open_beside(&dash, &first).await;
    page.turn("m1", "quick").await;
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
async fn a_page_that_has_no_open_chat_opens_one_beside_the_others() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    dash.turn("the first").await;
    let (_, mut page) = open_beside(&dash, &first).await;
    page.turn("m1", "the second").await;
    let saved = dash.history().await;
    let (_, saved) = saved
        .iter()
        .find(|(title, _)| title == "the first")
        .unwrap();
    dash.send("wait long").await;
    while dash.event().await["type"] != "user" {}

    // It may name none, or one that the dashboard closed.
    for named in ["none", "chat-000000000000"] {
        let (third, mut page) = open_beside(&dash, named).await;
        assert_ne!(third, first);
        page.turn("m1", "in a chat of its own").await;
    }
    let (status, opened) = dash
        .call_in("none", &format!("takes/{saved}/resume"), json!({}))
        .await;
    assert_eq!((status, &opened["chat"]), (200, &json!(first)), "{opened}");
    while !is(&dash.event().await, "idle") {}
}

#[tokio::test]
async fn every_page_on_a_chat_learns_that_another_conversation_is_in_it() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    dash.turn("the first").await;
    let mut page = dash.page(&format!("?chat={first}")).await;
    let all = page.until(|event| is(event, "caught_up")).await;
    let seen = all.iter().filter_map(|event| event["n"].as_u64()).max();
    let (status, forked) = dash.call_in(&first, "takes/fork", json!({})).await;
    assert_eq!(status, 200, "{forked}");
    let told = page.until(|event| is(event, "replaced")).await;
    assert_eq!(told.last().unwrap()["take_id"], forked["take"]["id"]);

    // What it has is not the beginning of that one, however alike they are.
    let mut page = dash
        .page(&format!("?chat={first}&seen={}", seen.unwrap()))
        .await;
    let ready = page.event().await.unwrap();
    assert_eq!(
        (&ready["resumed"], &ready["take_id"]),
        (&json!(false), &forked["take"]["id"])
    );
}

#[tokio::test]
async fn the_output_of_a_command_is_that_of_the_chat_whose_agent_runs_it() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    let output = async |dash: &Dashboard, chat: &str| {
        let output = dash.get_in(Some(chat), "tools/stream").await;
        let command = output["command"].as_str().unwrap().to_string();
        (command, output["running"] == true)
    };
    let long = (dashboard::long_command(), true);
    dash.send("run something long").await;
    let mut asked = 0;
    while output(&dash, &first).await != long {
        asked += 1;
        assert!(asked < 200, "{:?}", output(&dash, &first).await);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let (second, mut page) = open_beside(&dash, &first).await;
    let nothing = (String::new(), false);
    assert_eq!(output(&dash, &second).await, nothing);
    page.turn("m1", "please touch made.txt").await;
    let its_own = ("touch made.txt".to_string(), false);
    assert_eq!(output(&dash, &second).await, its_own);
    assert_eq!(output(&dash, &first).await, long);
    assert_eq!(output(&dash, "chat-gone").await, nothing);

    // Nothing of it is left when the chats are closed.
    dash.switch_to("other").await;
    let kept = std::fs::read_dir(dash.top.path().join("state/data/live-tool-stream"));
    let kept: Vec<_> = kept
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(kept, Vec::<std::ffi::OsString>::new());
}

/// The page of someone who was given a link that allows to write.
async fn guest(dash: &Dashboard) -> Page {
    let guest = json!({"label": "guest", "role": "participant"});
    let (status, link) = dash.call("shares", guest).await;
    assert_eq!(status, 200, "{link}");
    let mut guest = dash.page_of(link["token"].as_str().unwrap(), "").await;
    guest.until(|event| is(event, "caught_up")).await;
    guest
}

#[tokio::test]
async fn a_guest_hears_nothing_of_other_chats() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    dash.turn("read a.txt").await;
    let mut early = guest(&dash).await;
    let (_, mut page) = open_beside(&dash, &first).await;
    page.turn("m1", "write new.txt").await;
    while !is(&dash.event().await, "changed_elsewhere") {}
    dash.turn("go on").await;
    let said = early.until(|event| is(event, "idle")).await;
    assert_eq!(replies(&said), 1, "{said:#?}");
    assert!(!json!(said).to_string().contains("new.txt"), "{said:#?}");
    // Nor when the line of the guest's page dropped, and it comes back.
    let (status, link) = dash
        .call("shares", json!({"label": "late", "role": "viewer"}))
        .await;
    assert_eq!(status, 200, "{link}");
    let query = format!("?chat={first}&seen=1");
    let mut late = dash.page_of(link["token"].as_str().unwrap(), &query).await;
    let missed = late.until(|event| is(event, "caught_up")).await;
    assert!(
        !json!(missed).to_string().contains("new.txt"),
        "{missed:#?}"
    );
}

#[tokio::test]
async fn a_guest_who_may_write_can_do_nothing_else() {
    let mut dash = Dashboard::new().await;
    dash.own_chat().await;
    let mut guest = guest(&dash).await;
    dash.send("wait long").await;
    guest.until(|event| event["type"] == "user").await;
    let stop = r#"{"type":"stop_turn"}"#;
    let hidden = format!(r#"{{"type":"user","message":{{"content":"hi"}},"more":[{stop}]}}"#);
    for text in [stop, &hidden.replace('[', "[\n").replace(']', "\n]")] {
        guest.send_text(text).await;
        guest.until(|event| is(event, "input_rejected")).await;
    }
    let said = guest.until(|event| is(event, "idle")).await;
    assert_eq!(replies(&said), 1, "{said:#?}");
    assert!(!said.iter().any(|event| is(event, "stopping")), "{said:#?}");
}

#[tokio::test]
async fn a_message_that_a_link_does_not_allow_goes_back_to_its_page() {
    let mut dash = Dashboard::new().await;
    dash.own_chat().await;
    let viewer = json!({"label": "viewer", "role": "viewer"});
    let (status, link) = dash.call("shares", viewer).await;
    assert_eq!(status, 200, "{link}");
    let mut viewer = dash.page_of(link["token"].as_str().unwrap(), "").await;
    viewer.until(|event| is(event, "caught_up")).await;
    viewer.send(message("m1", "please add a test")).await;
    let told = viewer.until(|event| is(event, "input_rejected")).await;
    assert_eq!(
        told.last().unwrap()["refused"],
        "please add a test",
        "{told:#?}"
    );
}

/// The page knows its own message again by this.
#[tokio::test]
async fn what_a_file_says_comes_after_the_words_that_name_it() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    let mut page = dash.page_on(&first).await;
    page.send(message("m1", "look at @a.txt")).await;
    let said = page.until(|event| event["type"] == "user").await;
    let sent = said.iter().find(|event| is(event, "sent")).expect("sent");
    assert_eq!(sent["text"], "look at @a.txt");
    let taken = said.last().unwrap()["message"]["content"][0]["text"].clone();
    let taken = taken.as_str().unwrap();
    assert!(taken.starts_with("look at @a.txt\n\n[Inline "), "{taken}");
}

#[tokio::test]
async fn a_page_learns_which_chat_could_not_start_and_whether_its_link_ended() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
    dash.turn("hello").await;
    let guest = json!({"label": "guest", "role": "viewer"});
    let (status, link) = dash.call("shares", guest).await;
    assert_eq!(status, 200, "{link}");
    let mut guest = dash.page_of(link["token"].as_str().unwrap(), "").await;
    guest.until(|event| is(event, "caught_up")).await;
    dash.revoke(link["share"]["id"].as_str().unwrap()).await;
    let told = guest.until(|event| is(event, "closed")).await;
    assert_eq!(told.last().unwrap()["link_ended"], true, "{told:?}");

    let mut page = dash.page_on(&first).await;
    page.send(json!({"type": "shutdown_after_turn"})).await;
    let told = page.until(|event| is(event, "closed")).await;
    assert_eq!(told.last().unwrap()["link_ended"], Value::Null, "{told:?}");
    let project = dash.top.path().join("project");
    std::fs::rename(&project, dash.top.path().join("moved")).unwrap();
    let mut page = dash.page("").await;
    let told = page.event().await.unwrap();
    assert!(is(&told, "error"), "{told}");
    assert_eq!(told["chat"], json!(first), "{told}");
    assert_eq!(page.event().await, None);
}

#[tokio::test]
async fn the_end_of_the_dashboard_is_the_end_of_every_agent() {
    let mut dash = Dashboard::new().await;
    let first = dash.own_chat().await;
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
