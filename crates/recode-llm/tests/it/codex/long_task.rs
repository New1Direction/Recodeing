//! What a task of many hours meets in the persistent mode of a plan: lines that break off without a word, other chats and
//! helpers on the same connection, and the end of its day.

use super::*;
use recode_core::TakeId;
use recode_llm::chatgpt::codex::testkit::CUT;
use std::time::{SystemTime, UNIX_EPOCH};

const BROKE_OFF: &str =
    "waiting The connection to OpenAI broke off. The agent waits while Codex asks again.";

pub(super) fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    u64::try_from(now.as_millis()).unwrap()
}

fn of_chat(chat: &TakeId, messages: Vec<Message>) -> ModelRequest {
    ModelRequest {
        take: Some(chat.clone()),
        ..asked(messages)
    }
}

/// Every time limit that the model was told of.
fn limits(started: &Started) -> Vec<String> {
    let given = started.given().into_iter();
    let texts = given.filter_map(|item| item["content"][0]["text"].as_str());
    let limits = texts.filter_map(|text| text.split_once("It may take until "));
    limits.map(|(_, limit)| limit.to_owned()).collect()
}

/// What Codex says once an hour, when OpenAI wants a new line before it begins with a reply, and when it lost the last one.
pub(super) fn new_line(which: usize) -> String {
    let why = [
        "Responses websocket connection limit reached (60 minutes). Create a new websocket connection to continue.",
        "Previous response was not found. Retrying the full request.",
        "Previous response with id 'resp_1' not found.",
    ][which];
    format!("stream disconnected before completion: {why}")
}

/// Codex says nothing when a request breaks off for the first time. Only its log does.
#[tokio::test]
async fn a_break_that_only_the_log_tells_takes_back_what_was_not_whole() {
    let (turn, _) = Turn::new().says(&["Whole."]).begins_to_say(&["Ha", "lf"]);
    let turn = turn.logs(CUT).says(&["Again."]).counts(2_000, 20).ends();
    let place = place(with_turn(turn)).await;
    let (events, reply) = place.ask(asked(vec![written("go")])).await;
    assert_eq!(
        events[3..],
        [
            "text1 Ha",
            "text1 lf",
            "start gpt-6.3-astra",
            "text0 Whole.",
            "end0",
            BROKE_OFF,
            "text1 Again.",
            "end1",
            "usage",
            "done"
        ]
    );
    let reply = reply.unwrap();
    assert_eq!(
        reply.message.blocks,
        [Block::text("Whole."), Block::text("Again.")]
    );
    assert_eq!(reply.usage, Usage::default());
}

#[tokio::test]
async fn a_line_that_is_only_made_new_is_no_break() {
    for which in 0..3 {
        let turn = Turn::new().logs(&new_line(which)).says(&["Hi."]);
        let place = place(with_turn(turn.counts(2_000, 20).ends())).await;
        let (events, reply) = place.ask(asked(vec![written("go")])).await;
        assert_eq!(events[1], "text0 Hi.", "{events:?}");
        assert_eq!(reply.unwrap().usage.output, Some(20));
    }
}

/// OpenAI may have had these requests, and nobody knows what became of them.
#[tokio::test]
async fn a_request_that_got_no_answer_has_no_known_cost() {
    for words in [
        "request timed out",
        "Error while reading the server response: connection closed",
    ] {
        let turn = Turn::new().logs(words).says(&["Hi."]);
        let place = place(with_turn(turn.counts(2_000, 20).ends())).await;
        let (events, reply) = place.ask(asked(vec![written("go")])).await;
        assert_eq!(
            events[0],
            format!(
                "waiting OpenAI did not answer ({words}). The agent waits while Codex asks again."
            )
        );
        assert_eq!(reply.unwrap().usage, Usage::default(), "{words}");
    }
}

