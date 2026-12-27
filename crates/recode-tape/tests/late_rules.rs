//! A process of its own, because the rules are compiled once per process.

use recode_tape::redact::{compiled_rules, redact_string, scan};
use serde_json::json;

#[test]
fn only_the_rules_that_match_are_compiled() {
    assert_eq!(compiled_rules(), 0);
    let clean = json!({"text": "Please fix the failing test in src/main.rs", "n": 3, "ok": [true]});
    assert!(scan(&clean).is_empty());
    assert_eq!(redact_string("say done").0, "say done");
    assert_eq!(compiled_rules(), 0, "clean text needs no single rule");

    let (text, fired) = redact_string("url https://ada:hunter2@example.invalid/");
    assert_eq!(
        text,
        "url https://[REDACTED:url_credentials]@example.invalid/"
    );
    assert_eq!(fired, ["url_credentials"]);
    assert_eq!(compiled_rules(), 1);
}
