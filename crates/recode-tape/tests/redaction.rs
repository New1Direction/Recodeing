use recode_tape::redact::{finding_order, redact, scan};
use serde_json::{Value, json};

#[test]
fn frozen_korg_redaction_vectors_match_and_are_clean() {
    let vectors: Value = serde_json::from_str(include_str!(
        "../../../native/tests/vectors/redaction/korg-redact-v1.json"
    ))
    .unwrap();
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