/// Codex adds the address when it asks without a WebSocket. That is no other reason.
#[tokio::test]
async fn a_refusal_is_told_once_with_and_without_its_address() {
    let refused = || json!({"httpConnectionFailed": {"httpStatusCode": 502}});
    let words = "unexpected status 502 Bad Gateway: upstream";
    let more = format!("{words}, url: https://chatgpt.com/backend-api/codex/responses, cf-ray: 9a");
    let turn = Turn::new()
        .asks_again("Reconnecting... 1/5", refused(), words)
        .asks_again("Reconnecting... 2/5", refused(), &more)
        .says(&["Hi."]);
    let place = place(with_turn(turn.counts(2_000, 20).ends())).await;
    let (events, _) = place.ask(asked(vec![written("go")])).await;
    let told = events.iter().filter(|event| event.starts_with("waiting"));
    assert_eq!(
        told.collect::<Vec<_>>(),
        [&format!(
            "waiting OpenAI did not answer ({words}). The agent waits while Codex asks again."
        )]
    );
}

/// The log can be read late, when Codex has begun to say the same again.
#[tokio::test]
async fn what_is_shown_in_the_end_is_what_is_saved() {
    let item = json!({"item": {"type": "agentMessage", "id": "m", "text": "", "phase": null}});
    let more = |text: &str| json!({"itemId": "m", "delta": text});
    let whole = json!({"type": "message", "id": "m", "role": "assistant", "status": "completed",
        "content": [{"type": "output_text", "text": "Half.", "annotations": []}]});
    let turn = Turn::new()
        .prints("item/started", item)
        .prints("item/agentMessage/delta", more("Ha"))
        .logs(CUT)
        .prints("item/agentMessage/delta", more("lf."))
        .raw(whole);
    let place = place(with_turn(turn.counts(2_000, 20).ends())).await;
    let (events, reply) = place.ask(asked(vec![written("go")])).await;
    let last = events.iter().rposition(|event| event.starts_with("start"));
    assert_eq!(
        events[last.unwrap() + 1..],
        ["text0 Half.", "end0", "usage", "done"]
    );
    assert_eq!(reply.unwrap().message.blocks, [Block::text("Half.")]);
}

/// The same words at once from the log, and from Codex itself when it has the result.
#[tokio::test]
async fn a_call_runs_at_once_when_the_line_breaks_off_after_it() {
    let calls = || Turn::new().calls("c1", "read_file", json!({"path": "a.txt"}));
    let answer = |turn: Turn| turn.says(&["Done."]).counts(2_000, 20).ends();
    for turn in [
        answer(calls().asks_and_logs(CUT)),
        answer(calls().asks_and_logs(CUT).is_cut()),
    ] {
        let place = place(with_turn(turn)).await;
        let mut messages = vec![written("go")];
        // Without the log it waits for half a minute.
        let request = place.ask(asked(messages.clone()));
        let reply = tokio::time::timeout(Duration::from_secs(10), request).await;
        let (events, reply) = reply.expect("it does not wait for a count");
        assert_eq!(
            events[1..],
            [
                "call0 c1 read_file",
                "input0 {\"path\":\"a.txt\"}",
                "end0",
                BROKE_OFF,
                "usage",
                "done"
            ]
        );
        let reply = reply.unwrap();
        assert_eq!(reply.stop, StopReason::ToolUse);
        assert_eq!(reply.usage, Usage::default());

        messages.extend([reply.message, result("c1", "the file")]);
        let (events, reply) = place.ask(asked(messages)).await;
        // It was told of that break, and what the next reply costs is known.
        assert_eq!(events[1..], ["text0 Done.", "end0", "usage", "done"]);
        assert_eq!(reply.unwrap().usage.output, Some(20));
        assert_eq!(place.codex.started().len(), 1);
    }
}

