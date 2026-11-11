//! Properties that hold for every stream the encoder writes, whatever the events were.

mod common;

use common::{End, Scenario};
use recode_core::{AgentEvent, Gain};
use recode_line::{
    Encoder, EncoderOptions, Failure, OUT_TYPES, OutMessage, PROTOCOL, Parsed, SYSTEM_SUBTYPES,
    parse_out_line, to_line,
};
use serde_json::Value;

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap_or_else(|error| panic!("not JSON ({error}): {line}"))
}

/// The stream, numbered and shortened, for failure messages.
fn dump(lines: &[String]) -> String {
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        let short: String = line.chars().take(260).collect();
        out.push_str(&format!("{:>4} {short}\n", index + 1));
    }
    out
}

/// The checks every stream must pass. `label` names the stream in failure messages.
fn check_stream(label: &str, lines: &[String]) {
    assert!(!lines.is_empty(), "{label}: no lines at all");
    let values: Vec<Value> = lines.iter().map(|line| parse(line)).collect();

    // Every line is one JSON object on one line, carries a known type, and reads back unchanged.
    for (index, (line, value)) in lines.iter().zip(&values).enumerate() {
        let number = index + 1;
        assert!(
            !line.contains('\n') && !line.contains('\r'),
            "{label}:{number} has a line break"
        );
        let object = value
            .as_object()
            .unwrap_or_else(|| panic!("{label}:{number} is not an object"));
        let kind = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("{label}:{number} has no type"));
        assert!(OUT_TYPES.contains(&kind), "{label}:{number} type {kind}");
        if kind == "system" {
            let subtype = object.get("subtype").and_then(Value::as_str).unwrap_or("");
            assert!(
                SYSTEM_SUBTYPES.contains(&subtype),
                "{label}:{number} subtype {subtype}"
            );
        }
        assert!(
            object.contains_key("session_id"),
            "{label}:{number} has no session_id"
        );
        let top_level = kind == "result" || object.get("subtype") == Some(&Value::from("init"));
        assert_eq!(
            object.contains_key("parent_tool_use_id"),
            !top_level,
            "{label}:{number} parent_tool_use_id"
        );
        match parse_out_line(line, number as u64) {
            Ok(Parsed::Known(message)) => assert_eq!(
                &to_line(&message).unwrap(),
                line,
                "{label}:{number} changes when read and written again"
            ),
            other => panic!("{label}:{number} does not read back: {other:?}"),
        }
    }

    // init is first and is the only kind of line that names the protocol.
    assert_eq!(values[0]["type"], "system", "{label}: first line");
    assert_eq!(values[0]["subtype"], "init", "{label}: first line");
    for (index, value) in values.iter().enumerate() {
        let is_init = value["type"] == "system" && value["subtype"] == "init";
        assert_eq!(
            value.get("protocol").is_some(),
            is_init,
            "{label}:{} protocol field",
            index + 1
        );
        if is_init {
            assert_eq!(value["protocol"], PROTOCOL);
        }
    }

    // result is last and there is exactly one.
    let results = values
        .iter()
        .filter(|value| value["type"] == "result")
        .count();
    assert_eq!(results, 1, "{label}: number of result lines");
    let last = values.last().unwrap();
    assert_eq!(last["type"], "result", "{label}: last line");
    assert_eq!(
        last["is_error"],
        Value::Bool(last["subtype"] != "success"),
        "{label}: is_error and subtype disagree"
    );
    assert_eq!(
        last.get("error").is_some(),
        last["is_error"] == true,
        "{label}: error text and is_error disagree"
    );

    // Lines follow the session of the latest init.
    let mut session = &Value::Null;
    for (index, value) in values.iter().enumerate() {
        if value["type"] == "system" && value["subtype"] == "init" {
            session = &value["session_id"];
        }
        assert_eq!(
            &value["session_id"],
            session,
            "{label}:{} session id",
            index + 1
        );
    }

    // A tool result never comes before the assistant line with its tool_use, unless the turn (or
    // the overdub, the take, or the run) ended in between and the held result had to be let go.
    for (index, value) in values.iter().enumerate() {
        if value["type"] != "user" {
            continue;
        }
        let parent = &value["parent_tool_use_id"];
        for block in value["message"]["content"].as_array().unwrap() {
            if block["type"] != "tool_result" {
                continue;
            }
            let id = &block["tool_use_id"];
            let announces = |candidate: &Value| {
                candidate["type"] == "assistant"
                    && &candidate["parent_tool_use_id"] == parent
                    && candidate["message"]["content"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|b| b["type"] == "tool_use" && &b["id"] == id)
            };
            if values[..index].iter().any(announces) {
                continue;
            }
            let Some(later) = values[index..].iter().position(announces) else {
                continue;
            };
            let boundary = values[index..index + later].iter().any(|between| {
                let subtype = &between["subtype"];
                (between["type"] == "system"
                    && (subtype == "overdub_finished"
                        || subtype == "init"
                        || ((subtype == "turn_finished" || subtype == "turn_failed")
                            && &between["parent_tool_use_id"] == parent)))
                    || between["type"] == "result"
            });
            assert!(
                boundary,
                "{label}:{} tool result {id} precedes its tool_use\n{}",
                index + 1,
                dump(lines)
            );
        }
    }
}

