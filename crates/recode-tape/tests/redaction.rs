use recode_tape::redact::{finding_order, is_clean_str, redact, redact_strict, scan};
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

#[test]
fn the_strict_look_takes_what_its_cases_say_and_every_secret_of_the_others() {
    let vectors: Value = serde_json::from_str(include_str!("recode-redact-v1.json")).unwrap();
    let cases = |list: &str| vectors[list].as_array().unwrap().clone();
    for case in cases("strict_cases") {
        let input = case["input"].as_str().unwrap();
        let expected = case["output"].as_str().unwrap_or(input);
        let output = redact_strict(input);
        assert_eq!(output, expected, "{}", case["name"]);
        assert_eq!(redact_strict(&output), output, "{}", case["name"]);
        assert!(is_clean_str(&output), "{}", case["name"]);
    }
    for case in cases("cases") {
        let input = case["input"].as_str().unwrap();
        let has_secret = input.contains("hunter2") && !case["output"].is_null();
        // What the plain look leaves in place on purpose, such as the default beside a reference, may stay here too.
        let stays = case["output"].as_str().unwrap_or(input).contains("hunter2");
        if has_secret && !stays {
            assert!(
                !redact_strict(input).contains("hunter2"),
                "{}",
                case["name"]
            );
        }
    }
}

#[test]
fn the_strict_look_takes_a_time_that_grows_with_the_text_and_not_with_its_square() {
    // A word that is all names once took seven seconds at 30 kB. This is eight times as long and takes a few
    // hundredths of a second, so the limit holds on a busy machine too.
    let started = std::time::Instant::now();
    for part in [
        "token=",
        "token: \"",
        "token: a ",
        "https://a:",
        "-----BEGIN ",
        "Bearer ",
    ] {
        assert!(redact_strict(&part.repeat(240_000 / part.len())).len() < 1_000_000);
    }
    assert!(started.elapsed().as_secs() < 20);
}

#[test]
fn what_only_the_strict_look_takes_does_not_stop_a_saved_conversation() {
    // A conversation is refused as a whole if `is_clean` does not hold for all that was said in it.
    let vectors: Value = serde_json::from_str(include_str!("recode-redact-v1.json")).unwrap();
    for name in ["a key of another service 1", "a value beside a name 1"] {
        let cases = vectors["strict_cases"].as_array().unwrap();
        let case = cases.iter().find(|case| case["name"] == name).unwrap();
        assert!(is_clean_str(case["input"].as_str().unwrap()), "{name}");
    }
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
