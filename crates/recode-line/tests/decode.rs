//! The decoder: every input message, and every way an input line can be wrong.

use recode_core::{AgentCommand, Answer, Block, Coded, Delivery, ImageSource};
use recode_line::{
    CommandReader, Decoder, DecoderOptions, InBlock, InMessage, LineError, decode_line, in_line,
    parse_in_line,
};
use std::io::Cursor;

fn decode(line: &str) -> Result<Option<AgentCommand>, LineError> {
    decode_line(line, 1, &DecoderOptions::default())
}

fn command(line: &str) -> AgentCommand {
    match decode(line) {
        Ok(Some(command)) => command,
        other => panic!("expected a command from {line}, got {other:?}"),
    }
}

fn send(blocks: Vec<Block>, delivery: Delivery) -> AgentCommand {
    AgentCommand::Send { blocks, delivery }
}

#[test]
fn user_message_with_text() {
    let line = r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"what is 2+2?"}]}}"#;
    assert_eq!(
        command(line),
        send(vec![Block::text("what is 2+2?")], Delivery::LineUp)
    );
}

#[test]
fn user_message_with_plain_string_content_and_no_role() {
    let line = r#"{"type":"user","message":{"content":"hello"}}"#;
    assert_eq!(
        command(line),
        send(vec![Block::text("hello")], Delivery::LineUp)
    );
}

#[test]
fn duplicate_keys_are_rejected_at_every_depth_without_echoing_the_key() {
    for line in [
        r#"{"type":"user","type":"cut","message":{"content":"hello"}}"#,
        r#"{"type":"user","message":{"content":"first","content":"second"}}"#,
        r#"{"type":"user","message":{"content":[{"type":"text","text":"a","text":"b"}]}}"#,
        r#"{"type":"user","message":{"content":"a","cont\u0065nt":"b"}}"#,
        r#"{"type":"user","PRIVATE_FIXTURE":1,"PRIVATE_FIXTURE":2,"message":{"content":"a"}}"#,
    ] {
        let error = decode(line).unwrap_err();
        assert!(matches!(error, LineError::BadJson { .. }));
        assert!(!error.to_string().contains("PRIVATE_FIXTURE"));
    }
}

#[test]
fn user_message_with_several_blocks() {
    let line = r#"{"type":"user","message":{"role":"user","content":[
        {"type":"text","text":"What is in these?"},
        {"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}},
        {"type":"image","source_path":"file:///tmp/x.jpg","source":{"type":"url","url":"http://127.0.0.1:9/x.jpg"}},
        {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"JVBERi0="},"name":"spec.pdf"},
        {"type":"document","source":{"type":"base64","media_type":"text/csv","data":"YSxi"}}
    ]}}"#
        .replace('\n', " ");
    assert_eq!(
        command(&line),
        send(
            vec![
                Block::text("What is in these?"),
                Block::Image {
                    source: ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: "iVBORw0KGgo=".into(),
                    },
                },
                Block::Image {
                    source: ImageSource::Url {
                        url: "http://127.0.0.1:9/x.jpg".into(),
                    },
                },
                Block::Document {
                    media_type: "application/pdf".into(),
                    data: "JVBERi0=".into(),
                    name: Some("spec.pdf".into()),
                },
                Block::Document {
                    media_type: "text/csv".into(),
                    data: "YSxi".into(),
                    name: None,
                },
            ],
            Delivery::LineUp,
        )
    );
}

#[test]
fn an_image_alone_is_a_message() {
    let line = r#"{"type":"user","message":{"content":[{"type":"image","source":{"type":"base64","media_type":"image/webp","data":"UklGRg=="}}]}}"#;
    assert!(matches!(command(line), AgentCommand::Send { blocks, .. } if blocks.len() == 1));
}

