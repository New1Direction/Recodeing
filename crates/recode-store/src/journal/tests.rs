use super::*;

#[test]
fn effects_use_the_core_wire_names() {
    for effect in [
        Effect::ReadOnly,
        Effect::IdempotentEffect,
        Effect::NonIdempotentEffect,
    ] {
        let text = effect_text(effect).unwrap();
        assert_eq!(parse_effect(&text).unwrap(), effect);
    }
    assert_eq!(effect_text(Effect::ReadOnly).unwrap(), "read_only");
    assert!(parse_effect("sometimes").is_err());
}

#[test]
fn stop_reasons_round_trip_as_json() {
    let stop = StopReason::Refusal {
        category: Some("cyber".into()),
        explanation: None,
    };
    let text = stop_text(&stop).unwrap();
    assert_eq!(parse_stop(Some(text)).unwrap(), Some(stop));
    assert_eq!(parse_stop(None).unwrap(), None);
    assert!(parse_stop(Some("not json".into())).is_err());
}

#[test]
fn a_failure_costs_nothing_only_when_the_provider_did_no_work() {
    let limited = ModelCallFailure::from_error(&LlmError::RateLimited {
        connection: "a".into(),
        retry_after_ms: None,
    });
    assert_eq!(limited.code, "rate_limited");
    assert!(limited.retryable);
    assert_eq!(limited.cost_micro_usd, Some(0));

    let cut_short = ModelCallFailure::from_error(&LlmError::Incomplete);
    assert_eq!(cut_short.code, "outcome_unknown");
    assert_eq!(cut_short.cost_micro_usd, None);
}
