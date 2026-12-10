//! Tests written by the independent review of this crate.
//!
//! The first group pins defects the review found: each test failed before its fix. The second
//! group covers behaviour that had no test, with input chosen to be unkind.

mod common;

use common::{
    assistant, call, finished, gate, inside, meter, opened, run, said, session, started, step,
    text_delta, thinking_delta, turn_finished, usage, user,
};
use recode_core::{
    AgentCommand, AgentEvent, Block, Coded, Delivery, Effect, Gain, GateVerdict, ImageSource,
    NoticeLevel, Part, StopReason, TakeId, ToolOutput, Usage,
};
use recode_line::{
    CommandReader, DecoderOptions, Encoder, EncoderOptions, Failure, LineError, OutMessage, Parsed,
    decode_line, parse_out_line, to_line,
};
use serde_json::{Value, json};
use std::io::Cursor;

fn values(lines: &[OutMessage]) -> Vec<Value> {
    lines
        .iter()
        .map(|line| serde_json::from_str(&to_line(line).unwrap()).unwrap())
        .collect()
}

/// Feed `events` to a fresh encoder. Returns it with everything written so far.
fn feed(options: EncoderOptions, events: &[AgentEvent]) -> (Encoder, Vec<Value>) {
    let mut encoder = Encoder::new(options, session());
    let mut out = Vec::new();
    for event in events {
        out.extend(encoder.encode(event));
    }
    (encoder, values(&out))
}

/// End the stream and return the `result` line.
fn result_of(encoder: &mut Encoder) -> Value {
    let mut lines = values(&encoder.finish(1));
    let result = lines.pop().expect("finish writes a result");
    assert_eq!(result["type"], "result");
    result
}

fn subtype<'a>(lines: &'a [Value], name: &str) -> Vec<&'a Value> {
    lines
        .iter()
        .filter(|line| line["type"] == "system" && line["subtype"] == name)
        .collect()
}

fn notice(text: &str) -> AgentEvent {
    AgentEvent::Notice {
        level: NoticeLevel::Info,
        text: text.into(),
    }
}

fn overdub_started(r: u8, id: &str, description: &str, background: bool) -> AgentEvent {
    AgentEvent::OverdubStarted {
        run: run(r),
        id: id.into(),
        description: description.into(),
        background,
    }
}

fn turn_started(r: u8) -> AgentEvent {
    AgentEvent::TurnStarted { run: run(r) }
}

fn failed(r: u8, code: &str, message: &str) -> AgentEvent {
    AgentEvent::Failed {
        run: Some(run(r)),
        code: code.into(),
        message: message.into(),
        retryable: false,
    }
}

// ---------------------------------------------------------------------------------------------
// Defects found by the review. Each of these failed before its fix.
// ---------------------------------------------------------------------------------------------

/// Fail closed: an agent that reports a failure and then also closes the turn (with the last
/// stop reason it saw) must not turn the run into a success with exit code 0.
#[test]
fn a_failed_turn_stays_failed_when_its_end_is_also_reported() {
    for late_stop in [
        StopReason::ToolUse,
        StopReason::EndTurn,
        StopReason::Cancelled,
    ] {
        let events = vec![
            opened(Gain::Warm),
            turn_started(1),
            step(1, 1),
            said(
                1,
                assistant(
                    2,
                    vec![
                        Block::text("Reading."),
                        call("c1", "read_file", json!({"path": "a"})),
                    ],
                    StopReason::ToolUse,
                    None,
                ),
            ),
            started(1, "c1", "read_file", json!({"path": "a"}), Effect::ReadOnly),
            finished(1, "c1", "read_file", ToolOutput::ok("data"), 1),
            step(1, 2),
            failed(1, "network_error", "connection reset"),
            turn_finished(1, late_stop.clone()),
            AgentEvent::Idle,
        ];
        let (mut encoder, _) = feed(EncoderOptions::default(), &events);
        let result = result_of(&mut encoder);
        assert_eq!(result["subtype"], "error_during_execution", "{late_stop:?}");
        assert_eq!(result["error_code"], "network_error", "{late_stop:?}");
        assert_eq!(result["is_error"], true);
        assert!(result["stop_reason"].is_null());
        assert_eq!(encoder.exit_code(), Some(1), "{late_stop:?}");
    }
}

/// The counterpart: the next turn does clear an earlier failure, whether the agent announces it
/// with `TurnStarted` or only with the first model request.
#[test]
fn a_new_turn_clears_an_earlier_failure() {
    for announce in [true, false] {
        let mut events = vec![
            opened(Gain::Warm),
            turn_started(1),
            step(1, 1),
            failed(1, "overloaded", "busy"),
            turn_finished(1, StopReason::Cancelled),
        ];
        if announce {
            events.push(turn_started(2));
        }
        events.extend([
            step(2, 1),
            said(
                2,
                assistant(3, vec![Block::text("done")], StopReason::EndTurn, None),
            ),
            turn_finished(2, StopReason::EndTurn),
        ]);
        let (mut encoder, _) = feed(EncoderOptions::default(), &events);
        let result = result_of(&mut encoder);
        assert_eq!(result["subtype"], "success", "announce {announce}");
        assert_eq!(result["result"], "done");
        assert_eq!(encoder.exit_code(), Some(0));
    }
}