#[test]
fn punch_in_versus_line_up() {
    let body = r#""message":{"content":"go"}"#;
    let delivery_of = |extra: &str, options: &DecoderOptions| {
        let line = format!(r#"{{"type":"user",{body}{extra}}}"#);
        match decode_line(&line, 1, options) {
            Ok(Some(AgentCommand::Send { delivery, .. })) => delivery,
            other => panic!("{line}: {other:?}"),
        }
    };
    let line_up = DecoderOptions::default();
    let punch_in = DecoderOptions {
        default_delivery: Delivery::PunchIn,
    };
    // No choice: the decoder's default, which is line-up unless the caller says otherwise.
    assert_eq!(delivery_of("", &line_up), Delivery::LineUp);
    assert_eq!(delivery_of("", &punch_in), Delivery::PunchIn);
    // Our own field.
    assert_eq!(
        delivery_of(r#","delivery":"punch_in""#, &line_up),
        Delivery::PunchIn
    );
    assert_eq!(
        delivery_of(r#","delivery":"line_up""#, &punch_in),
        Delivery::LineUp
    );
    // The field other agents' drivers send.
    assert_eq!(delivery_of(r#","steer":true"#, &line_up), Delivery::PunchIn);
    assert_eq!(
        delivery_of(r#","steer":false"#, &punch_in),
        Delivery::LineUp
    );
    // Both, agreeing.
    assert_eq!(
        delivery_of(r#","steer":true,"delivery":"punch_in""#, &line_up),
        Delivery::PunchIn
    );
}

#[test]
fn cut_bounce_shutdown_unsend() {
    assert_eq!(command(r#"{"type":"cut"}"#), AgentCommand::Cut);
    assert_eq!(command(r#"{"type":"stop_turn"}"#), AgentCommand::StopTurn);
    assert_eq!(
        command(r#"{"type":"reread_memory"}"#),
        AgentCommand::RereadMemory
    );
    assert_eq!(command(r#"{"type":"bounce"}"#), AgentCommand::Bounce);
    assert_eq!(command(r#"{"type":"shutdown"}"#), AgentCommand::Shutdown);
    assert_eq!(
        command(r#"{"type":"shutdown_after_turn"}"#),
        AgentCommand::ShutdownAfterTurn
    );
    assert_eq!(
        command(r#"{"type":"unsend","index":2}"#),
        AgentCommand::Unsend { index: 2 }
    );
    assert_eq!(
        command(r#"{"type":"unsend","index":0}"#),
        AgentCommand::Unsend { index: 0 }
    );
}

#[test]
fn answers_to_questions() {
    assert_eq!(
        command(r#"{"type":"answer","id":"ask_1","value":"Yes"}"#),
        AgentCommand::Answer {
            id: "ask_1".into(),
            answer: Answer::Chose {
                value: "Yes".into()
            },
        }
    );
    // An empty string is still an answer.
    assert_eq!(
        command(r#"{"type":"answer","id":"ask_1","value":"","dismissed":false}"#),
        AgentCommand::Answer {
            id: "ask_1".into(),
            answer: Answer::Chose { value: "".into() },
        }
    );
    assert_eq!(
        command(r#"{"type":"answer","id":"ask_1","dismissed":true}"#),
        AgentCommand::Answer {
            id: "ask_1".into(),
            answer: Answer::Dismissed,
        }
    );
    assert_eq!(
        command(r#"{"type":"answer","id":"ask_1","dismissed":true,"value":null}"#),
        AgentCommand::Answer {
            id: "ask_1".into(),
            answer: Answer::Dismissed,
        }
    );
}

#[test]
fn unknown_fields_are_ignored() {
    assert_eq!(
        command(r#"{"type":"cut","request_id":"r-1","from":{"the":"future"}}"#),
        AgentCommand::Cut
    );
    let line = r#"{"type":"user","request_id":"abc","message":{"role":"user","id":"x","content":[{"type":"text","text":"hi","cache_control":{"type":"ephemeral"}}]},"session_id":"tk_x"}"#;
    assert_eq!(
        command(line),
        send(vec![Block::text("hi")], Delivery::LineUp)
    );
}

#[test]
fn blank_lines_are_not_messages() {
    for line in ["", " ", "\t", "\r", "  \r"] {
        assert_eq!(decode(line), Ok(None), "{line:?}");
    }
    // Surrounding space and a byte-order mark do not hurt.
    assert_eq!(
        decode("  {\"type\":\"cut\"}  \r"),
        Ok(Some(AgentCommand::Cut))
    );
    assert_eq!(
        decode("\u{feff}{\"type\":\"cut\"}"),
        Ok(Some(AgentCommand::Cut))
    );
}

/// (line, error code, text the message must contain)
const MALFORMED: &[(&str, &str, &str)] = &[
    ("{", "bad_json", "not valid JSON"),
    ("{\"type\":\"cut\"", "bad_json", "not valid JSON"),
    ("{\"type\":\"cut\"} trailing", "bad_json", "not valid JSON"),
    ("{'type':'cut'}", "bad_json", "not valid JSON"),
    ("cut", "bad_json", "not valid JSON"),
    ("[1,2]", "not_an_object", "found an array"),
    ("\"cut\"", "not_an_object", "found a string"),
    ("null", "not_an_object", "found null"),
    ("42", "not_an_object", "found a number"),
    ("true", "not_an_object", "found a boolean"),
    ("{}", "missing_field", "`type`"),
    (
        r#"{"type":7}"#,
        "bad_field",
        "`type` must be a string, found a number",
    ),
    (r#"{"type":null}"#, "bad_field", "`type`"),
    (r#"{"type":"dance"}"#, "unknown_type", "`dance`"),
    (r#"{"type":"assistant"}"#, "unknown_type", "`assistant`"),
    (r#"{"type":"User"}"#, "unknown_type", "`User`"),
    (r#"{"type":"user"}"#, "missing_field", "`message`"),
    (
        r#"{"type":"user","message":[]}"#,
        "bad_field",
        "`message` must be an object",
    ),
    (
        r#"{"type":"user","message":{}}"#,
        "missing_field",
        "`message.content`",
    ),
    (
        r#"{"type":"user","message":{"role":"assistant","content":"x"}}"#,
        "bad_field",
        "`message.role`",
    ),
    (
        r#"{"type":"user","message":{"role":5,"content":"x"}}"#,
        "bad_field",
        "`message.role`",
    ),
    (
        r#"{"type":"user","message":{"content":5}}"#,
        "bad_field",
        "`message.content` must be a string or an array of blocks",
    ),
    (
        r#"{"type":"user","message":{"content":[]}}"#,
        "empty_message",
        "no content",
    ),
    (
        r#"{"type":"user","message":{"content":"  \n "}}"#,
        "empty_message",
        "no content",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"text","text":""}]}}"#,
        "empty_message",
        "no content",
    ),
    (
        r#"{"type":"user","message":{"content":[5]}}"#,
        "bad_field",
        "`message.content[0]` must be an object",
    ),
    (
        r#"{"type":"user","message":{"content":[{"text":"x"}]}}"#,
        "missing_field",
        "`message.content[0].type`",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"text","text":"a"},{"type":"tool_result","tool_use_id":"c1","content":"x"}]}}"#,
        "unknown_block",
        "content block 1 has unknown type `tool_result`",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"text"}]}}"#,
        "missing_field",
        "`message.content[0].text`",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"text","text":5}]}}"#,
        "bad_field",
        "`message.content[0].text` must be a string",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"image"}]}}"#,
        "missing_field",
        "`message.content[0].source`",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"image","source":"x.png"}]}}"#,
        "bad_field",
        "`message.content[0].source` must be an object",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"image","source":{}}]}}"#,
        "missing_field",
        "`message.content[0].source.type`",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"image","source":{"type":"file","path":"/etc/passwd"}}]}}"#,
        "bad_field",
        "`message.content[0].source.type` must be \"base64\" or \"url\"",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"image","source":{"type":"base64","data":"TWFu"}}]}}"#,
        "missing_field",
        "`message.content[0].source.media_type`",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"image","source":{"type":"base64","media_type":"image/png"}}]}}"#,
        "missing_field",
        "`message.content[0].source.data`",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"not base64!"}}]}}"#,
        "bad_field",
        "`message.content[0].source.data` must be standard base64",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":""}}]}}"#,
        "bad_field",
        "`message.content[0].source.data`",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"text","text":"x"},{"type":"image","source":{"type":"base64","media_type":"text/plain","data":"TWFu"}}]}}"#,
        "bad_field",
        "`message.content[1].source.media_type` must be an image type",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"image","source":{"type":"url","url":" "}}]}}"#,
        "bad_field",
        "`message.content[0].source.url` must not be empty",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"document","source":{"type":"url","url":"http://127.0.0.1/a.pdf"}}]}}"#,
        "bad_field",
        "`message.content[0].source.type` must be \"base64\"",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"document","source":{"type":"base64","media_type":"pdf","data":"TWFu"}}]}}"#,
        "bad_field",
        "`message.content[0].source.media_type`",
    ),
    (
        r#"{"type":"user","message":{"content":[{"type":"document","name":5,"source":{"type":"base64","media_type":"application/pdf","data":"TWFu"}}]}}"#,
        "bad_field",
        "`message.content[0].name` must be a string",
    ),
    (
        r#"{"type":"user","message":{"content":"x"},"delivery":"now"}"#,
        "bad_field",
        "`delivery` must be \"punch_in\" or \"line_up\"",
    ),
    (
        r#"{"type":"user","message":{"content":"x"},"delivery":true}"#,
        "bad_field",
        "`delivery`",
    ),
    (
        r#"{"type":"user","message":{"content":"x"},"steer":"yes"}"#,
        "bad_field",
        "`steer` must be true or false, found a string",
    ),
    (
        r#"{"type":"user","message":{"content":"x"},"steer":true,"delivery":"line_up"}"#,
        "bad_field",
        "`steer` contradicts `delivery`",
    ),
    (r#"{"type":"unsend"}"#, "missing_field", "`index`"),
    (r#"{"type":"unsend","index":-1}"#, "bad_field", "`index`"),
    (r#"{"type":"unsend","index":1.5}"#, "bad_field", "`index`"),
    (r#"{"type":"unsend","index":"0"}"#, "bad_field", "`index`"),
    (
        r#"{"type":"unsend","index":4294967296}"#,
        "bad_field",
        "`index`",
    ),
    (
        r#"{"type":"answer","value":"Yes"}"#,
        "missing_field",
        "`id`",
    ),
    (
        r#"{"type":"answer","id":7,"value":"Yes"}"#,
        "bad_field",
        "`id` must be a string",
    ),
    (
        r#"{"type":"answer","id":"","value":"Yes"}"#,
        "bad_field",
        "`id` must not be empty",
    ),
    (
        r#"{"type":"answer","id":"ask_1"}"#,
        "missing_field",
        "`value`",
    ),
    (
        r#"{"type":"answer","id":"ask_1","dismissed":false}"#,
        "missing_field",
        "`value`",
    ),
    (
        r#"{"type":"answer","id":"ask_1","value":"Yes","dismissed":true}"#,
        "bad_field",
        "`dismissed` contradicts `value`",
    ),
    (
        r#"{"type":"answer","id":"ask_1","value":5}"#,
        "bad_field",
        "`value` must be a string",
    ),
    (
        r#"{"type":"answer","id":"ask_1","dismissed":"yes"}"#,
        "bad_field",
        "`dismissed` must be true or false",
    ),
];

#[test]
fn malformed_input_is_reported_with_the_line_number() {
    for (index, (line, code, needle)) in MALFORMED.iter().enumerate() {
        let number = 100 + index as u64;
        let error = match decode_line(line, number, &DecoderOptions::default()) {
            Err(error) => error,
            Ok(other) => panic!("{line} should be rejected, got {other:?}"),
        };
        assert_eq!(error.code(), *code, "{line}");
        assert_eq!(error.line(), Some(number), "{line}");
        let text = error.to_string();
        assert!(
            text.contains(&format!("input line {number}")),
            "{line}: {text}"
        );
        assert!(text.contains(needle), "{line}: `{text}` lacks `{needle}`");
        assert!(!error.is_fatal(), "{line}");
        assert!(!error.retryable(), "{line}");
    }
}

#[test]
fn a_bad_line_does_not_stop_the_decoder() {
    let mut decoder = Decoder::new(DecoderOptions::default());
    let mut errors = Vec::new();
    let mut commands = Vec::new();
    for (line, _, _) in MALFORMED {
        match decoder.decode(line) {
            Err(error) => errors.push(error),
            Ok(other) => panic!("{line}: {other:?}"),
        }
        if let Some(command) = decoder.decode(r#"{"type":"cut"}"#).unwrap() {
            commands.push(command);
        }
    }
    assert_eq!(commands.len(), MALFORMED.len());
    for (index, error) in errors.iter().enumerate() {
        assert_eq!(error.line(), Some(2 * index as u64 + 1));
    }
    assert_eq!(decoder.line_number(), 2 * MALFORMED.len() as u64);
}

/// Deep nesting must end in an error, not in a stack overflow.
#[test]
fn deeply_nested_input_is_rejected_not_crashed_on() {
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert_eq!(decode(&deep).unwrap_err().code(), "bad_json");
    let deep = format!(
        r#"{{"type":"user","message":{{"content":{}1{}}}}}"#,
        "[".repeat(50_000),
        "]".repeat(50_000)
    );
    assert_eq!(decode(&deep).unwrap_err().code(), "bad_json");
}

/// Chop and corrupt valid lines every way a broken pipe or a buggy driver could. Whatever comes
/// out, it is a value or an error with the line number: never a panic.
#[test]
fn mangled_lines_never_panic() {
    let valid = [
        r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"héllo   wörld"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}]},"steer":true}"#,
        r#"{"type":"answer","id":"ask_1","value":"Yes"}"#,
        r#"{"type":"unsend","index":3}"#,
        r#"{"type":"cut"}"#,
    ];
    let mut seen_ok = 0;
    let mut seen_err = 0;
    let mut check = |line: &str| match decode_line(line, 9, &DecoderOptions::default()) {
        Ok(_) => seen_ok += 1,
        Err(error) => {
            assert_eq!(error.line(), Some(9));
            assert!(!error.code().is_empty());
            seen_err += 1;
        }
    };
    for line in valid {
        check(line);
        // Every prefix and every suffix that falls on a character boundary.
        for cut in 0..line.len() {
            if line.is_char_boundary(cut) {
                check(&line[..cut]);
                check(&line[cut..]);
            }
        }
        // Every single ASCII byte replaced by each of a few troublemakers.
        for (position, byte) in line.bytes().enumerate() {
            if !byte.is_ascii() {
                continue;
            }
            for replacement in ["\"", "{", "}", "[", "]", ":", ",", "\\", "0", " ", "\u{0}"] {
                let mut mangled = String::with_capacity(line.len());
                mangled.push_str(&line[..position]);
                mangled.push_str(replacement);
                mangled.push_str(&line[position + 1..]);
                check(&mangled);
            }
        }
    }
    assert!(seen_ok > 0 && seen_err > 0);
}