#[tokio::test]
async fn the_next_break_is_told_as_well() {
    let turn = Turn::new()
        .calls("c1", "read_file", json!({"path": "a.txt"}))
        .asks_and_logs(CUT)
        .logs(CUT)
        .says(&["Done."]);
    let place = place(with_turn(turn.counts(2_000, 20).ends())).await;
    let mut messages = vec![written("go")];
    let first = place.reply(asked(messages.clone())).await;
    messages.extend([first.message, result("c1", "the file")]);
    let (events, reply) = place.ask(asked(messages)).await;
    assert_eq!(events[0], BROKE_OFF);
    assert_eq!(reply.unwrap().usage, Usage::default());
}

/// A reply whose cost is unknown already ends with its call. When the line breaks off after that, it says so while the
/// tool runs.
#[tokio::test]
async fn a_break_while_the_tool_runs_belongs_to_the_reply_that_called_it() {
    let turn = Turn::new()
        .logs(CUT)
        .calls("c1", "read_file", json!({"path": "a.txt"}))
        .asks_and_logs(CUT)
        .says(&["Done."]);
    let place = place(with_turn(turn.counts(2_000, 20).ends())).await;
    let mut messages = vec![written("go")];
    let (events, first) = place.ask(asked(messages.clone())).await;
    let first = first.unwrap();
    assert_eq!(events[0], BROKE_OFF);
    assert_eq!(first.usage, Usage::default());
    // The stand-in says it 0.3 seconds after the call.
    tokio::time::sleep(Duration::from_secs(1)).await;
    messages.extend([first.message, result("c1", "the file")]);
    let (events, reply) = place.ask(asked(messages)).await;
    assert_eq!(events[1..], ["text0 Done.", "end0", "usage", "done"]);
    assert_eq!(reply.unwrap().usage.output, Some(20));
}

/// One event of a reply that Codex cannot read does not end that reply.
#[tokio::test]
async fn a_fault_in_the_middle_of_a_reply_is_no_end() {
    let turn = Turn::new()
        .thinks("I look.")
        .logs_of("unknown", "expected value at line 1")
        .says(&["Hi."]);
    let place = place(with_turn(turn.counts(2_000, 20).ends())).await;
    let reply = place.reply(asked(vec![written("go")])).await;
    assert_eq!(reply.usage.output, Some(20));
}

/// Codex gives up then. What came of the reply stays.
#[tokio::test]
async fn a_failure_that_ends_the_turn_is_no_break() {
    let words = "This content was flagged for possible biological risk.";
    let turn = Turn::new().begins_to_say(&["Half"]).0.logs(words);
    let place = place(with_turn(turn.fails(words, json!("bioPolicy")))).await;
    let (events, reply) = place.ask(asked(vec![written("go")])).await;
    assert_eq!(events[1..], ["text0 Half"]);
    let error = reply.unwrap_err();
    assert_eq!(error.code(), "stream_error");
    assert!(error.to_string().contains(words), "{error}");
}

/// A version of Codex without that log. What began and never ended was lost.
#[tokio::test]
async fn what_never_ended_is_taken_back_when_the_reply_is_counted() {
    let thought =
        json!({"item": {"type": "reasoning", "id": "rs_0", "summary": [], "content": []}});
    for (turn, taken_back) in [
        (Turn::new().begins_to_say(&["Ha", "lf"]).0, true),
        (Turn::new().prints("item/started", thought), false),
    ] {
        let turn = turn.says(&["Again."]).counts(2_000, 20).ends();
        let place = place(with_turn(turn)).await;
        let (events, reply) = place.ask(asked(vec![written("go")])).await;
        let starts = events.iter().filter(|event| event.starts_with("start"));
        assert_eq!(starts.count(), if taken_back { 2 } else { 1 }, "{events:?}");
        let reply = reply.unwrap();
        assert_eq!(reply.message.blocks, [Block::text("Again.")]);
        assert_eq!(reply.usage, Usage::default());
    }
}