#[test]
fn every_scenario_passes_the_stream_checks_under_every_option() {
    for scenario in common::all() {
        for options in common::all_options() {
            let label = format!("{} {options:?}", scenario.name);
            check_stream(&label, &scenario.lines(options));
        }
    }
}

#[test]
fn result_is_last_and_unique_even_when_the_caller_keeps_going() {
    for scenario in common::all() {
        let mut encoder = Encoder::new(EncoderOptions::default(), common::session());
        let mut out: Vec<OutMessage> = Vec::new();
        for event in &scenario.events {
            out.extend(encoder.encode(event));
        }
        out.extend(encoder.finish(10));
        assert!(encoder.is_finished());
        // Nothing may follow the result: not events, not a second ending, not input errors.
        for event in &scenario.events {
            assert!(encoder.encode(event).is_empty());
        }
        assert!(encoder.finish(11).is_empty());
        assert!(
            encoder
                .fail(Failure::execution("late", "too late"), 12)
                .is_empty()
        );
        assert!(
            encoder
                .input_error(&recode_line::LineError::BadUtf8 { line: 1 })
                .is_empty()
        );
        let lines: Vec<String> = out.iter().map(|m| to_line(m).unwrap()).collect();
        check_stream(scenario.name, &lines);
        assert!(out.last().unwrap().is_result());
    }
}

#[test]
fn an_empty_event_stream_still_has_init_and_result() {
    let mut encoder = Encoder::new(EncoderOptions::default(), common::session());
    let out = encoder.finish(0);
    let lines: Vec<String> = out.iter().map(|m| to_line(m).unwrap()).collect();
    assert_eq!(lines.len(), 2);
    check_stream("empty", &lines);
    assert_eq!(encoder.exit_code(), Some(0));
}

#[test]
fn unknown_costs_and_usage_are_null_never_zero() {
    for (scenario, cost_known) in [
        (common::failed_turn(), false),
        (common::cut(), false),
        (common::extensions(), false),
        (common::no_take(), false),
        (common::plain_answer(), true),
    ] {
        let lines = scenario.lines(EncoderOptions::default());
        let result = parse(lines.last().unwrap());
        assert_eq!(
            result["total_cost_usd"].is_number(),
            cost_known,
            "{}",
            scenario.name
        );
        assert_eq!(result["total_cost_micro_usd"].is_number(), cost_known);
        for line in &lines {
            let value = parse(line);
            for key in ["total_cost_usd", "total_cost_micro_usd"] {
                if let Some(cost) = value.get(key) {
                    assert!(
                        cost.is_null() || cost.as_f64().unwrap() > 0.0,
                        "{}: {key} is zero in {line}",
                        scenario.name
                    );
                }
            }
        }
    }
    // No meter at all: the result has no usage object, rather than one full of zeros.
    let lines = common::failed_turn().lines(EncoderOptions::default());
    assert!(parse(lines.last().unwrap())["usage"].is_null());
    // A meter that knows only the input count: the other counts are null.
    let lines = common::extensions().lines(EncoderOptions::default());
    let usage = &parse(lines.last().unwrap())["usage"];
    assert_eq!(usage["input_tokens"], 5200);
    assert!(usage["output_tokens"].is_null());
}

#[test]
fn exit_codes_follow_the_result() {
    let expected = [
        ("plain_answer", "success", 0),
        ("parallel_tools", "success", 0),
        ("failed_turn", "error_during_execution", 1),
        ("cut", "error_cancelled", 1),
        ("overdub", "success", 0),
        ("thinking", "success", 0),
        ("streaming", "success", 0),
        ("extensions", "success", 0),
        ("no_take", "error_configuration", 2),
    ];
    for (scenario, (name, subtype, exit)) in common::all().iter().zip(expected) {
        assert_eq!(scenario.name, name);
        let out = scenario.encode(EncoderOptions::default());
        let Some(OutMessage::Result(result)) = out.last() else {
            panic!("{name}: no result");
        };
        assert_eq!(result.subtype.as_str(), subtype, "{name}");
        assert_eq!(result.exit_code(), exit, "{name}");
    }
}