#[test]
fn commands_survive_a_trip_over_the_wire() {
    let commands = vec![
        AgentCommand::text("hello"),
        send(
            vec![
                Block::text("line one\nline two \u{2028} and \"quotes\""),
                Block::Image {
                    source: ImageSource::Base64 {
                        media_type: "image/jpeg".into(),
                        data: "/9j/4AAQ".into(),
                    },
                },
                Block::Image {
                    source: ImageSource::Url {
                        url: "http://127.0.0.1:8080/a.png".into(),
                    },
                },
                Block::Document {
                    media_type: "application/pdf".into(),
                    data: "JVBERi0=".into(),
                    name: Some("a.pdf".into()),
                },
            ],
            Delivery::LineUp,
        ),
        send(vec![Block::text("now")], Delivery::PunchIn),
        AgentCommand::Unsend { index: 7 },
        AgentCommand::Cut,
        AgentCommand::StopTurn,
        AgentCommand::RereadMemory,
        AgentCommand::Answer {
            id: "ask_9".into(),
            answer: Answer::Chose {
                value: "Option B".into(),
            },
        },
        AgentCommand::Answer {
            id: "ask_9".into(),
            answer: Answer::Dismissed,
        },
        AgentCommand::Bounce,
        AgentCommand::Shutdown,
        AgentCommand::ShutdownAfterTurn,
    ];
    // The reader's default must not matter: the writer always spells the delivery out.
    for default_delivery in [Delivery::LineUp, Delivery::PunchIn] {
        let options = DecoderOptions { default_delivery };
        for command in &commands {
            let message = InMessage::from_command(command).unwrap();
            let line = in_line(&message);
            assert!(!line.contains('\n'));
            assert_eq!(parse_in_line(&line, 1).unwrap(), Some(message.clone()));
            assert_eq!(
                decode_line(&line, 1, &options).unwrap().as_ref(),
                Some(command),
                "{line}"
            );
        }
    }
}

