//! What a hook's answer means, on cases that Recodeing's second engine, Solo (`solo/`), is checked
//! against too, in `solo/tests/test_rules.cpp`. Where the two differ, the case holds both answers
//! and says why. No program is run.

use recode_core::config::Hook;
use recode_gate::hooks::{HookSet, TEXT_LIMIT, interpret};
use recode_gate::runner::OUTPUT_LIMIT;
use recode_gate::{HookEvent, RunError, RunOutput};
use serde_json::Value;

/// What the hook of a case did.
fn result_of(case: &Value) -> Result<RunOutput, RunError> {
    let text = |name: &str| case[name].as_str().unwrap_or_default();
    let program = "hook".to_string();
    match case["exit"].as_str() {
        Some("timeout") => Err(RunError::Timeout {
            program,
            timeout_ms: 1000,
        }),
        Some("spawn") => Err(RunError::Spawn {
            program,
            reason: "No such file or directory".to_string(),
        }),
        _ => Ok(RunOutput {
            stdout_cut: case["cut"] == true,
            ..RunOutput::new(
                case["exit"]
                    .as_i64()
                    .map(|code| i32::try_from(code).unwrap()),
                text("out"),
                text("err"),
            )
        }),
    }
}

#[test]
fn a_hook_is_understood_as_in_solo() {
    let cases: Value =
        serde_json::from_str(include_str!("../../recode-tape/tests/recode-hooks-v1.json")).unwrap();
    assert_eq!(cases["kept_bytes"], OUTPUT_LIMIT);
    assert_eq!(cases["kept_characters"], TEXT_LIMIT);
    let cases = cases["cases"].as_array().unwrap();
    assert!(cases.len() >= 40);
    let mut wrong = Vec::new();
    for case in cases {
        let (name, want) = (&case["name"], &case["rust"]);
        assert!(*want == case["solo"] || case["why"].is_string(), "{name}");
        let event = HookEvent::parse(case["event"].as_str().unwrap()).unwrap();
        let got = interpret(event, &result_of(case));
        let warning = got.warning.as_deref().unwrap_or_default();
        let part = want["warning"].as_str().unwrap_or_default();
        let right = got.block.as_deref() == want["block"].as_str()
            && got.context.as_deref() == want["context"].as_str()
            && got.updated_input.is_none()
            && warning.is_empty() == part.is_empty()
            && warning.contains(part);
        if !right {
            wrong.push(format!("{name}: {want}, not {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// `Hook` from recode_core::config.
#[test]
fn a_hook_is_read_as_in_solo() {
    let cases: Value =
        serde_json::from_str(include_str!("../../recode-tape/tests/recode-hooks-v1.json")).unwrap();
    let cases = cases["written"].as_array().unwrap();
    assert!(cases.len() >= 14);
    for case in cases {
        let (name, want) = (&case["name"], &case["rust"]);
        assert!(*want == case["solo"] || case["why"].is_string(), "{name}");
        let hook = Hook {
            event: case["event"].as_str().unwrap().to_string(),
            matcher: case["matcher"].as_str().map(str::to_string),
            command: case["command"].as_str().unwrap().to_string(),
            timeout_ms: case["limit_s"].as_u64().unwrap_or(30) * 1000,
        };
        match (HookSet::new(&[hook]), want["refused"].as_str()) {
            (Err(error), Some(part)) => {
                assert!(error.to_string().contains(part), "{name}: {error}")
            }
            (Ok(set), None) => {
                let event = HookEvent::parse(case["event"].as_str().unwrap()).unwrap();
                let runs = set.count(event, Some("write_file")) == 1;
                assert_eq!(Some(runs), want["runs"].as_bool(), "{name}");
            }
            (Err(error), None) => panic!("{name}: {error}"),
            (Ok(_), Some(_)) => panic!("{name}: it was taken"),
        }
    }
}