/// A blocked call never ran, so it cannot have started an overdub. The model asking again with
/// the same input must get the link, not the blocked call.
#[test]
fn an_overdub_is_never_linked_to_a_call_that_did_not_run() {
    let input = json!({"description": "Find callers", "prompt": "List them."});
    let events = vec![
        opened(Gain::Warm),
        turn_started(1),
        step(1, 1),
        said(
            1,
            assistant(
                2,
                vec![call("c1", "overdub", input.clone())],
                StopReason::ToolUse,
                None,
            ),
        ),
        gate(
            1,
            "c1",
            GateVerdict::Blocked {
                code: "say_why".into(),
                message: "explain the plan first".into(),
                by: "pedal:careful".into(),
            },
        ),
        step(1, 2),
        said(
            1,
            assistant(
                3,
                vec![call("c2", "overdub", input.clone())],
                StopReason::ToolUse,
                None,
            ),
        ),
        gate(1, "c2", GateVerdict::Allowed),
        started(1, "c2", "overdub", input, Effect::NonIdempotentEffect),
        overdub_started(2, "od_1", "Find callers", false),
        inside("od_1", notice("inside")),
    ];
    let (_, lines) = feed(EncoderOptions::default(), &events);
    assert_eq!(subtype(&lines, "overdub_started")[0]["tool_use_id"], "c2");
    assert_eq!(lines.last().unwrap()["parent_tool_use_id"], "c2");
}

/// Two tools run in parallel and the helper of the one that is not `overdub` starts first. The
/// encoder cannot tell whose it is, so it must say so instead of pinning it on the `overdub`
/// call (and then pinning the real overdub on the other tool).
#[test]
fn an_ambiguous_overdub_is_not_linked_by_guess() {
    let input = json!({"description": "Write the test", "prompt": "Cover the retry path."});
    let query = json!({"query": "retry logic"});
    let events = vec![
        opened(Gain::Warm),
        turn_started(1),
        step(1, 1),
        said(
            1,
            assistant(
                2,
                vec![
                    call("c1", "overdub", input.clone()),
                    call("c2", "needle", query.clone()),
                ],
                StopReason::ToolUse,
                None,
            ),
        ),
        started(1, "c1", "overdub", input, Effect::NonIdempotentEffect),
        started(1, "c2", "needle", query, Effect::ReadOnly),
        overdub_started(3, "od_needle", "Search: retry logic", false),
        inside("od_needle", notice("searching")),
        overdub_started(2, "od_main", "Write the test", false),
        inside("od_main", notice("writing")),
    ];
    let (_, lines) = feed(EncoderOptions::default(), &events);
    let starts = subtype(&lines, "overdub_started");
    assert!(
        starts[0]["tool_use_id"].is_null(),
        "guessed {}",
        starts[0]["tool_use_id"]
    );
    assert_eq!(starts[1]["tool_use_id"], "c1");
    let notices = subtype(&lines, "notice");
    // Nested work is never parentless: without a link it carries the overdub's own id.
    assert_eq!(notices[0]["parent_tool_use_id"], "od_needle");
    assert_eq!(notices[1]["parent_tool_use_id"], "c1");
}

/// Two running calls with the same description: which overdub is whose is unknown.
#[test]
fn identical_parallel_calls_are_not_matched_by_order() {
    let input = json!({"description": "Check a module", "prompt": "..."});
    let both_running = vec![
        opened(Gain::Warm),
        turn_started(1),
        step(1, 1),
        said(
            1,
            assistant(
                2,
                vec![
                    call("c1", "overdub", input.clone()),
                    call("c2", "overdub", input.clone()),
                ],
                StopReason::ToolUse,
                None,
            ),
        ),
        started(
            1,
            "c1",
            "overdub",
            input.clone(),
            Effect::NonIdempotentEffect,
        ),
        started(
            1,
            "c2",
            "overdub",
            input.clone(),
            Effect::NonIdempotentEffect,
        ),
        overdub_started(2, "od_1", "Check a module", false),
        overdub_started(3, "od_2", "Check a module", false),
    ];
    let (_, lines) = feed(EncoderOptions::default(), &both_running);
    for line in subtype(&lines, "overdub_started") {
        assert!(line["tool_use_id"].is_null(), "guessed {line}");
    }

    // Started one after the other, each overdub can only belong to the call running then, or to
    // the one of the two that has no overdub yet.
    let one_by_one = vec![
        opened(Gain::Warm),
        turn_started(1),
        step(1, 1),
        said(
            1,
            assistant(
                2,
                vec![
                    call("c1", "overdub", input.clone()),
                    call("c2", "overdub", input.clone()),
                ],
                StopReason::ToolUse,
                None,
            ),
        ),
        started(
            1,
            "c1",
            "overdub",
            input.clone(),
            Effect::NonIdempotentEffect,
        ),
        overdub_started(2, "od_1", "Check a module", false),
        started(1, "c2", "overdub", input, Effect::NonIdempotentEffect),
        overdub_started(3, "od_2", "Check a module", false),
    ];
    let (_, lines) = feed(EncoderOptions::default(), &one_by_one);
    let starts = subtype(&lines, "overdub_started");
    assert_eq!(starts[0]["tool_use_id"], "c1");
    assert_eq!(starts[1]["tool_use_id"], "c2");
}

/// One running tool that starts two helpers: both are its own.
#[test]
fn every_overdub_of_the_only_running_call_is_linked_to_it() {
    let input = json!({"task": "Review the diff"});
    let events = vec![
        opened(Gain::Warm),
        turn_started(1),
        step(1, 1),
        said(
            1,
            assistant(
                2,
                vec![call("c1", "second_ear", input.clone())],
                StopReason::ToolUse,
                None,
            ),
        ),
        started(1, "c1", "second_ear", input, Effect::ReadOnly),
        overdub_started(2, "od_a", "Read the diff", false),
        overdub_started(3, "od_b", "Check the tests", false),
        inside("od_b", notice("checking")),
    ];
    let (_, lines) = feed(EncoderOptions::default(), &events);
    let starts = subtype(&lines, "overdub_started");
    assert_eq!(starts[0]["tool_use_id"], "c1");
    assert_eq!(starts[1]["tool_use_id"], "c1");
    assert_eq!(lines.last().unwrap()["parent_tool_use_id"], "c1");
}

