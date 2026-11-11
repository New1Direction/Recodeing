//! The specification and the code must agree: every example line in `spec/recode-line-v1.md` is
//! read with the crate's own types, and every name the code can write is in the document.

use recode_core::Coded;
use recode_line::{
    CONFIGURATION_CODES, DecoderOptions, IN_TYPES, LineError, MAX_TURNS_CODES, MCP_STATUSES,
    OUT_TYPES, PROTOCOL, Parsed, ResultSubtype, SYSTEM_SUBTYPES, decode_line, parse_out_line,
    to_line,
};
use serde_json::Value;
use std::collections::BTreeSet;

fn spec() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec/recode-line-v1.md");
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("cannot read {path}: {error}"))
}

/// The lines inside ```json fences, each with whether it sits under the `## Input` heading.
fn examples(text: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let mut input_section = false;
    let mut in_fence = false;
    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            input_section = heading.trim() == "Input";
        }
        if line.starts_with("```") {
            in_fence = !in_fence && line.trim() == "```json";
            continue;
        }
        if in_fence && !line.trim().is_empty() {
            out.push((input_section, line.to_string()));
        }
    }
    out
}

#[test]
fn output_examples_read_back_without_losing_a_field() {
    let text = spec();
    let mut seen_types = BTreeSet::new();
    let mut seen_subtypes = BTreeSet::new();
    let mut count = 0;
    for (is_input, line) in examples(&text) {
        if is_input {
            continue;
        }
        count += 1;
        let message = match parse_out_line(&line, count) {
            Ok(Parsed::Known(message)) => message,
            other => panic!("example does not read as a known message: {other:?}\n{line}"),
        };
        // A misspelt or missing field would be dropped or filled in on the way through.
        let original: Value = serde_json::from_str(&line).unwrap();
        let rewritten: Value = serde_json::from_str(&to_line(&message).unwrap()).unwrap();
        assert_eq!(
            rewritten, original,
            "example changes when rewritten:\n{line}"
        );
        seen_types.insert(original["type"].as_str().unwrap().to_string());
        if original["type"] == "system" {
            seen_subtypes.insert(original["subtype"].as_str().unwrap().to_string());
        }
        if original["type"] == "result" {
            let subtype: ResultSubtype =
                serde_json::from_value(original["subtype"].clone()).unwrap();
            assert!(!matches!(subtype, ResultSubtype::Other(_)), "{line}");
        }
    }
    assert!(count >= 30, "only {count} output examples found");
    for kind in OUT_TYPES {
        assert!(seen_types.contains(kind), "no example of `{kind}`");
    }
    for subtype in SYSTEM_SUBTYPES {
        assert!(
            seen_subtypes.contains(subtype),
            "no example of system/{subtype}"
        );
    }
}

#[test]
fn input_examples_decode() {
    let text = spec();
    let mut seen = BTreeSet::new();
    for (is_input, line) in examples(&text) {
        if !is_input {
            continue;
        }
        match decode_line(&line, 1, &DecoderOptions::default()) {
            Ok(Some(_)) => {}
            other => panic!("input example does not decode: {other:?}\n{line}"),
        }
        let value: Value = serde_json::from_str(&line).unwrap();
        seen.insert(value["type"].as_str().unwrap().to_string());
    }
    for kind in IN_TYPES {
        assert!(seen.contains(kind), "no input example of `{kind}`");
    }
}

#[test]
fn every_name_the_code_writes_is_documented() {
    let text = spec();
    let documented = |name: &str| text.contains(&format!("`{name}`"));
    assert!(text.starts_with(&format!("# {PROTOCOL}\n")));
    for name in OUT_TYPES
        .iter()
        .chain(&SYSTEM_SUBTYPES)
        .chain(&IN_TYPES)
        .chain(&MCP_STATUSES)
        .chain(&CONFIGURATION_CODES)
        .chain(&MAX_TURNS_CODES)
    {
        assert!(documented(name), "`{name}` is not in the specification");
    }
    for subtype in [
        ResultSubtype::Success,
        ResultSubtype::ErrorDuringExecution,
        ResultSubtype::ErrorMaxTurns,
        ResultSubtype::ErrorCancelled,
        ResultSubtype::ErrorMaxTokens,
        ResultSubtype::ErrorRefusal,
        ResultSubtype::ErrorConfiguration,
    ] {
        assert!(documented(subtype.as_str()), "{subtype:?}");
        // The exit code table and the code must say the same thing.
        let row = text
            .lines()
            .find(|line| line.starts_with(&format!("| `{}` | ", subtype.as_str())))
            .unwrap_or_else(|| panic!("no table row for {subtype:?}"));
        assert!(
            row.starts_with(&format!(
                "| `{}` | {} |",
                subtype.as_str(),
                subtype.exit_code()
            )),
            "{row}"
        );
    }
    // Codes a driver can meet in an `input_error` line.
    let input_errors = [
        LineError::BadJson {
            line: 1,
            message: String::new(),
        },
        LineError::NotAnObject {
            line: 1,
            found: "null",
        },
        LineError::MissingField {
            line: 1,
            field: String::new(),
        },
        LineError::BadField {
            line: 1,
            field: String::new(),
            problem: String::new(),
        },
        LineError::UnknownType {
            line: 1,
            found: String::new(),
        },
        LineError::UnknownBlock {
            line: 1,
            index: 0,
            found: String::new(),
        },
        LineError::EmptyMessage { line: 1 },
        LineError::LineTooLong { line: 1, limit: 1 },
        LineError::BadUtf8 { line: 1 },
    ];
    for error in input_errors {
        assert!(documented(error.code()), "{}", error.code());
    }
    for code in ["turn_incomplete", "cancelled", "max_tokens", "refusal"] {
        assert!(documented(code), "{code}");
    }
    for section in [
        "## Ordering",
        "## Exit codes",
        "## Stability",
        "## Limits",
        "## Input",
    ] {
        assert!(text.contains(&format!("\n{section}\n")), "{section}");
    }
}