/// OpenAI's answer that it cannot work is no work, unless a part of the reply was there.
#[tokio::test]
async fn a_refusal_that_only_the_log_tells_costs_nothing_before_a_reply() {
    let busy = "We\u{2019}re currently experiencing high demand, which may cause temporary errors.";
    let asks_again =
        format!("waiting OpenAI did not answer ({busy}). The agent waits while Codex asks again.");
    let thinks = || Turn::new().thinks("I look.");
    for (turn, words, known, is_told) in [
        (Turn::new(), busy, Some(20), false),
        (thinks(), busy, None, true),
        // Whether Codex asks again after these is not known, only that the reply was not whole.
        (thinks(), "Something new.", None, false),
    ] {
        let turn = turn.logs(words).says(&["Hi."]).counts(2_000, 20).ends();
        let place = place(with_turn(turn)).await;
        let (events, reply) = place.ask(asked(vec![written("go")])).await;
        assert_eq!(reply.unwrap().usage.output, known, "{words}");
        assert_eq!(events.contains(&asks_again), is_told, "{events:?}");
    }
}

/// The count that was owed came after all. From there on, each break belongs to the reply that runs.
#[tokio::test]
async fn a_break_after_a_late_count_belongs_to_the_next_reply() {
    let usage = json!({"inputTokens": 7, "outputTokens": 7, "cachedInputTokens": 0});
    let turn = Turn::new()
        .calls("c1", "read_file", json!({"path": "a.txt"}))
        .asks_early()
        .prints("rawResponse/completed", json!({"usage": usage}))
        .writes_down()
        .is_cut()
        .says(&["Done."])
        .counts(2_000, 20)
        .ends();
    let mut place = place(with_turn(turn)).await;
    place.provider = place.provider.with_silence(Duration::from_millis(300));
    let mut messages = vec![written("go")];
    let reply = place.reply(asked(messages.clone())).await;
    messages.extend([reply.message, result("c1", "the file")]);
    let (events, reply) = place.ask(asked(messages)).await;
    assert_eq!(events[0], BROKE_OFF);
    assert_eq!(reply.unwrap().usage, Usage::default());
}

/// What a turn that is over did not tell is no part of the next one.
#[tokio::test]
async fn a_break_in_the_next_turn_belongs_to_that_turn() {
    let first = Turn::new().says(&["One."]).ends();
    let second = Turn::new()
        .is_cut()
        .says(&["Two."])
        .counts(2_000, 20)
        .ends();
    let place = place(with_runs(vec![vec![first, second]])).await;
    let mut messages = vec![written("first")];
    messages.push(place.reply(asked(messages.clone())).await.message);
    messages.push(written("second"));
    let (events, reply) = place.ask(asked(messages)).await;
    assert_eq!(events[0], BROKE_OFF);
    assert_eq!(reply.unwrap().usage, Usage::default());
    assert_eq!(place.codex.started().len(), 1);
}

/// Its log is for finding faults in Codex. What a person reads are its words.
#[tokio::test]
async fn an_error_has_the_words_of_the_log_and_not_its_form() {
    let line = |target: &str, fields: Value| {
        let line = json!({"timestamp": "2027-01-02T01:31:55.165000Z", "level": "ERROR",
            "fields": fields, "target": target});
        line.to_string()
    };
    let words = [
        line(
            "codex_otel.trace_safe",
            json!({"event.name": "codex.conversation_starts", "slug": "x"}),
        ),
        line(
            "codex_core::client",
            json!({"message": "no room on the disk"}),
        ),
        "thread 'main' panicked".to_owned(),
    ];
    let turn = Turn::new().stops_working(&words.join("\n"));
    let place = place(with_turn(turn)).await;
    let error = place.error(asked(vec![written("go")])).await;
    assert!(
        error
            .to_string()
            .ends_with("the Codex program ended: no room on the disk\nthread 'main' panicked"),
        "{error}"
    );
    let started = &place.codex.started()[0];
    for name in ["RUST_LOG", "LOG_FORMAT"] {
        assert!(
            started.variables.iter().any(|given| given == name),
            "{name}"
        );
    }
}