#[test]
fn nested_lines_point_at_the_call_that_started_the_overdub() {
    let lines = common::overdub().lines(EncoderOptions::default());
    let values: Vec<Value> = lines.iter().map(|line| parse(line)).collect();
    let nested: Vec<&Value> = values
        .iter()
        .filter(|value| value["parent_tool_use_id"] == "c1")
        .collect();
    // Two assistant lines, gate, tool start, tool result, meter, turn end.
    assert_eq!(nested.len(), 7);
    assert!(nested.iter().any(|value| value["type"] == "assistant"));
    assert!(nested.iter().any(|value| value["type"] == "user"));
    // The main agent's own lines, including the overdub's start and end, have no parent.
    for value in &values {
        if value["type"] == "system"
            && (value["subtype"] == "overdub_started" || value["subtype"] == "overdub_finished")
        {
            assert!(value["parent_tool_use_id"].is_null());
            assert_eq!(value["tool_use_id"], "c1");
        }
    }
    // The overdub's requests are not counted as the main agent's.
    assert_eq!(values.last().unwrap()["num_turns"], 2);
}

#[test]
fn inline_media_writes_the_bytes() {
    let scenario = common::extensions();
    let inline = scenario.lines(EncoderOptions {
        inline_media: true,
        ..EncoderOptions::default()
    });
    assert!(
        inline
            .iter()
            .any(|line| line.contains("iVBORw0KGgoAAAANSUhEUg=="))
    );
    let omitted = scenario.lines(EncoderOptions::default());
    assert!(!omitted.iter().any(|line| line.contains("iVBORw0KGgo")));
    assert!(
        omitted
            .iter()
            .any(|line| line.contains(r#""type":"omitted""#))
    );
}

/// A small deterministic generator, so the test needs no dependency and fails the same way twice.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Events in no sensible order: the encoder must still write a well-formed stream.
#[test]
fn shuffled_events_still_give_a_well_formed_stream() {
    let mut pool: Vec<AgentEvent> = common::all()
        .into_iter()
        .flat_map(|scenario| scenario.events)
        .collect();
    let nested: Vec<AgentEvent> = pool
        .iter()
        .step_by(3)
        .map(|event| common::inside("od_7", event.clone()))
        .collect();
    let twice_nested: Vec<AgentEvent> = pool
        .iter()
        .step_by(7)
        .map(|event| common::inside("od_7", common::inside("od_8", event.clone())))
        .collect();
    pool.extend(nested);
    pool.extend(twice_nested);
    pool.push(AgentEvent::TakeOpened {
        take: recode_core::TakeId::from_parts(5, [5; 10]),
        gain: Gain::Clean,
        model: "mock/other".into(),
        cwd: "/elsewhere".into(),
        title: None,
        resumed: false,
    });

    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..400 {
        let options = common::all_options()[rng.below(8)];
        let mut encoder = Encoder::new(options, common::session());
        let mut out: Vec<OutMessage> = Vec::new();
        let length = rng.below(80);
        let finish_at = rng.below(120);
        for index in 0..length {
            if index == finish_at {
                out.extend(encoder.finish(1));
            }
            let event = &pool[rng.below(pool.len())];
            out.extend(encoder.encode(event));
        }
        let ending = if rng.below(4) == 0 {
            End::Fail(Failure::execution("signal", "terminated"), 2)
        } else {
            End::Finish(2)
        };
        out.extend(match ending {
            End::Finish(ms) => encoder.finish(ms),
            End::Fail(failure, ms) => encoder.fail(failure, ms),
        });
        let lines: Vec<String> = out.iter().map(|m| to_line(m).unwrap()).collect();
        check_stream(&format!("round {round}"), &lines);
        assert!(matches!(encoder.exit_code(), Some(0..=2)));
    }
}

/// The same events always give the same bytes.
#[test]
fn encoding_is_deterministic() {
    for scenario in common::all() {
        let scenario: Scenario = scenario;
        for options in common::all_options() {
            assert_eq!(scenario.lines(options), scenario.lines(options));
        }
    }
}