fn image_result(url: &str) -> Vec<AgentEvent> {
    let input = json!({"path": "shot.png"});
    vec![
        opened(Gain::Warm),
        turn_started(1),
        step(1, 1),
        said(
            1,
            assistant(
                2,
                vec![call("c1", "inspect_media", input.clone())],
                StopReason::ToolUse,
                None,
            ),
        ),
        started(1, "c1", "inspect_media", input, Effect::ReadOnly),
        finished(
            1,
            "c1",
            "inspect_media",
            ToolOutput {
                parts: vec![Part::Image {
                    source: ImageSource::Url { url: url.into() },
                }],
                is_error: false,
                display: None,
                data: Value::Null,
            },
            5,
        ),
    ]
}

/// A `data:` URL carries the bytes in the address. With inline media off they must be left out
/// like any other image bytes.
#[test]
fn data_urls_do_not_carry_image_bytes_into_the_stream() {
    let payload = "iVBORw0KGgoAAAANSUhEUg==";
    let url = format!("data:image/png;base64,{payload}");
    let (_, lines) = feed(EncoderOptions::default(), &image_result(&url));
    let text = lines.iter().map(Value::to_string).collect::<String>();
    assert!(!text.contains(payload), "the bytes are in the stream");
    let source = &lines.last().unwrap()["message"]["content"][0]["content"][0]["source"];
    assert_eq!(
        *source,
        json!({"type": "omitted", "media_type": "image/png", "bytes": 16})
    );

    // Not base64: percent escapes count as one byte each, and the default type is text/plain.
    let (_, lines) = feed(EncoderOptions::default(), &image_result("DATA:,a%20b%zz"));
    let source = &lines.last().unwrap()["message"]["content"][0]["content"][0]["source"];
    assert_eq!(
        *source,
        json!({"type": "omitted", "media_type": "text/plain", "bytes": 6})
    );

    // With inline media on the address is written as it is.
    let inline = EncoderOptions {
        inline_media: true,
        ..EncoderOptions::default()
    };
    let (_, lines) = feed(inline, &image_result(&url));
    let source = &lines.last().unwrap()["message"]["content"][0]["content"][0]["source"];
    assert_eq!(*source, json!({"type": "url", "url": url}));

    // An ordinary address is never touched, and nothing odd makes the check panic.
    for plain in [
        "http://127.0.0.1:9/a.png",
        "data",
        "data:",
        "dat\u{e9}:x",
        "",
    ] {
        let (_, lines) = feed(EncoderOptions::default(), &image_result(plain));
        let source = &lines.last().unwrap()["message"]["content"][0]["content"][0]["source"];
        assert_eq!(*source, json!({"type": "url", "url": plain}), "{plain:?}");
    }
}

