//! What becomes of a request in the persistent mode of a plan when something goes wrong: the program, the line, OpenAI or
//! the time.

use super::*;
use recode_llm::chatgpt::codex::testkit::CUT;

/// Nothing of the conversation leaves this computer when the program is not what it has to be.
#[tokio::test]
async fn without_the_right_codex_nothing_is_told() {
    let account = |account: Value| FakeCodex {
        account: Ok(json!({"account": account, "requiresOpenaiAuth": true})),
        ..FakeCodex::default()
    };
    let thread = |thread: Value| FakeCodex {
        thread,
        ..FakeCodex::default()
    };
    // Its own words for what keeps it from reading the account (0.180.0).
    let fails = |message: &str| FakeCodex {
        account: Err(json!({"code":-32603,"message":message})),
        ..FakeCodex::default()
    };
    let other = json!({"type":"chatgpt","email":"other@example.com","planType":"pro"});
    for (codex, code, words) in [
        (account(Value::Null), "no_credentials", "`codex login`"),
        (
            account(json!({"type":"apiKey"})),
            "no_credentials",
            "an API key",
        ),
        (account(other), "no_credentials", "another ChatGPT account"),
        (
            fails("workspace routing discovery failed"),
            "network_error",
            "workspace routing discovery failed",
        ),
        (
            fails("workspace routing discovery timed out"),
            "network_error",
            "timed out",
        ),
        (
            fails("workspace routing discovery unauthorized (401)"),
            "no_credentials",
            "`codex login`",
        ),
        (
            fails(
                "Your access token could not be refreshed because your refresh token has expired. Please log out and sign in again.",
            ),
            "no_credentials",
            "has expired",
        ),
        (
            fails("selected workspace missing from routing discovery"),
            "plan_refused",
            "selected workspace missing",
        ),
        (
            FakeCodex {
                efforts: vec!["low", "max"],
                ..FakeCodex::default()
            },
            "plan_refused",
            "`codex update`",
        ),
        (
            thread(json!({"isolatedDynamicTools":false})),
            "plan_refused",
            "own tools",
        ),
        (
            thread(json!({"modelProvider":"other"})),
            "plan_refused",
            "other",
        ),
        (
            thread(json!({"instructionSources":["/somewhere/AGENTS.md"]})),
            "plan_refused",
            "/somewhere/AGENTS.md",
        ),
        (
            thread(json!({"model":"gpt-6-mini"})),
            "plan_refused",
            "gpt-6-mini",
        ),
    ] {
        let place = place(codex).await;
        let error = place.error(asked(vec![written("a secret plan")])).await;
        assert_eq!(error.code(), code, "{error}");
        assert!(error.to_string().contains(words), "{error}");
        // Whose it is stays between the person and the two programs.
        assert!(!error.to_string().contains("example.com"), "{error}");
        assert!(error.provably_unbilled(), "{error}");
        let started = place.codex.started();
        assert!(started[0].given().is_empty());
        assert!(!format!("{:?}", started[0].told).contains("a secret plan"));
    }
}

#[tokio::test]
async fn a_program_that_is_gone_or_ends_says_what_it_said() {
    let place = place(with_turn(
        Turn::new()
            .begins_to_say(&["Half"])
            .0
            .stops_working("thread 'main' panicked"),
    ))
    .await;
    let (events, reply) = place.ask(asked(vec![written("go")])).await;
    assert_eq!(events[1..], ["text0 Half"]);
    let error = reply.unwrap_err();
    assert_eq!(error.code(), "stream_error");
    assert!(
        error.to_string().contains("thread 'main' panicked"),
        "{error}"
    );

    let gone = place.codex.path();
    std::fs::remove_file(&gone).unwrap();
    let error = place.error(asked(vec![written("go")])).await;
    assert_eq!(error.code(), "plan_refused");
    assert!(error.provably_unbilled());
}