/// Helpers work on the connection of the chat that waits for them, each with a conversation of its own.
#[tokio::test]
async fn a_helper_leaves_the_program_of_the_chat_alone() {
    let answer = Turn::new().says(&["Found."]).counts(1_000, 1).ends();
    let runs = vec![vec![a_call_and_an_answer()], vec![answer]];
    let place = place(with_runs(runs)).await;
    let (chat, helper) = (TakeId::new(), TakeId::new());
    let mut messages = vec![written("go")];
    let reply = place.reply(of_chat(&chat, messages.clone())).await;
    messages.extend([reply.message, result("c1", "the file")]);

    place.reply(of_chat(&helper, vec![written("look")])).await;
    let other = of_chat(&helper, vec![written("look")]);
    place.reply_of_openai(other, Channel::Main).await;

    let reply = place.reply(of_chat(&chat, messages)).await;
    assert_eq!(reply.message.blocks, [Block::text("Done.")]);
    let started = place.codex.started();
    let running: Vec<_> = started.iter().map(Started::is_running).collect();
    assert_eq!(running, [true, false]);
}

/// A chat that only waits for a message makes room for the one that is worked in now.
#[tokio::test]
async fn only_the_newest_of_the_chats_that_wait_keeps_its_program() {
    let answer = Turn::new().says(&["Hi."]).counts(1_000, 1).ends();
    let place = place(with_runs(vec![vec![answer]])).await;
    for chat in [TakeId::new(), TakeId::new()] {
        place.reply(of_chat(&chat, vec![written("go")])).await;
    }
    let started = place.codex.started();
    let running: Vec<_> = started.iter().map(Started::is_running).collect();
    assert_eq!(running, [false, true]);
}

/// A tool ran over the end of the day, or the person stopped it and came back later. What they write then is a new task.
#[tokio::test]
async fn a_message_after_the_day_gives_another_one() {
    let place = place(with_turn(a_call_and_an_answer())).await;
    let day = 24 * 60 * 60 * 1_000;
    let mut messages = vec![written_at("go", now_ms() - day + 1_500)];
    let reply = place.reply(asked(messages.clone())).await;
    assert_eq!(reply.stop, StopReason::ToolUse);
    tokio::time::sleep(Duration::from_millis(1_600)).await;
    messages.extend([reply.message, result("c1", "the file")]);
    messages.push(written("go on"));
    let reply = place.reply(asked(messages)).await;
    assert_eq!(reply.stop, StopReason::EndTurn);
    assert_eq!(reply.message.blocks, [Block::text("Done.")]);
    let wire = reply.message.origin.unwrap().wire;
    assert_eq!(wire[0], deadline());
    let started = place.codex.started();
    assert_eq!(started.len(), 1);
    assert_eq!(limits(&started[0])[1..], ["2100-01-02 22:30 UTC."]);
    assert_eq!(started[0].given()[2..], [&said("go on"), &deadline()]);
}

#[tokio::test]
async fn a_task_without_a_date_has_a_day_from_now() {
    let answer = Turn::new().says(&["Hi."]).counts(1_000, 1).ends();
    let place = place(with_turn(answer)).await;
    let reply = place.reply(asked(vec![Message::user("go")])).await;
    assert_eq!(reply.stop, StopReason::EndTurn);
}

/// The agent ends a turn after a day, and its conversation may no longer have the message that began it.
#[tokio::test]
async fn the_model_is_told_the_limit_that_the_agent_keeps() {
    let answer = Turn::new().says(&["Hi."]).counts(1_000, 1).ends();
    let place = place(with_turn(answer)).await;
    let summary = Message::user("What was done so far.").with_kind(MessageKind::BounceSummary);
    let mut request = asked(vec![summary]);
    request.until_ms = Some(WRITTEN + 3 * HOUR);
    place.reply(request).await;
    let started = place.codex.started();
    assert_eq!(limits(&started[0]), ["2100-01-02 01:30 UTC."]);
}
