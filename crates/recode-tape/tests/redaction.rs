use recode_tape::redact::{finding_order, redact, scan};
use serde_json::{Value, json};

#[test]
fn frozen_korg_redaction_vectors_match_and_are_clean() {
    check(include_str!(
        "../../../native/tests/vectors/redaction/korg-redact-v1.json"
    ));
}

#[test]
fn a_value_that_names_a_place_is_no_secret_and_one_beside_it_still_is() {
    check(include_str!("recode-redact-v1.json"));
    // A shell joins the two; a second pass takes the rest with the marker.
    let joined = redact(&json!("DB_PASSWORD=\"${A}\"hunter2")).0;
    assert_eq!(joined, "DB_PASSWORD=[REDACTED:env_assignment]");
}

/// Every case gives its output and findings, and what comes out is clean and stays as it is.
fn check(vectors: &str) {
    let vectors: Value = serde_json::from_str(vectors).unwrap();
    for case in vectors["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let (result, mut findings) = redact(&case["input"]);
        let expected = if case["output"].is_null() {
            &case["input"]
        } else {
            &case["output"]
        };
        assert_eq!(&result, expected, "output for {name}");
        findings.sort_by(finding_order);
        let actual: Vec<_> = findings
            .iter()
            .map(|f| json!({"path":f.path,"rule":f.rule}))
            .collect();
        assert_eq!(
            Value::Array(actual),
            case["findings"],
            "findings for {name}"
        );
        assert!(
            scan(&result).is_empty(),
            "redacted output remains dirty for {name}"
        );
        assert_eq!(
            redact(&result).0,
            result,
            "redaction is not idempotent for {name}"
        );
    }
}
