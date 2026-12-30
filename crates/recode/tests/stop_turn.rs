//! The person stops what the agent does, in the real dashboard, and tells it something else. It is the same agent
//! in the same chat, and it knows what was cut off. The model is a small server in this test.
#![cfg(unix)]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::{Dashboard, Page, is, message};
use recode_llm::claude_agent::TOOL_PREFIX;
use recode_llm::claude_agent::testkit::{FakeClaude, FakeScenario};
use serde_json::{Value, json};
use std::process::Command;
use std::time::Duration;

/// Press Stop, and give what the page is told until the agent waits for the person.
async fn stop(page: &mut Page) -> Vec<Value> {
    page.send(json!({"type": "stop_turn"})).await;
    let told = page.until(|event| is(event, "idle")).await;
    let bad =
        |event: &&Value| is(event, "closed") || is(event, "error") || is(event, "turn_failed");
    assert_eq!(told.iter().find(bad), None, "{told:#?}");
    let ends = told.iter().filter(|event| is(event, "turn_finished"));
    let ends: Vec<&Value> = ends.map(|event| &event["stop_reason"]).collect();
    assert_eq!(ends, [&json!("cancelled")], "{told:#?}");
    told
}

/// The person's settings, for `Dashboard::with`.
fn settings(settings: Value) -> impl FnOnce(&std::path::Path, &mut tokio::process::Command) {
    move |top, _| {
        let config = top.join("state/config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("settings.json"), settings.to_string()).unwrap();
    }
}

fn at(events: &[Value], subtype: &str) -> usize {
    let found = events.iter().position(|event| is(event, subtype));
    found.unwrap_or_else(|| panic!("no {subtype}: {events:#?}"))
}

/// The text of what was sent last, message by message, each with its role.
fn last_request(dash: &Dashboard) -> Vec<(String, String)> {
    let sent: Vec<Value> = serde_json::from_str(&dash.sent()).unwrap();
    let of = |message: &Value| {
        let role = message["role"].as_str().unwrap().to_string();
        (role, message["content"].to_string())
    };
    sent.iter().map(of).collect()
}

#[tokio::test]
async fn what_was_said_is_kept_and_the_correction_reaches_the_same_agent() {
    let mut dash = Dashboard::new().await;
    let chat = dash.own_chat().await;
    let mut page = dash.page_on(&chat).await;
    page.send(message("m1", "speak slowly")).await;
    page.until(|event| event["type"] == "stream_event").await;
    let told = stop(&mut page).await;
    let reply = told.iter().position(|event| event["type"] == "assistant");
    let reply = reply.unwrap_or_else(|| panic!("no reply: {told:#?}"));
    assert_eq!(
        told[reply]["message"]["content"][0]["text"],
        "A plain reply"
    );
    assert!(at(&told, "stopping") < reply && reply < at(&told, "turn_finished"));

    let said = page.turn("m2", "this instead").await;
    assert!(!said.iter().any(|event| is(event, "init")), "{said:#?}");
    let sent = last_request(&dash);
    assert_eq!(sent.len(), 3, "{sent:#?}");
    assert!(sent[1].0 == "assistant" && sent[1].1.contains("A plain reply"));
    let last = &sent[2].1;
    let note = last.find("stopped this turn").expect(last);
    assert!(note < last.find("this instead").unwrap(), "{last}");

    // A page that opens later sees the same.
    let mut late = dash.page(&format!("?chat={chat}")).await;
    let all = late.until(|event| is(event, "caught_up")).await;
    let replies = all.iter().filter(|event| event["type"] == "assistant");
    assert_eq!(replies.count(), 2, "{all:#?}");
    assert!(at(&all, "stopping") < at(&all, "turn_finished"));
}

#[tokio::test]
async fn a_command_ends_with_the_turn_and_the_model_learns_that() {
    let mut dash = Dashboard::new().await;
    let chat = dash.own_chat().await;
    let mut page = dash.page_on(&chat).await;
    page.send(message("m1", "run something long")).await;
    let project = dash.top.path().join("project");
    while !project.join("begun.txt").exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let told = stop(&mut page).await;
    let is_result = |event: &&Value| event["message"]["content"][0]["type"] == "tool_result";
    let result = told.iter().find(is_result);
    let result = result.unwrap_or_else(|| panic!("no result: {told:#?}"));
    assert!(result.to_string().contains("begun"), "{result}");
    // It was told to end with the turn. Without that it would go on for much longer than this waits.
    let still_runs = || {
        let found = Command::new("pgrep")
            .args(["-f", &dashboard::long_sleep()])
            .output();
        !found.unwrap().stdout.is_empty()
    };
    let begun = std::time::Instant::now();
    while still_runs() {
        assert!(begun.elapsed() < Duration::from_secs(10), "it goes on");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!project.join("new.txt").exists(), "nor the call after it");

    // Another model means another agent, which has the conversation as it is saved.
    for model in ["test-model", "other-model"] {
        let body = json!({"provider": "anthropic", "model": model});
        let (status, answer) = dash.call_in(&chat, "model", body).await;
        assert_eq!(status, 200, "{answer}");
        page.turn("m2", "and on").await;
        assert_eq!(dash.asked().last().unwrap().0, model);
        let sent = last_request(&dash);
        let results = &sent[2].1;
        for part in ["interrupted", "begun", "before this call ran", "and on"] {
            assert!(results.contains(part), "no {part}: {results}");
        }
    }
    assert!(!project.join("late.txt").exists());
}

#[tokio::test]
async fn a_question_is_closed_and_nothing_runs() {
    let ask_first = |top: &std::path::Path, _: &mut tokio::process::Command| {
        let config = top.join("state/config");
        std::fs::create_dir_all(&config).unwrap();
        let asks = json!({"gate": {"mode": "ask"}}).to_string();
        std::fs::write(config.join("settings.json"), asks).unwrap();
    };
    let mut dash = Dashboard::with(ask_first).await;
    let chat = dash.own_chat().await;
    let mut page = dash.page_on(&chat).await;
    page.send(message("m1", "write new.txt")).await;
    page.until(|event| is(event, "ask")).await;
    let told = stop(&mut page).await;
    assert!(at(&told, "ask_closed") < at(&told, "turn_finished"));
    page.turn("m2", "do not").await;
    assert!(!dash.top.path().join("project/new.txt").exists());
    let sent = last_request(&dash);
    for part in ["tool_result", "before this call ran", "do not"] {
        assert!(sent[2].1.contains(part), "no {part}: {}", sent[2].1);
    }
}

#[tokio::test]
async fn what_waits_is_not_run_after_a_stop() {
    let mut dash = Dashboard::new().await;
    let chat = dash.own_chat().await;
    let mut page = dash.page_on(&chat).await;
    page.send(message("m1", "speak slowly")).await;
    page.until(|event| event["type"] == "stream_event").await;
    for (id, delivery) in [("m2", "punch_in"), ("m3", "line_up")] {
        let mut line = message(id, &format!("{delivery} is waiting"));
        line["delivery"] = json!(delivery);
        page.send(line).await;
    }
    page.until(|event| is(event, "pending") && event["count"] == 2)
        .await;
    let told = stop(&mut page).await;
    let pending = told.iter().rfind(|event| is(event, "pending")).unwrap();
    assert_eq!(pending["count"], 0, "{told:#?}");
    let told = json!(told).to_string();
    assert!(told.contains("2 queued messages were not run"), "{told}");
    // One that comes after the stop is for the next turn.
    page.turn("m4", "this instead").await;
    let asked = dash.asked();
    assert_eq!(asked.len(), 2, "{asked:#?}");
    let last = &asked[1].1;
    assert!(last.contains("this instead") && !last.contains("is waiting"));
}

#[tokio::test]
async fn a_stop_counts_while_a_hook_looks_at_the_end_of_the_turn() {
    let hook = json!({"event": "Stop", "command": "touch looks; sleep 20"});
    let hooks = json!({"gate": {"hooks": [hook]}});
    let mut dash = Dashboard::with(settings(hooks)).await;
    let chat = dash.own_chat().await;
    let mut page = dash.page_on(&chat).await;
    page.send(message("m1", "hello")).await;
    let looks = dash.top.path().join("project/looks");
    while !looks.exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut line = message("m2", "this waits");
    line["delivery"] = json!("line_up");
    page.send(line).await;
    page.until(|event| is(event, "pending") && event["count"] == 1)
        .await;
    stop(&mut page).await;
    assert_eq!(dash.asked().len(), 1);
}

/// The limit says so in `docs/DASHBOARD.md`: a cost that is not known is not zero.
/// The page gives the words back once the agent has nothing to do any more. Only the notice says why.
#[tokio::test]
async fn a_correction_that_a_hook_refuses_is_not_said_to_be_taken() {
    let command = "grep -q 'and the tests' && { echo 'not that one' >&2; exit 2; }; exit 0";
    let hook = json!({"event": "UserPromptSubmit", "command": command});
    let mut dash = Dashboard::with(settings(json!({"gate": {"hooks": [hook]}}))).await;
    let chat = dash.own_chat().await;
    let mut page = dash.page_on(&chat).await;
    page.send(message("m1", "wait, then please read a.txt"))
        .await;
    page.until(|event| event["type"] == "user").await;
    let mut correction = message("m2", "and the tests");
    correction["delivery"] = json!("punch_in");
    page.send(correction).await;
    let told = page.until(|event| is(event, "idle")).await;
    let sent = told.iter().find(|event| is(event, "sent"));
    assert_eq!(sent.expect("sent")["id"], "m2", "{told:#?}");
    let why = |event: &&Value| is(event, "notice") && event.to_string().contains("not that one");
    assert_eq!(told.iter().filter(why).count(), 1, "{told:#?}");
    let is_taken =
        |event: &&Value| event["type"] == "user" && event.to_string().contains("and the tests");
    assert_eq!(told.iter().find(is_taken), None);
}

#[tokio::test]
async fn under_a_spend_ceiling_nothing_is_asked_after_a_reply_was_stopped() {
    let ceiling = json!({"limits": {"max_cost_micro_usd": 50_000_000}});
    let mut dash = Dashboard::with(settings(ceiling)).await;
    let chat = dash.own_chat().await;
    let priced = json!({"provider": "anthropic", "model": "claude-sonnet-5-5"});
    let (status, answer) = dash.call_in(&chat, "model", priced).await;
    assert_eq!(status, 200, "{answer}");
    let mut page = dash.page_on(&chat).await;
    page.send(message("m1", "speak slowly")).await;
    page.until(|event| event["type"] == "stream_event").await;
    stop(&mut page).await;
    page.send(message("m2", "this instead")).await;
    let told = page.until(|event| is(event, "turn_failed")).await;
    let why = told.last().unwrap();
    assert_eq!(why["error_code"], "spend_unknown", "{why}");
    assert_eq!(dash.asked().len(), 1);
}

/// The person sends a message and stops the agent at once. The message is in the conversation when the agent says that it
/// took it, and else it is not: then the page puts it back into the box.
#[tokio::test]
async fn a_message_that_is_stopped_at_once_is_taken_or_not() {
    let mut dash = Dashboard::new().await;
    let chat = dash.own_chat().await;
    let mut page = dash.page_on(&chat).await;
    page.turn("m0", "hello").await;
    for at in 10..20 {
        let text = format!("wait for number {at}");
        page.send(message("m", &text)).await;
        let told = stop(&mut page).await;
        assert!(self::at(&told, "sent") < self::at(&told, "stopping"));
        let says = |event: &&Value| event["type"] == "user" && event.to_string().contains(&text);
        let taken = told.iter().filter(says).count();
        page.turn("next", "go on").await;
        let sent = last_request(&dash);
        let conversation: String = sent.iter().map(|(_, text)| text.as_str()).collect();
        assert!(conversation.contains("go on"));
        assert_eq!(conversation.matches(&text).count(), taken, "{conversation}");
    }
}

#[tokio::test]
async fn a_stop_that_comes_too_late_changes_nothing() {
    let mut dash = Dashboard::new().await;
    let chat = dash.own_chat().await;
    let mut page = dash.page_on(&chat).await;
    page.turn("m1", "hello").await;
    page.send(json!({"type": "stop_turn"})).await;
    let told = page.until(|event| is(event, "notice")).await;
    assert!(
        told[0]["text"]
            .as_str()
            .unwrap()
            .contains("nothing was stopped")
    );
    page.turn("m2", "again").await;
    let sent = last_request(&dash);
    assert_eq!(sent.len(), 3, "{sent:#?}");
    assert!(!dash.sent().contains("stopped this turn"));
}

/// A page on a chat that uses a Claude plan, with `fake` in the place of Claude Code.
async fn on_a_claude_plan(fake: &FakeClaude) -> (Dashboard, Page) {
    let claude = fake.path().to_owned();
    let mut dash = Dashboard::with(move |_, command| {
        command.env("RECODE_CLAUDE_PATH", claude);
    })
    .await;
    let chat = dash.own_chat().await;
    let model = json!({"provider": "claude-agent", "model": "sonnet"});
    let (status, answer) = dash.call_in(&chat, "model", model).await;
    assert_eq!(status, 200, "{answer}");
    let page = dash.page_on(&chat).await;
    (dash, page)
}

/// What the one Claude Code that was told `words` was told, line by line.
fn told_claude(fake: &FakeClaude, words: &str) -> Vec<String> {
    let runs = fake.recorded_runs().into_iter();
    let runs = runs.map(|run| run.stdin_messages.iter().map(Value::to_string).collect());
    let has = |lines: &Vec<String>| lines.iter().any(|line| line.contains(words));
    let mut found: Vec<Vec<String>> = runs.filter(has).collect();
    assert_eq!(found.len(), 1, "{found:#?}");
    found.remove(0)
}

#[tokio::test]
async fn a_reply_from_a_claude_plan_is_stopped_and_the_chat_goes_on() {
    let fake = FakeClaude::new(FakeScenario {
        reply_text: "What it says first.".into(),
        pause_secs: 30.0,
        ..FakeScenario::default()
    });
    let (_dash, mut page) = on_a_claude_plan(&fake).await;
    page.send(message("m1", "begin")).await;
    page.until(|event| event["type"] == "stream_event").await;
    let told = stop(&mut page).await;
    let is_reply = |event: &&Value| event["type"] == "assistant";
    assert_eq!(told.iter().filter(is_reply).count(), 1, "{told:#?}");

    fake.set_scenario(FakeScenario {
        reply_text: "The other thing.".into(),
        ..FakeScenario::default()
    });
    let said = page.turn("m2", "this instead").await;
    let reply = said.iter().find(is_reply).expect("a reply").to_string();
    assert!(reply.contains("The other thing."), "{reply}");
    let last = told_claude(&fake, "this instead").pop().unwrap();
    let parts = ["What it says first.", "stopped this turn", "this instead"];
    let found = parts.map(|part| last.find(part).unwrap_or_else(|| panic!("{part}: {last}")));
    assert!(found.is_sorted(), "{last}");
}

#[tokio::test]
async fn a_claude_plan_learns_that_its_command_was_stopped() {
    let command = json!({"command": dashboard::long_command()});
    let call = (
        format!("{TOOL_PREFIX}execute_command"),
        "toolu_1".into(),
        command,
    );
    let fake = FakeClaude::new(FakeScenario {
        tool_calls: vec![call],
        ..FakeScenario::default()
    });
    let (dash, mut page) = on_a_claude_plan(&fake).await;
    page.send(message("m1", "run something long")).await;
    let project = dash.top.path().join("project");
    while !project.join("begun.txt").exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    stop(&mut page).await;
    page.turn("m2", "do not run it").await;
    let lines = told_claude(&fake, "do not run it");
    let result = lines.iter().position(|line| line.contains("interrupted"));
    let result = result.unwrap_or_else(|| panic!("no result: {lines:#?}"));
    assert!(lines[result].contains("begun"), "{}", lines[result]);
    let words = lines.iter().position(|line| line.contains("do not run it"));
    assert!(Some(result) <= words, "{lines:#?}");
    assert!(!project.join("late.txt").exists());
}

#[test]
fn a_client_can_tell_that_a_turn_can_be_stopped() {
    let home = tempfile::tempdir().unwrap();
    let mut ask = Command::new(env!("CARGO_BIN_EXE_recode"));
    let answer = ask.arg("capabilities").env("RECODE_HOME", home.path());
    let report: Value = serde_json::from_slice(&answer.output().unwrap().stdout).unwrap();
    let controls = &report["live_json_input"];
    assert_eq!(controls["stop_turn"], true);
    assert_eq!(controls["stop_turn_keeps_session"], true);
}