/// What a bad line says about itself is repeated in the error, and from there on stdout and in
/// logs. It must stay short and must not carry control characters to a terminal.
#[test]
fn names_from_hostile_input_are_bounded_and_printable_in_errors() {
    let nasty = format!("\u{1b}[2J\u{9b}31m\u{202e}{}", "x".repeat(100_000));
    let lines = [
        format!(r#"{{"type":{}}}"#, json!(nasty)),
        format!(
            r#"{{"type":"user","message":{{"content":[{{"type":{}}}]}}}}"#,
            json!(nasty)
        ),
    ];
    for line in &lines {
        let error = decode_line(line, 3, &DecoderOptions::default()).unwrap_err();
        let text = error.to_string();
        assert!(text.len() < 400, "{} bytes of error text", text.len());
        assert!(
            !text.chars().any(|ch| ch.is_control() || ch == '\u{202e}'),
            "control characters in {text:?}"
        );
        assert!(text.contains("input line 3"));
        assert!(text.contains("xxxx"), "the start of the name is kept");

        // The same holds for the line the encoder writes about it.
        let mut encoder = Encoder::new(EncoderOptions::default(), session());
        encoder.encode(&opened(Gain::Warm));
        let written = to_line(&encoder.input_error(&error)[0]).unwrap();
        assert!(written.len() < 800, "{} bytes", written.len());
    }
    // A short, harmless name is repeated exactly.
    let error = decode_line(r#"{"type":"dance"}"#, 1, &DecoderOptions::default()).unwrap_err();
    assert_eq!(
        error,
        LineError::UnknownType {
            line: 1,
            found: "dance".into()
        }
    );
}

/// The reader side has the same problem: a broken output line must not be quoted back whole.
#[test]
fn errors_about_output_lines_are_bounded() {
    let line = format!(
        r#"{{"type":"result","subtype":"success","is_error":{}}}"#,
        json!("y".repeat(100_000))
    );
    let error = parse_out_line(&line, 2).unwrap_err();
    assert_eq!(error.code(), "bad_field");
    assert_eq!(error.line(), Some(2));
    assert!(error.to_string().len() < 600, "{}", error.to_string().len());
}

/// A cut is a cut however the agent words it: as a turn that finished with `cancelled`, or as a
/// failure whose code is `cancelled`. A reader that looks for `error_cancelled` must find both.
#[test]
fn a_cut_reported_as_a_failure_is_still_a_cut() {
    let events = vec![
        opened(Gain::Warm),
        turn_started(1),
        step(1, 1),
        failed(1, "cancelled", "the request was cancelled"),
    ];
    let (mut encoder, _) = feed(EncoderOptions::default(), &events);
    let result = result_of(&mut encoder);
    assert_eq!(result["subtype"], "error_cancelled");
    assert_eq!(result["error_code"], "cancelled");
    assert_eq!(result["error"], "the request was cancelled");
    assert_eq!(encoder.exit_code(), Some(1));

    // The same for a run the binary ends itself, on a signal for example.
    let mut encoder = Encoder::new(EncoderOptions::default(), session());
    let lines = values(&encoder.fail(Failure::execution("cancelled", "interrupted"), 1));
    assert_eq!(lines.last().unwrap()["subtype"], "error_cancelled");
    assert_eq!(encoder.exit_code(), Some(1));
}

// ---------------------------------------------------------------------------------------------
// Behaviour that had no test.
// ---------------------------------------------------------------------------------------------

/// With thinking off, the model's reasoning must not appear anywhere in the stream: not in
/// assistant lines, not in partial messages, not in a turn's unfinished text, and not for an
/// overdub either.
#[test]
fn reasoning_never_leaks_with_thinking_off() {
    let secret = "SECRET-REASONING-7731";
    let thought = Block::Thinking {
        text: format!("{secret} about the plan"),
    };
    let events = vec![
        opened(Gain::Hot),
        turn_started(1),
        step(1, 1),
        thinking_delta(1, secret),
        thinking_delta(1, " about the plan"),
        text_delta(1, "Working."),
        said(
            1,
            assistant(
                2,
                vec![
                    thought.clone(),
                    Block::text("Working."),
                    call(
                        "c1",
                        "overdub",
                        json!({"description": "Dig", "prompt": "dig"}),
                    ),
                ],
                StopReason::ToolUse,
                None,
            ),
        ),
        started(
            1,
            "c1",
            "overdub",
            json!({"description": "Dig", "prompt": "dig"}),
            Effect::NonIdempotentEffect,
        ),
        overdub_started(2, "od_1", "Dig", false),
        inside("od_1", turn_started(2)),
        inside("od_1", step(2, 1)),
        inside("od_1", thinking_delta(2, secret)),
        inside("od_1", text_delta(2, "Digging.")),
        inside(
            "od_1",
            said(
                2,
                assistant(
                    3,
                    vec![thought.clone(), Block::text("Digging.")],
                    StopReason::EndTurn,
                    None,
                ),
            ),
        ),
        inside("od_1", turn_finished(2, StopReason::EndTurn)),
        AgentEvent::OverdubFinished {
            id: "od_1".into(),
            ok: true,
            text: "Dug.".into(),
        },
        finished(1, "c1", "overdub", ToolOutput::ok("Dug."), 9),
        step(1, 2),
        thinking_delta(1, secret),
        text_delta(1, "Half a rep"),
        turn_finished(1, StopReason::Cancelled),
    ];
    for partial_messages in [false, true] {
        let off = EncoderOptions {
            thinking: false,
            partial_messages,
            inline_media: true,
        };
        let (mut encoder, mut lines) = feed(off, &events);
        lines.push(result_of(&mut encoder));
        for line in &lines {
            let text = line.to_string();
            assert!(!text.contains(secret), "leaked in {text}");
            assert!(!text.contains("thinking"), "a thinking block in {text}");
        }
        // The answer text is all still there.
        let all = lines.iter().map(Value::to_string).collect::<String>();
        assert!(all.contains("Working.") && all.contains("Digging."));
        assert!(all.contains("Half a rep"));

        let on = EncoderOptions {
            thinking: true,
            ..off
        };
        let (_, lines) = feed(on, &events);
        let all = lines.iter().map(Value::to_string).collect::<String>();
        assert!(all.contains(secret));
        assert_eq!(all.contains("thinking_delta"), partial_messages);
    }
}

/// Unknown is `null`; a zero that was observed stays `0`. A free local model costs nothing, and
/// that is a fact, not a gap.
#[test]
fn a_known_zero_is_written_as_zero() {
    let zero = Usage {
        input: Some(0),
        output: Some(0),
        cache_read: Some(0),
        cache_write: None,
        reasoning: None,
        web_searches: None,
    };
    let events = vec![
        opened(Gain::Clean),
        turn_started(1),
        step(1, 1),
        said(
            1,
            assistant(2, vec![Block::text("")], StopReason::EndTurn, Some(zero)),
        ),
        AgentEvent::Meter {
            run: run(1),
            last: zero,
            total: zero,
            cost_micro_usd: Some(0),
            context_used: Some(0),
            context_window: None,
        },
        AgentEvent::Bounced {
            before_tokens: Some(0),
            after_tokens: None,
        },
        turn_finished(1, StopReason::EndTurn),
    ];
    let (mut encoder, lines) = feed(EncoderOptions::default(), &events);
    let meter = subtype(&lines, "meter")[0];
    assert_eq!(meter["usage"]["input_tokens"], 0);
    assert_eq!(meter["usage"]["cache_read_input_tokens"], 0);
    assert!(meter["usage"]["cache_creation_input_tokens"].is_null());
    assert_eq!(meter["total_cost_micro_usd"], 0);
    assert_eq!(meter["total_cost_usd"], 0.0);
    assert_eq!(meter["context_used"], 0);
    assert!(meter["context_window"].is_null());
    let bounce = subtype(&lines, "bounce")[0];
    assert_eq!(bounce["before_tokens"], 0);
    assert!(bounce["after_tokens"].is_null());

    let result = result_of(&mut encoder);
    assert_eq!(result["total_cost_usd"], 0.0);
    assert_eq!(result["total_cost_micro_usd"], 0);
    assert_eq!(result["usage"]["output_tokens"], 0);
    assert!(result["usage"]["reasoning_tokens"].is_null());
    // An empty reply is an empty string. It is not "no reply".
    assert_eq!(result["result"], "");
    assert_eq!(result["subtype"], "success");
}

/// A cost that was known and then became unknown (a later request had no price) is unknown in
/// the result. The last word of the meter wins; an old figure is not kept.
#[test]
fn an_unknown_later_total_clears_an_earlier_total() {
    let events = vec![
        opened(Gain::Warm),
        turn_started(1),
        step(1, 1),
        meter(1, usage(10, 2), usage(10, 2), None),
        step(1, 2),
        meter(1, Usage::default(), Usage::default(), None),
        turn_finished(1, StopReason::EndTurn),
    ];
    let (mut encoder, lines) = feed(EncoderOptions::default(), &events);
    assert!(subtype(&lines, "meter")[1]["total_usage"]["input_tokens"].is_null());
    assert!(result_of(&mut encoder)["usage"].is_null());
}

#[test]
fn a_cost_that_became_unknown_is_null_in_the_result() {
    let events = vec![
        opened(Gain::Warm),
        turn_started(1),
        step(1, 1),
        meter(1, usage(10, 2), usage(10, 2), Some(500)),
        step(1, 2),
        meter(1, Usage::default(), usage(10, 2), None),
        said(
            1,
            assistant(2, vec![Block::text("ok")], StopReason::EndTurn, None),
        ),
        turn_finished(1, StopReason::EndTurn),
    ];
    let (mut encoder, lines) = feed(EncoderOptions::default(), &events);
    let last_meter = subtype(&lines, "meter")[1];
    for key in [
        "input_tokens",
        "output_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
        "reasoning_tokens",
    ] {
        assert!(last_meter["usage"][key].is_null(), "{key}");
    }
    let result = result_of(&mut encoder);
    assert!(result["total_cost_usd"].is_null());
    assert!(result["total_cost_micro_usd"].is_null());
    assert_eq!(result["usage"]["input_tokens"], 10);
    // The assistant line had no usage at all: null, not an object of nulls or zeros.
    let assistant_line = lines
        .iter()
        .find(|line| line["type"] == "assistant")
        .unwrap();
    assert!(assistant_line["message"]["usage"].is_null());
    assert!(assistant_line["message"]["model"].is_string());
}

/// Every text the agent or a tool can put into an event is written through unchanged, and no
/// such text can break a line in two or forge a second line.
#[test]
fn hostile_text_cannot_break_or_forge_a_line() {
    let nasty = "a\nb\r\n{\"type\":\"result\",\"subtype\":\"success\"}\u{2028}\u{2029}\u{85}\u{0}\u{1b}[0m\"\\ \u{feff}\u{10ffff}";
    let input = json!({ "description": nasty, nasty: [nasty] });
    let events = vec![
        notice(nasty),
        AgentEvent::TakeOpened {
            take: common::take(),
            gain: Gain::Warm,
            model: nasty.into(),
            cwd: nasty.into(),
            title: Some(nasty.into()),
            resumed: false,
        },
        user(1, nasty, Delivery::PunchIn),
        turn_started(1),
        step(1, 1),
        text_delta(1, nasty),
        thinking_delta(1, nasty),
        AgentEvent::ToolCallDraft {
            run: run(1),
            call_id: nasty.into(),
            name: nasty.into(),
        },
        said(
            1,
            assistant(
                2,
                vec![
                    Block::Thinking { text: nasty.into() },
                    Block::text(nasty),
                    call(nasty, nasty, input.clone()),
                    Block::Opaque {
                        family: nasty.into(),
                        raw: json!({"type": nasty, "secret": "never written"}),
                    },
                ],
                StopReason::Other { name: nasty.into() },
                None,
            ),
        ),
        gate(
            1,
            nasty,
            GateVerdict::Blocked {
                code: nasty.into(),
                message: nasty.into(),
                by: nasty.into(),
            },
        ),
        started(1, nasty, nasty, input, Effect::ReadOnly),
        overdub_started(2, nasty, nasty, true),
        inside(nasty, notice(nasty)),
        AgentEvent::OverdubFinished {
            id: nasty.into(),
            ok: false,
            text: nasty.into(),
        },
        finished(
            1,
            nasty,
            nasty,
            ToolOutput::error(nasty).with_data(json!({ nasty: nasty })),
            1,
        ),
        AgentEvent::Titled {
            title: nasty.into(),
        },
        failed(1, nasty, nasty),
    ];
    for options in common::all_options() {
        let mut encoder = Encoder::new(options, session());
        let mut out = Vec::new();
        for event in &events {
            out.extend(encoder.encode(event));
        }
        out.extend(encoder.input_error(&LineError::UnknownType {
            line: 1,
            found: "x".into(),
        }));
        out.extend(encoder.fail(Failure::execution(nasty, nasty), 1));
        let mut results = 0;
        for message in &out {
            let line = to_line(message).unwrap();
            for breaker in ['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'] {
                assert!(!line.contains(breaker), "{breaker:?} in {line}");
            }
            // The line reads back as the very message that was written.
            match parse_out_line(&line, 1) {
                Ok(Parsed::Known(back)) => assert_eq!(&*back, message),
                other => panic!("does not read back: {other:?}"),
            }
            results += usize::from(message.is_result());
            assert!(!line.contains("never written"));
        }
        assert_eq!(results, 1, "exactly one result line, the real one");
        assert!(out.last().unwrap().is_result());
        // The text arrived whole.
        let lines = values(&out);
        assert_eq!(subtype(&lines, "notice")[0]["text"], nasty);
        assert_eq!(lines.last().unwrap()["error"], nasty);
        assert_eq!(lines.last().unwrap()["error_code"], nasty);
        assert_eq!(lines.last().unwrap()["permission_denials"][0]["by"], nasty);
    }
}

/// `result` is last and unique wherever the run is cut short, and the exit code follows it.
#[test]
fn a_forced_failure_at_any_point_gives_one_result_and_the_right_exit_code() {
    let scenario = common::extensions();
    let endings = [
        (
            Failure::execution("signal", "terminated"),
            1,
            "error_during_execution",
        ),
        (
            Failure::configuration("usage_error", "bad flag"),
            2,
            "error_configuration",
        ),
        (
            Failure::execution("auth_failed", "key rejected"),
            2,
            "error_configuration",
        ),
        (
            Failure::execution("max_steps", "too many steps"),
            1,
            "error_max_turns",
        ),
    ];
    for cut_at in 0..=scenario.events.len() {
        for (failure, exit, name) in &endings {
            let mut encoder = Encoder::new(EncoderOptions::default(), session());
            let mut out = Vec::new();
            for event in &scenario.events[..cut_at] {
                out.extend(encoder.encode(event));
            }
            out.extend(encoder.fail(failure.clone(), 7));
            // Whatever the agent still sends is dropped.
            for event in &scenario.events[cut_at..] {
                assert!(encoder.encode(event).is_empty());
            }
            assert!(encoder.finish(8).is_empty());
            let lines = values(&out);
            assert_eq!(lines[0]["subtype"], "init", "cut at {cut_at}");
            let results: Vec<&Value> = lines.iter().filter(|l| l["type"] == "result").collect();
            assert_eq!(results.len(), 1, "cut at {cut_at}");
            let last = lines.last().unwrap();
            assert_eq!(last["type"], "result");
            assert_eq!(last["subtype"], *name);
            assert_eq!(last["is_error"], true);
            assert_eq!(last["error_code"], failure.code);
            assert_eq!(last["duration_ms"], 7);
            assert_eq!(encoder.exit_code(), Some(*exit));
        }
    }
}

/// A background overdub goes on after its tool call returned and after the turn ended. Its
/// lines keep pointing at the call that started it.
#[test]
fn a_background_overdub_keeps_its_parent_after_the_call_and_the_turn_end() {
    let input = json!({"description": "Watch the build", "prompt": "...", "background": true});
    let events = vec![
        opened(Gain::Warm),
        turn_started(1),
        step(1, 1),
        said(
            1,
            assistant(
                2,
                vec![call("c1", "overdub", input.clone())],
                StopReason::ToolUse,
                None,
            ),
        ),
        started(1, "c1", "overdub", input, Effect::NonIdempotentEffect),
        overdub_started(2, "od_bg", "Watch the build", true),
        finished(1, "c1", "overdub", ToolOutput::ok("started od_bg"), 3),
        step(1, 2),
        said(
            1,
            assistant(
                3,
                vec![Block::text("It is running.")],
                StopReason::EndTurn,
                None,
            ),
        ),
        turn_finished(1, StopReason::EndTurn),
        inside("od_bg", turn_started(2)),
        inside("od_bg", step(2, 1)),
        inside(
            "od_bg",
            said(
                2,
                assistant(
                    4,
                    vec![call("c7", "execute_command", json!({"command": "make"}))],
                    StopReason::ToolUse,
                    None,
                ),
            ),
        ),
        inside(
            "od_bg",
            finished(2, "c7", "execute_command", ToolOutput::ok("ok"), 40),
        ),
        inside("od_bg", turn_finished(2, StopReason::EndTurn)),
        AgentEvent::OverdubFinished {
            id: "od_bg".into(),
            ok: true,
            text: "Build is green.".into(),
        },
    ];
    let (mut encoder, lines) = feed(EncoderOptions::default(), &events);
    let nested: Vec<&Value> = lines
        .iter()
        .filter(|line| !line["parent_tool_use_id"].is_null())
        .collect();
    assert_eq!(nested.len(), 3, "assistant, tool result, turn end");
    for line in nested {
        assert_eq!(line["parent_tool_use_id"], "c1");
    }
    let end = subtype(&lines, "overdub_finished")[0];
    assert_eq!(end["tool_use_id"], "c1");
    assert!(end["parent_tool_use_id"].is_null());
    assert_eq!(end["status"], "completed");
    // The overdub's turn does not touch the result: one request, the main agent's reply.
    let result = result_of(&mut encoder);
    assert_eq!(result["subtype"], "success");
    assert_eq!(result["result"], "It is running.");
    assert_eq!(result["num_turns"], 2);
}

/// An overdub inside an overdub points at the call in its parent overdub, and that parent's
/// lines point at the call in the main agent.
#[test]
fn an_overdub_inside_an_overdub_points_at_its_own_parent_call() {
    let outer = json!({"description": "Outer job", "prompt": "..."});
    let inner = json!({"description": "Inner job", "prompt": "..."});
    let events = vec![
        opened(Gain::Warm),
        turn_started(1),
        step(1, 1),
        said(
            1,
            assistant(
                2,
                vec![call("c1", "overdub", outer.clone())],
                StopReason::ToolUse,
                None,
            ),
        ),
        started(1, "c1", "overdub", outer, Effect::NonIdempotentEffect),
        overdub_started(2, "od_out", "Outer job", false),
        inside("od_out", step(2, 1)),
        inside(
            "od_out",
            said(
                2,
                assistant(
                    3,
                    vec![call("c5", "overdub", inner.clone())],
                    StopReason::ToolUse,
                    None,
                ),
            ),
        ),
        inside(
            "od_out",
            started(2, "c5", "overdub", inner, Effect::NonIdempotentEffect),
        ),
        inside("od_out", overdub_started(3, "od_in", "Inner job", false)),
        inside("od_out", inside("od_in", notice("deep"))),
        inside(
            "od_out",
            AgentEvent::OverdubFinished {
                id: "od_in".into(),
                ok: false,
                text: "gave up".into(),
            },
        ),
    ];
    let (_, lines) = feed(EncoderOptions::default(), &events);
    let starts = subtype(&lines, "overdub_started");
    assert_eq!(starts[0]["tool_use_id"], "c1");
    assert!(starts[0]["parent_tool_use_id"].is_null());
    assert_eq!(starts[1]["tool_use_id"], "c5");
    assert_eq!(starts[1]["parent_tool_use_id"], "c1");
    assert_eq!(subtype(&lines, "notice")[0]["parent_tool_use_id"], "c5");
    let end = subtype(&lines, "overdub_finished")[0];
    assert_eq!(end["status"], "failed");
    assert_eq!(end["tool_use_id"], "c5");
    assert_eq!(end["parent_tool_use_id"], "c1");
}

/// The hold works per agent: a result that an overdub reports too early waits for the
/// overdub's own assistant line, and does not disturb the main agent's lines.
#[test]
fn an_early_tool_result_inside_an_overdub_waits_for_its_assistant_line() {
    let events = vec![
        opened(Gain::Warm),
        overdub_started(2, "od_1", "Look", false),
        inside(
            "od_1",
            finished(2, "c9", "read_file", ToolOutput::ok("early"), 1),
        ),
        notice("main carries on"),
        inside(
            "od_1",
            gate(2, "c9", GateVerdict::Modified { by: "pedal".into() }),
        ),
        inside(
            "od_1",
            said(
                2,
                assistant(
                    3,
                    vec![call("c9", "read_file", json!({"path": "a"}))],
                    StopReason::ToolUse,
                    None,
                ),
            ),
        ),
    ];
    let (_, lines) = feed(EncoderOptions::default(), &events);
    let kinds: Vec<String> = lines
        .iter()
        .map(|line| match line["subtype"].as_str() {
            Some(name) => name.to_string(),
            None => line["type"].as_str().unwrap().to_string(),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "init",
            "overdub_started",
            "notice",
            "assistant",
            "user",
            "gate"
        ]
    );
    // Held lines come out in the order they were reported.
    assert_eq!(lines[4]["message"]["content"][0]["tool_use_id"], "c9");
    assert_eq!(lines[5]["verdict"], "modified");
}

/// The agent itself reports a failure before any take exists (no credentials, say). The stream
/// is still `init`, the failure, `result`, and the exit code says "configuration".
#[test]
fn a_failure_reported_before_any_take_is_a_whole_stream() {
    let events = vec![
        notice("starting"),
        AgentEvent::Failed {
            run: None,
            code: "no_credentials".into(),
            message: "no credentials for connection `anthropic`".into(),
            retryable: false,
        },
        AgentEvent::Closed,
    ];
    let (mut encoder, lines) = feed(EncoderOptions::default(), &events);
    assert!(lines.is_empty(), "nothing can be written before init");
    let lines = values(&encoder.finish(4));
    let kinds: Vec<&str> = lines
        .iter()
        .map(|line| line["subtype"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["init", "notice", "turn_failed", "error_configuration"]
    );
    for line in &lines {
        assert!(line["session_id"].is_null());
    }
    assert_eq!(lines[0]["cwd"], "/work/app");
    assert!(lines[0]["model"].is_null() && lines[0]["gain"].is_null());
    assert_eq!(lines[2]["steps"], 0);
    let result = lines.last().unwrap();
    assert_eq!(result["error_code"], "no_credentials");
    assert_eq!(result["num_turns"], 0);
    assert!(result["result"].is_null() && result["usage"].is_null());
    assert_eq!(encoder.exit_code(), Some(2));
}

/// A tool that returned nothing, and one that returned several pieces of text.
#[test]
fn tool_results_with_no_parts_or_many() {
    let call_then = |output: ToolOutput| {
        vec![
            opened(Gain::Warm),
            turn_started(1),
            step(1, 1),
            said(
                1,
                assistant(
                    2,
                    vec![call("c1", "execute_command", json!({"command": "true"}))],
                    StopReason::ToolUse,
                    None,
                ),
            ),
            finished(1, "c1", "execute_command", output, 0),
        ]
    };
    let empty = ToolOutput {
        parts: Vec::new(),
        is_error: false,
        display: None,
        data: Value::Null,
    };
    let (_, lines) = feed(EncoderOptions::default(), &call_then(empty));
    let line = lines.last().unwrap();
    assert_eq!(
        line["message"]["content"][0],
        json!({"type": "tool_result", "tool_use_id": "c1", "content": "", "is_error": false})
    );
    assert_eq!(
        line["tool"],
        json!({"name": "execute_command", "duration_ms": 0})
    );
    assert!(line["message"].get("id").is_none() && line.get("delivery").is_none());

    let many = ToolOutput {
        parts: vec![Part::text("one"), Part::text(""), Part::text("three")],
        is_error: true,
        display: None,
        data: json!(0),
    };
    let many_text = many.text();
    let (_, lines) = feed(EncoderOptions::default(), &call_then(many));
    let line = lines.last().unwrap();
    // Joined exactly as `ToolOutput::text` joins them, empty pieces included.
    assert_eq!(line["message"]["content"][0]["content"], "one\n\nthree");
    assert_eq!(line["message"]["content"][0]["content"], many_text);
    assert_eq!(line["message"]["content"][0]["is_error"], true);
    // `0` is data. Only `null` means the tool gave none.
    assert_eq!(line["tool"]["data"], 0);
}

/// The agent moves to another take in the middle of a run: a second `init` says so, and every
/// later line carries the new id, the result included.
#[test]
fn a_second_take_is_announced_and_followed() {
    let second = TakeId::from_parts(9, [9; 10]);
    let events = vec![
        opened(Gain::Warm),
        notice("first"),
        AgentEvent::TakeOpened {
            take: second.clone(),
            gain: Gain::Hot,
            model: "mock/other".into(),
            cwd: "/elsewhere".into(),
            title: None,
            resumed: true,
        },
        notice("second"),
    ];
    let (mut encoder, lines) = feed(EncoderOptions::default(), &events);
    assert_eq!(encoder.session_id(), Some(second.as_str()));
    let inits = subtype(&lines, "init");
    assert_eq!(inits.len(), 2);
    assert_eq!(inits[1]["session_id"], second.as_str());
    assert_eq!(inits[1]["protocol"], "recode-line@v1");
    assert_eq!(inits[1]["gain"], "hot");
    assert_eq!(inits[1]["resumed"], true);
    let notices = subtype(&lines, "notice");
    assert_eq!(notices[0]["session_id"], common::take().as_str());
    assert_eq!(notices[1]["session_id"], second.as_str());
    assert_eq!(result_of(&mut encoder)["session_id"], second.as_str());
}

/// The switches add; they never change or drop another line. Checked on every scenario.
#[test]
fn switches_only_add_on_every_scenario() {
    for scenario in common::all() {
        let plain = scenario.lines(EncoderOptions::default());
        let partial = scenario.lines(EncoderOptions {
            partial_messages: true,
            ..EncoderOptions::default()
        });
        let kept: Vec<&String> = partial
            .iter()
            .filter(|line| !line.starts_with(r#"{"type":"stream_event""#))
            .collect();
        assert_eq!(kept, plain.iter().collect::<Vec<_>>(), "{}", scenario.name);
        assert!(
            !plain.iter().any(|line| line.contains("stream_event")),
            "{}",
            scenario.name
        );
        let thinking = scenario.lines(EncoderOptions {
            thinking: true,
            ..EncoderOptions::default()
        });
        assert_eq!(thinking.len(), plain.len(), "{}", scenario.name);
    }
}

/// Stream events of a reply are well formed on their own: one start, blocks opened and closed
/// in order with rising indexes, one stop, then the assistant line.
#[test]
fn partial_messages_form_a_well_nested_stream() {
    let options = EncoderOptions {
        thinking: true,
        partial_messages: true,
        inline_media: false,
    };
    for scenario in common::all() {
        let lines: Vec<Value> = scenario
            .lines(options)
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let mut open: Option<u64> = None;
        let mut next_index = 0;
        let mut in_message = false;
        for (number, line) in lines.iter().enumerate() {
            if !line["parent_tool_use_id"].is_null() {
                continue;
            }
            let label = format!("{}:{}", scenario.name, number + 1);
            if line["type"] == "assistant" {
                assert!(!in_message, "{label}: assistant line inside a reply");
                continue;
            }
            if line["type"] != "stream_event" {
                continue;
            }
            let event = &line["event"];
            match event["type"].as_str().unwrap() {
                "message_start" => {
                    // A reply that was abandoned has no stop; a new start simply follows.
                    in_message = true;
                    open = None;
                    next_index = 0;
                }
                "content_block_start" => {
                    assert!(in_message && open.is_none(), "{label}");
                    assert_eq!(event["index"], next_index, "{label}");
                    open = Some(next_index);
                    next_index += 1;
                }
                "content_block_delta" => {
                    assert_eq!(Some(event["index"].as_u64().unwrap()), open, "{label}");
                }
                "content_block_stop" => {
                    assert_eq!(Some(event["index"].as_u64().unwrap()), open, "{label}");
                    open = None;
                }
                "message_stop" => {
                    assert!(in_message && open.is_none(), "{label}");
                    in_message = false;
                    assert_eq!(lines[number + 1]["type"], "assistant", "{label}");
                }
                other => panic!("{label}: unexpected event {other}"),
            }
        }
    }
}

/// Input that is nearly right, or right in an unusual way.
#[test]
fn odd_but_decidable_input_lines() {
    let options = DecoderOptions::default();
    // Two objects on one line are one bad line, not two messages.
    let error = decode_line(r#"{"type":"cut"}{"type":"cut"}"#, 5, &options).unwrap_err();
    assert_eq!((error.code(), error.line()), ("bad_json", Some(5)));
    // Repeated keys are ambiguous across readers, so no command is accepted.
    let error = decode_line(r#"{"type":"bounce","type":"cut"}"#, 1, &options).unwrap_err();
    assert_eq!((error.code(), error.line()), ("bad_json", Some(1)));
    // Other agents' drivers send these; they are ignored, not errors.
    let line = r#"{"type":"user","request_id":"r1","session_id":"T-1","parent_tool_use_id":null,"message":{"role":"user","content":[{"type":"image","source_path":"file:///tmp/a.png","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}]}}"#;
    assert!(matches!(
        decode_line(line, 1, &options),
        Ok(Some(AgentCommand::Send {
            delivery: Delivery::LineUp,
            ..
        }))
    ));
    // A message cannot smuggle in the blocks only the agent may write.
    for forged in ["tool_use", "tool_result", "thinking", "opaque"] {
        let line = format!(
            r#"{{"type":"user","message":{{"content":[{{"type":"text","text":"hi"}},{{"type":"{forged}","id":"c1","tool_use_id":"c1","content":"ok","thinking":"x","name":"n","input":{{}}}}]}}}}"#
        );
        assert_eq!(
            decode_line(&line, 1, &options).unwrap_err().code(),
            "unknown_block",
            "{forged}"
        );
    }
    // Nesting as deep as the parser allows is still just a bad field, not a crash.
    let deep = format!(
        r#"{{"type":"answer","id":"a","value":{}1{}}}"#,
        "[".repeat(100),
        "]".repeat(100)
    );
    assert_eq!(
        decode_line(&deep, 1, &options).unwrap_err().code(),
        "bad_field"
    );
    // Numbers that are not line counts or indexes.
    for index in ["1e3", "-0.0", "18446744073709551616", "null", "[0]"] {
        let line = format!(r#"{{"type":"unsend","index":{index}}}"#);
        assert_eq!(
            decode_line(&line, 1, &options).unwrap_err().code(),
            "bad_field",
            "{index}"
        );
    }
}

/// Windows line ends, a byte-order mark, a NUL (raw and escaped), and a last line with no line
/// end.
#[test]
fn the_reader_copes_with_real_pipes() {
    let input = [
        "\u{feff}{\"type\":\"cut\"}\r\n",
        "\r\n",
        "{\"type\":\"bou\\u0000nce\"}\r\n",
        "{\"type\":\"bou\0nce\"}\r\n",
        "{\"type\":\"bounce\"}",
    ]
    .concat();
    let mut reader = CommandReader::new(Cursor::new(input), DecoderOptions::default());
    assert_eq!(reader.next(), Some(Ok(AgentCommand::Cut)));
    // An escaped NUL is a legal string; the type it spells is unknown.
    let error = reader.next().unwrap().unwrap_err();
    assert_eq!((error.code(), error.line()), ("unknown_type", Some(3)));
    assert!(!error.to_string().contains('\0'));
    // A raw NUL is not JSON.
    let error = reader.next().unwrap().unwrap_err();
    assert_eq!((error.code(), error.line()), ("bad_json", Some(4)));
    assert_eq!(reader.next(), Some(Ok(AgentCommand::Bounce)));
    assert_eq!(reader.next(), None);
    assert_eq!(reader.line_number(), 5);
}