#[test]
fn commands_with_no_input_line_are_refused() {
    let tool_result = send(
        vec![Block::tool_result_text("c1", "forged", false)],
        Delivery::PunchIn,
    );
    let unavailable = AgentCommand::Answer {
        id: "ask_1".into(),
        answer: Answer::Unavailable,
    };
    for command in [tool_result, unavailable] {
        let error = InMessage::from_command(&command).unwrap_err();
        assert_eq!(error.code(), "unsendable");
        assert_eq!(error.line(), None);
    }
}

#[test]
fn typed_messages_have_the_documented_shape() {
    let message = InMessage::User {
        content: vec![InBlock::Text { text: "hi".into() }],
        delivery: Some(Delivery::PunchIn),
    };
    assert_eq!(
        in_line(&message),
        r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"hi"}]},"delivery":"punch_in"}"#
    );
    assert_eq!(
        in_line(&InMessage::text("hi")),
        r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"hi"}]}}"#
    );
    assert_eq!(in_line(&InMessage::Cut), r#"{"type":"cut"}"#);
    assert_eq!(
        in_line(&InMessage::Answer {
            id: "ask_1".into(),
            value: None
        }),
        r#"{"type":"answer","id":"ask_1","dismissed":true}"#
    );
    assert_eq!(message.type_name(), "user");
    for message in [
        InMessage::Cut,
        InMessage::StopTurn,
        InMessage::RereadMemory,
        InMessage::Bounce,
        InMessage::Shutdown,
        InMessage::ShutdownAfterTurn,
        InMessage::Unsend { index: 1 },
    ] {
        assert!(recode_line::IN_TYPES.contains(&message.type_name()));
    }
}

#[test]
fn a_whole_input_stream() {
    let input = [
        r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"first"}]}}"#,
        "",
        r#"{"type":"user","steer":true,"message":{"role":"user","content":"second"}}"#,
        r#"{"type":"user","message":{"role":"user","content":[]}}"#,
        "garbage",
        r#"{"type":"answer","id":"ask_1","value":"No"}"#,
        r#"{"type":"cut"}"#,
    ]
    .join("\n");
    let results: Vec<_> =
        CommandReader::new(Cursor::new(input), DecoderOptions::default()).collect();
    assert_eq!(results.len(), 6);
    assert_eq!(
        results[0],
        Ok(send(vec![Block::text("first")], Delivery::LineUp))
    );
    assert_eq!(
        results[1],
        Ok(send(vec![Block::text("second")], Delivery::PunchIn))
    );
    assert_eq!(results[2], Err(LineError::EmptyMessage { line: 4 }));
    assert!(matches!(
        results[3],
        Err(LineError::BadJson { line: 5, .. })
    ));
    assert!(matches!(results[4], Ok(AgentCommand::Answer { .. })));
    assert_eq!(results[5], Ok(AgentCommand::Cut));
}
