//! Golden files: the exact lines the encoder writes for fixed event sequences.
//!
//! The files live in `tests/golden/`. To rewrite them after a deliberate change to the format run
//! `RECODE_LINE_BLESS=1 cargo test -p recode-line --test golden`, then read the diff.

mod common;

use common::Scenario;
use recode_line::EncoderOptions;
use std::path::PathBuf;

const PLAIN: EncoderOptions = EncoderOptions {
    thinking: false,
    partial_messages: false,
    inline_media: false,
};
const THINKING: EncoderOptions = EncoderOptions {
    thinking: true,
    partial_messages: false,
    inline_media: false,
};
const PARTIAL: EncoderOptions = EncoderOptions {
    thinking: false,
    partial_messages: true,
    inline_media: false,
};
const PARTIAL_THINKING: EncoderOptions = EncoderOptions {
    thinking: true,
    partial_messages: true,
    inline_media: false,
};

fn check(file: &str, scenario: &Scenario, options: EncoderOptions) {
    let mut actual = scenario.lines(options).join("\n");
    actual.push('\n');
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(file);
    if std::env::var_os("RECODE_LINE_BLESS").is_some() {
        std::fs::write(&path, &actual).expect("write golden file");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    if actual != expected {
        let mut report = format!("{file} differs from what the encoder writes now.\n");
        let (actual_lines, expected_lines): (Vec<&str>, Vec<&str>) =
            (actual.lines().collect(), expected.lines().collect());
        for index in 0..actual_lines.len().max(expected_lines.len()) {
            let (now, was) = (actual_lines.get(index), expected_lines.get(index));
            if now != was {
                report.push_str(&format!(
                    "first difference at line {}:\n  golden: {}\n  actual: {}\n",
                    index + 1,
                    was.unwrap_or(&"<no line>"),
                    now.unwrap_or(&"<no line>"),
                ));
                break;
            }
        }
        panic!("{report}");
    }
}

#[test]
fn plain_answer() {
    check("plain_answer.jsonl", &common::plain_answer(), PLAIN);
}

#[test]
fn two_parallel_tool_calls_and_their_results() {
    check("parallel_tools.jsonl", &common::parallel_tools(), PLAIN);
}

#[test]
fn failed_turn() {
    check("failed_turn.jsonl", &common::failed_turn(), PLAIN);
}

#[test]
fn cut() {
    check("cut.jsonl", &common::cut(), PLAIN);
}

#[test]
fn overdub_with_nested_messages() {
    check("overdub.jsonl", &common::overdub(), PLAIN);
}

#[test]
fn thinking_off() {
    check("thinking_off.jsonl", &common::thinking(), PLAIN);
}

#[test]
fn thinking_on() {
    check("thinking_on.jsonl", &common::thinking(), THINKING);
}

#[test]
fn partial_messages_off() {
    check("partial_off.jsonl", &common::streaming(), PLAIN);
}

#[test]
fn partial_messages_on() {
    check("partial_on.jsonl", &common::streaming(), PARTIAL);
}

#[test]
fn partial_messages_on_with_thinking() {
    check(
        "partial_on_thinking_on.jsonl",
        &common::streaming(),
        PARTIAL_THINKING,
    );
}

#[test]
fn extension_messages() {
    check("extensions.jsonl", &common::extensions(), PLAIN);
}

#[test]
fn failure_before_a_take_exists() {
    check("no_take.jsonl", &common::no_take(), PLAIN);
}

/// The switches change only what they say they change.
#[test]
fn switches_only_add_lines_or_blocks() {
    let scenario = common::streaming();
    let plain = scenario.lines(PLAIN);
    let partial = scenario.lines(PARTIAL);
    // Partial messages add `stream_event` lines and touch nothing else.
    let without_stream_events: Vec<&String> = partial
        .iter()
        .filter(|line| !line.starts_with(r#"{"type":"stream_event""#))
        .collect();
    assert_eq!(without_stream_events, plain.iter().collect::<Vec<_>>());
    assert!(partial.len() > plain.len());

    // Thinking adds blocks to assistant lines and adds no lines.
    let thinking = scenario.lines(THINKING);
    assert_eq!(thinking.len(), plain.len());
    assert!(
        !plain
            .iter()
            .any(|line| line.contains(r#""type":"thinking""#))
    );
    assert!(
        thinking
            .iter()
            .any(|line| line.contains(r#""type":"thinking""#))
    );

    // With thinking off, partial messages carry no reasoning either.
    assert!(!partial.iter().any(|line| line.contains("thinking_delta")));
    assert!(!partial.iter().any(|line| line.contains("Cargo.toml.\"")));
    let both = scenario.lines(PARTIAL_THINKING);
    assert!(both.iter().any(|line| line.contains("thinking_delta")));
}