#[tokio::test]
async fn a_pdf_is_refused_in_words_before_anything_is_sent() {
    let place = place(FakeCodex::default()).await;
    let pdf = Block::Document {
        media_type: "application/pdf".into(),
        data: "AAAA".into(),
        name: Some("plan.pdf".into()),
    };
    let error = place
        .error(asked(vec![Message::user_blocks(vec![pdf])]))
        .await;
    assert_eq!(error.code(), "plan_refused");
    assert!(error.to_string().contains("plan.pdf"), "{error}");
    assert!(place.codex.started().is_empty());
}

#[tokio::test]
async fn a_line_that_breaks_off_takes_back_only_what_was_not_whole() {
    let (turn, _) = Turn::new().says(&["Whole."]).begins_to_say(&["Ha", "lf"]);
    let place = place(with_turn(
        turn.is_cut().says(&["Again."]).counts(2_000, 20).ends(),
    ))
    .await;
    let (events, reply) = place.ask(asked(vec![written("go")])).await;
    assert_eq!(
        events,
        [
            "start gpt-6.3-astra",
            "text0 Whole.",
            "end0",
            "text1 Ha",
            "text1 lf",
            "start gpt-6.3-astra",
            "text0 Whole.",
            "end0",
            "waiting The connection to OpenAI broke off. The agent waits while Codex asks again.",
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
    // What the lost part of it used was never told.
    assert_eq!(reply.usage, Usage::default());
}

#[tokio::test]
async fn a_wait_is_told_once_and_costs_nothing_when_nothing_was_sent() {
    let lost = || json!({"responseStreamDisconnected": {"httpStatusCode": null}});
    let waits = |turn: Turn| {
        let message = "Reconnecting... waiting for network";
        turn.asks_again(message, lost(), "Connection failed: error sending request")
    };
    let turn = waits(waits(waits(Turn::new())));
    let place = place(with_turn(turn.says(&["Hi."]).counts(1_000, 10).ends())).await;
    let (events, reply) = place.ask(asked(vec![written("go")])).await;
    assert_eq!(
        events[..3],
        [
            "waiting No connection to OpenAI. The agent waits and goes on by itself when it is back.",
            "start gpt-6.3-astra",
            "text0 Hi."
        ]
    );
    assert_eq!(reply.unwrap().usage.output, Some(10));
}

/// Codex says nothing when the line breaks off after a call, until it has the result. Without an end of our own, both
/// would wait for each other.
#[tokio::test]
async fn a_line_that_breaks_off_after_a_call_still_runs_it() {
    let turn = Turn::new()
        .calls("c1", "read_file", json!({"path": "a.txt"}))
        .asks()
        .is_cut()
        .says(&["Done."])
        .counts(2_000, 20)
        .ends();
    let mut place = place(with_turn(turn)).await;
    place.provider = place.provider.with_silence(Duration::from_millis(300));
    let mut messages = vec![written("go")];
    let reply = place.reply(asked(messages.clone())).await;
    assert_eq!(reply.stop, StopReason::ToolUse);
    assert_eq!(reply.usage, Usage::default());
    messages.extend([reply.message, result("c1", "the file")]);
    let (events, reply) = place.ask(asked(messages)).await;
    assert_eq!(events.last().unwrap(), "done");
    // The line that broke belongs to the reply before, whose cost is not known already.
    assert_eq!(reply.unwrap().usage.output, Some(20));
    assert_eq!(place.codex.started().len(), 1);
}

/// Codex asks for a tool while the reply is still open. When its count comes after the result, it is not the next one's.
#[tokio::test]
async fn a_late_count_is_not_taken_for_the_next_reply() {
    let usage = json!({"inputTokens": 7, "outputTokens": 7, "cachedInputTokens": 0});
    let turn = Turn::new()
        .calls("c1", "read_file", json!({"path": "a.txt"}))
        .asks_early()
        .prints("rawResponse/completed", json!({"usage": usage}))
        .writes_down()
        .says(&["Done."])
        .counts(2_000, 20)
        .ends();
    let mut place = place(with_turn(turn)).await;
    place.provider = place.provider.with_silence(Duration::from_millis(300));
    let mut messages = vec![written("go")];
    let reply = place.reply(asked(messages.clone())).await;
    messages.extend([reply.message, result("c1", "the file")]);
    let reply = place.reply(asked(messages)).await;
    assert_eq!(reply.stop, StopReason::EndTurn);
    assert_eq!(reply.usage.output, Some(20));
}

#[tokio::test]
async fn an_answer_without_words_says_so() {
    let place = place(with_turn(Turn::new().counts(1_000, 10).ends())).await;
    let (_, reply) = place.ask(asked(vec![written("go")])).await;
    let reply = reply.unwrap();
    let StopReason::Refusal { explanation, .. } = &reply.stop else {
        panic!("{:?}", reply.stop);
    };
    assert!(explanation.as_ref().unwrap().contains("no words"));
    assert_eq!(reply.usage.output, Some(10));
}

#[tokio::test]
async fn a_tool_of_codexs_own_ends_the_run_at_once() {
    for kind in ["commandExecution", "fileChange", "mcpToolCall", "webSearch"] {
        let item = json!({"item": {"type": kind, "id": "x"}});
        let turn = Turn::new().prints("item/started", item).rests(30.0);
        let place = place(with_turn(turn)).await;
        let asked = place.error(asked(vec![written("go")]));
        let error = tokio::time::timeout(Duration::from_secs(10), asked).await;
        let error = error.expect("it ends at once");
        assert!(error.to_string().contains(kind), "{error}");
    }
}

/// What Codex asks for that it was not offered, as a permission for a command, is refused.
#[tokio::test]
async fn codex_may_ask_for_nothing_but_recodeings_tools() {
    let params = json!({"command": "ls", "item": {}});
    let mut turn = Turn::new();
    turn = turn.asks_for("item/commandExecution/requestApproval", params);
    let place = place(with_turn(turn.says(&["Hi."]).counts(1_000, 1).ends())).await;
    place.reply(asked(vec![written("go")])).await;
    let started = place.codex.started();
    let answers = started[0].answers();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["error"]["code"], -32601);
}

#[tokio::test]
async fn another_model_is_named() {
    let params = json!({"fromModel": MODEL, "toModel": "gpt-6", "reason": "highRiskCyberActivity"});
    let turn = Turn::new().prints("model/rerouted", params);
    let place = place(with_turn(turn.says(&["Hi."]).counts(1_000, 1).ends())).await;
    let reply = place.reply(asked(vec![written("go")])).await;
    assert_eq!(reply.served_by.as_deref(), Some("gpt-6"));
}

#[tokio::test]
async fn failures_have_the_names_they_have_on_the_direct_way() {
    let status = |kind: &str, status: u16| json!({kind: {"httpStatusCode": status}});
    for (message, info, code, unbilled, words) in [
        (
            "You've hit your usage limit. Try again at 3:40 PM.",
            json!("usageLimitExceeded"),
            "plan_refused",
            true,
            "Try again at 3:40 PM.",
        ),
        (
            "unexpected status 401 Unauthorized: over, url: https://x",
            status("httpConnectionFailed", 401),
            "auth_failed",
            true,
            "401",
        ),
        (
            "unexpected status 403 Forbidden: no, url: https://x",
            status("httpConnectionFailed", 403),
            "auth_failed",
            true,
            "403",
        ),
        ("over", json!("unauthorized"), "auth_failed", true, "401"),
        (
            "unexpected status 529 Overloaded: busy, url: https://x",
            status("httpConnectionFailed", 529),
            "overloaded",
            true,
            "529",
        ),
        (
            "Selected model is at capacity.",
            json!("serverOverloaded"),
            "overloaded",
            true,
            "503",
        ),
        (
            "Policy-restricted capacity is unavailable. Please try again later.",
            json!("policyCapacityUnavailable"),
            "overloaded",
            true,
            "503",
        ),
        (
            "rate limit exceeded: Temporary limit.",
            json!("rateLimitExceeded"),
            "overloaded",
            true,
            "429",
        ),
        (
            "Connection failed: error sending request",
            json!({"httpConnectionFailed": {"httpStatusCode": null}}),
            "network_error",
            true,
            "error sending request",
        ),
        (
            "We're currently experiencing high demand.",
            json!("internalServerError"),
            "provider_error",
            false,
            "high demand",
        ),
        (
            "unexpected status 502 Bad Gateway: upstream, url: https://x",
            status("httpConnectionFailed", 502),
            "provider_error",
            false,
            "HTTP 502",
        ),
        (
            "unexpected status 504 Gateway Timeout: upstream, url: https://x",
            status("httpConnectionFailed", 504),
            "provider_error",
            false,
            "HTTP 504",
        ),
        (
            "exceeded retry limit, last status: 429 Too Many Requests. Try again later.",
            status("responseTooManyFailedAttempts", 429),
            "rate_limited",
            true,
            "",
        ),
        (
            "Your input is too long.",
            json!("contextWindowExceeded"),
            "context_overflow",
            false,
            "too long",
        ),
        (
            "{\"error\":{\"message\":\"Bad words.\",\"type\":\"invalid_request_error\"}}",
            json!("other"),
            "invalid_request",
            true,
            "Bad words.",
        ),
        (
            "stream disconnected before completion: It broke.",
            json!("other"),
            "stream_error",
            false,
            "It broke.",
        ),
    ] {
        let place = place(with_turn(Turn::new().fails(message, info))).await;
        let error = place.error(asked(vec![written("go")])).await;
        assert_eq!(error.code(), code, "{error}");
        assert_eq!(error.provably_unbilled(), unbilled, "{error}");
        assert!(error.to_string().contains(words), "{error}");
    }
}

/// Once the reply has begun, a refusal came after work that is billed. So it may have when a line broke off before.
#[tokio::test]
async fn a_failure_after_the_reply_began_is_a_broken_reply() {
    for info in ["serverOverloaded", "internalServerError"] {
        for turn in [
            Turn::new().begins_to_say(&["Half"]).0,
            Turn::new().logs(CUT),
        ] {
            let place = place(with_turn(turn.fails("At capacity.", json!(info)))).await;
            let error = place.error(asked(vec![written("go")])).await;
            assert_eq!(error.code(), "stream_error", "{info}");
            assert!(error.to_string().contains("At capacity."), "{error}");
        }
    }
}

/// A task that runs for hours waits for that time. Without one, it can be a balance that is used up.
#[tokio::test]
async fn a_refusal_says_when_to_ask_again() {
    let refused = "exceeded retry limit, last status: 429 Too Many Requests";
    for (words, at) in [
        (
            ". Try again at 2100-01-02 01:02:03 UTC.",
            Some(WRITTEN + HOUR * 2 + 32 * 60_000 + 3_000),
        ),
        (". Try again at 2027-01-01 00:00:00 UTC.", Some(0)),
        ("", None),
        (". Try again at 3:40 PM.", None),
        (". Try again at 2100-13-40 99:99:99 UTC.", None),
    ] {
        let info = json!({"responseTooManyFailedAttempts": {"httpStatusCode": 429}});
        let turn = Turn::new().fails(&format!("{refused}{words}"), info);
        let place = place(with_turn(turn)).await;
        let error = place.error(asked(vec![written("go")])).await;
        let LlmError::RateLimited { retry_after_ms, .. } = error else {
            panic!("{error:?}");
        };
        let left = at.map(|at| at.saturating_sub(long_task::now_ms()));
        let is_near = |(told, left): (u64, u64)| told.abs_diff(left) < 60_000;
        assert_eq!(retry_after_ms.is_some(), left.is_some(), "{words}");
        assert!(retry_after_ms.zip(left).is_none_or(is_near), "{words}");
    }
}

#[tokio::test]
async fn a_stop_ends_the_program() {
    let turn = Turn::new().begins_to_say(&["Half"]).0.rests(60.0);
    let place = place(with_runs(vec![
        vec![turn],
        vec![Turn::new().says(&["Hi."]).counts(1_000, 1).ends()],
    ]))
    .await;
    let cancel = CancellationToken::new();
    let stream = place
        .provider
        .stream(asked(vec![written("go")]), cancel.clone())
        .await;
    let asked_to_stop = recode_llm::drain_with(stream.unwrap(), |event| {
        if matches!(event, StreamEvent::Text { .. }) {
            cancel.cancel();
        }
    });
    let error = tokio::time::timeout(Duration::from_secs(10), asked_to_stop).await;
    assert_eq!(error.expect("at once").unwrap_err(), LlmError::Cancelled);
    assert!(!place.codex.started()[0].is_running());
    // The next message goes to a new one.
    place.reply(asked(vec![written("go")])).await;
    assert_eq!(place.codex.started().len(), 2);
}

/// Codex asks OpenAI who is signed in before anything is sent, and that can take a while.
#[tokio::test]
async fn a_stop_does_not_wait_for_a_program_that_says_nothing() {
    let codex = FakeCodex {
        is_silent: true,
        ..FakeCodex::default()
    };
    let place = place(codex).await;
    let cancel = CancellationToken::new();
    let request = asked(vec![written("go")]);
    let begins = place.provider.stream(request, cancel.clone());
    let stops = async {
        while place.codex.started().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let both = async { tokio::join!(begins, stops).0 };
    let reply = tokio::time::timeout(Duration::from_secs(20), both).await;
    let error = reply.expect("at once").err();
    assert_eq!(error, Some(LlmError::Cancelled));
    assert!(!place.codex.started()[0].is_running());
}

#[tokio::test]
async fn a_reply_that_runs_when_the_day_is_over_ends_there() {
    let turn = Turn::new().says(&["Whole."]).begins_to_say(&["Half"]).0;
    let place = place(with_turn(turn.rests(60.0))).await;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = u64::try_from(now.unwrap().as_millis()).unwrap();
    let mut message = Message::user("go");
    message.meta.created_ms = now - 24 * 60 * 60 * 1_000 + 2_000;
    let reply = tokio::time::timeout(Duration::from_secs(20), place.ask(asked(vec![message])));
    let (events, reply) = reply.await.expect("it ends with the day");
    let reply = reply.unwrap();
    // Half a text is not saved, so it does not stay in the chat either.
    assert_eq!(
        events[3..],
        [
            "text1 Half",
            "start gpt-6.3-astra",
            "text0 Whole.",
            "end0",
            "usage",
            "done"
        ]
    );
    let name = StopReason::OUT_OF_TIME.to_string();
    assert_eq!(reply.stop, StopReason::Other { name });
    assert_eq!(reply.usage, Usage::default());
    assert_eq!(reply.message.blocks.last(), Some(&Block::text("Whole.")));
    assert!(!place.codex.started()[0].is_running());
}

/// The cost of a part of the work that was lost or not told is not known, so it is not told as if it were.
#[tokio::test]
async fn a_cost_is_told_only_when_all_of_it_is_known() {
    let broken = || json!({"responseStreamDisconnected": {"httpStatusCode": null}});
    let refused = |status: u16| json!({"httpConnectionFailed": {"httpStatusCode": status}});
    let shortens = json!({"item": {"type": "contextCompaction", "id": "x"}});
    for (turn, known, words) in [
        (
            Turn::new().asks_again("Reconnecting... 1/5", broken(), "We're very busy."),
            None,
            "waiting OpenAI did not answer (We're very busy.). The agent waits while Codex asks again.",
        ),
        (
            Turn::new().asks_again("Reconnecting... 1/5", refused(503), ""),
            Some(20),
            "waiting OpenAI did not answer (Reconnecting... 1/5). The agent waits while Codex asks again.",
        ),
        (
            Turn::new().asks_again("Reconnecting... 1/5", refused(502), "Bad Gateway"),
            Some(20),
            "waiting OpenAI did not answer (Bad Gateway). The agent waits while Codex asks again.",
        ),
        // What it had said by then is billed.
        (
            Turn::new()
                .says(&["Whole."])
                .asks_again("Reconnecting... 1/5", refused(503), ""),
            None,
            "start gpt-6.3-astra",
        ),
        // Once an hour it makes the line anew, and may say so.
        (
            Turn::new().asks_again("Reconnecting... 2/5", broken(), &long_task::new_line(0)),
            Some(20),
            "waiting The connection to OpenAI broke off. The agent waits while Codex asks again.",
        ),
        (
            Turn::new().prints("item/started", shortens),
            None,
            "start gpt-6.3-astra",
        ),
    ] {
        let place = place(with_turn(turn.says(&["Hi."]).counts(2_000, 20).ends())).await;
        let (events, reply) = place.ask(asked(vec![written("go")])).await;
        assert_eq!(events[0], words);
        assert_eq!(reply.unwrap().usage.output, known, "{words}");
    }
}

/// Codex names no status for these. They are its words (0.180.0).
#[tokio::test]
async fn a_request_that_openai_did_not_take_costs_nothing() {
    for words in [
        "Selected model is at capacity. Please try a different model.",
        "Policy-restricted capacity is unavailable. Please try again later.",
        "rate limit exceeded: Temporary limit.",
        "We\u{2019}re currently experiencing high demand, which may cause temporary errors.",
    ] {
        let info = json!({"responseStreamDisconnected": {"httpStatusCode": null}});
        let turn = Turn::new().asks_again("Reconnecting... 2/5", info, words);
        let place = place(with_turn(turn.says(&["Hi."]).counts(2_000, 20).ends())).await;
        let (events, reply) = place.ask(asked(vec![written("go")])).await;
        assert_eq!(
            events[0],
            format!(
                "waiting OpenAI did not answer ({words}). The agent waits while Codex asks again."
            )
        );
        assert_eq!(reply.unwrap().usage.output, Some(20), "{words}");
    }
}

/// A later version of Codex may no longer tell what OpenAI sent. A reply that cannot be saved is none, and a call that
/// cannot be saved is not run.
#[tokio::test]
async fn without_the_items_of_openai_a_reply_ends_in_words() {
    let call = json!({"callId": "c1", "namespace": null, "tool": "read_file", "arguments": {}});
    for turn in [
        Turn::new().begins_to_say(&["Hi."]).0.ends(),
        Turn::new().asks_for("item/tool/call", call).rests(30.0),
    ] {
        let place = place(with_turn(turn)).await;
        let asked = place.error(asked(vec![written("go")]));
        let error = tokio::time::timeout(Duration::from_secs(10), asked).await;
        let error = error.expect("it ends at once");
        assert_eq!(error.code(), "stream_error");
        assert!(error.to_string().contains("what OpenAI sent"), "{error}");
    }
}

#[tokio::test]
async fn a_turn_that_codex_stops_is_a_broken_reply() {
    let stopped = json!({"turn": {"status": "interrupted", "error": null}});
    let turn = Turn::new().prints("turn/completed", stopped);
    let place = place(with_turn(turn)).await;
    let error = place.error(asked(vec![written("go")])).await;
    assert_eq!(error.code(), "stream_error");
    assert!(error.to_string().contains("stopped the turn"), "{error}");
}
