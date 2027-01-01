//! Unit tests of the model contract.

use super::*;

#[test]
fn cache_writes_are_counted_once_and_partial_breakdowns_are_unknown() {
    let old: Usage = serde_json::from_str(r#"{"cache_write":5}"#).unwrap();
    let single = Usage {
        input: Some(2),
        output: Some(1),
        cache_read: Some(4),
        cache_write: Some(5),
        cache_creation: Some(CacheCreation {
            ephemeral_5m_input_tokens: 2,
            ephemeral_1h_input_tokens: 3,
        }),
        ..Usage::default()
    };
    let mut total = Usage::default();
    total.add(&single);
    total.add(&single);
    assert_eq!(total.context_tokens(), Some(22));
    assert_eq!(total.cache_creation.unwrap().ephemeral_1h_input_tokens, 6);
    let price = Price {
        input: 8000000,
        output: 40000000,
        cache_read: 200000,
        cache_write: 10000000,
    };
    assert_eq!(price.cost_with_hourly_rate(&total, 16000000), Some(249));
    total.add(&old);
    assert_eq!((total.cache_write, total.cache_creation), (Some(15), None));
    assert_eq!(
        CacheCreation {
            ephemeral_5m_input_tokens: u64::MAX,
            ephemeral_1h_input_tokens: 1
        }
        .total(),
        None
    );
}

#[test]
fn caps_saved_before_the_output_cap_flag_read_as_sending_the_cap() {
    let saved = r#"{"context_window":null,"max_output_tokens":8000,"vision":false,"tools":true,"efforts":[],"brisk":false}"#;
    let caps: ModelCaps = serde_json::from_str(saved).unwrap();
    assert!(!caps.ignores_output_cap && !caps.ignores_search_cap);
    assert!(!serde_json::to_string(&caps).unwrap().contains("ignores_"));
    let uncapped = ModelCaps {
        ignores_output_cap: true,
        ignores_search_cap: true,
        ..caps
    };
    let json = serde_json::to_string(&uncapped).unwrap();
    assert_eq!(serde_json::from_str::<ModelCaps>(&json).unwrap(), uncapped);
}

#[test]
fn model_ref_parses_and_keeps_inner_slashes() {
    let model = ModelRef::parse("openrouter/anthropic/claude-opus-5-5").unwrap();
    assert_eq!(model.connection, "openrouter");
    assert_eq!(model.model, "anthropic/claude-opus-5-5");
    assert_eq!(model.to_string(), "openrouter/anthropic/claude-opus-5-5");
    assert!(ModelRef::parse("no-slash").is_err());
    assert!(ModelRef::parse("/x").is_err());
    let json = serde_json::to_string(&model).unwrap();
    assert_eq!(json, "\"openrouter/anthropic/claude-opus-5-5\"");
    assert_eq!(serde_json::from_str::<ModelRef>(&json).unwrap(), model);
}

#[test]
fn only_failures_before_any_billed_work_cost_zero() {
    let unbilled = [
        LlmError::NoCredentials {
            connection: "c".into(),
            hint: String::new(),
        },
        LlmError::Auth {
            connection: "c".into(),
            status: 401,
        },
        LlmError::RateLimited {
            connection: "c".into(),
            retry_after_ms: None,
        },
        LlmError::Overloaded {
            connection: "c".into(),
            status: 529,
        },
        LlmError::InvalidRequest {
            status: 400,
            message: String::new(),
        },
        LlmError::UnknownModel {
            connection: "c".into(),
            model: "m".into(),
        },
        LlmError::Routing(String::new()),
        LlmError::NotConnected {
            connection: "c".into(),
            message: String::new(),
        },
    ];
    for error in &unbilled {
        assert_eq!(error.failure_cost_micro_usd(), Some(0), "{error:?}");
    }
    let ambiguous = [
        LlmError::ContextOverflow {
            message: String::new(),
        },
        LlmError::Server {
            status: 500,
            message: String::new(),
        },
        LlmError::Network {
            connection: "c".into(),
            message: String::new(),
        },
        LlmError::Timeout {
            connection: "c".into(),
            idle_ms: 1,
        },
        LlmError::Stream {
            message: String::new(),
        },
        LlmError::Incomplete,
        LlmError::Cancelled,
    ];
    for error in &ambiguous {
        assert_eq!(error.failure_cost_micro_usd(), None, "{error:?}");
    }
    // Retrying is a separate rule: a rejected request is not retried just because it was
    // not billed.
    assert!(
        !LlmError::InvalidRequest {
            status: 400,
            message: String::new()
        }
        .retryable()
    );
}

#[test]
fn usage_keeps_unknown_apart_from_zero() {
    let mut total = Usage::default();
    assert_eq!(total.context_tokens(), None);
    total.add(&Usage {
        input: Some(10),
        output: Some(5),
        ..Usage::default()
    });
    total.add(&Usage {
        input: Some(1),
        cache_read: Some(100),
        ..Usage::default()
    });
    assert_eq!(total.input, Some(11));
    assert_eq!(total.output, Some(5));
    assert_eq!(total.cache_read, Some(100));
    assert_eq!(total.cache_write, None);
    assert_eq!(total.context_tokens(), Some(111));
}

#[test]
fn counts_too_large_to_add_up_do_not_start_again_at_zero() {
    let huge = Usage {
        input: Some(u64::MAX),
        cache_read: Some(2),
        ..Usage::default()
    };
    assert_eq!(huge.context_tokens(), None);
    let mut total = huge;
    total.add(&huge);
    assert_eq!((total.input, total.cache_read), (Some(u64::MAX), Some(4)));
}

#[test]
fn price_is_unknown_when_usage_is_unknown() {
    let price = Price {
        input: 4_000_000,
        output: 20_000_000,
        cache_read: 200_000,
        cache_write: 5_000_000,
    };
    assert_eq!(price.cost_micro_usd(&Usage::default()), None);
    let usage = Usage {
        input: Some(1_000_000),
        output: Some(500_000),
        cache_read: Some(2_000_000),
        ..Usage::default()
    };
    // $4 + $10 + $0.40
    assert_eq!(price.cost_micro_usd(&usage), Some(14_400_000));
}

#[test]
fn only_pre_work_failures_are_retryable() {
    assert!(
        LlmError::RateLimited {
            connection: "a".into(),
            retry_after_ms: Some(10)
        }
        .retryable()
    );
    assert!(!LlmError::Incomplete.retryable());
    assert!(
        !LlmError::Timeout {
            connection: "a".into(),
            idle_ms: 1
        }
        .retryable()
    );
    assert_eq!(LlmError::Incomplete.code(), "outcome_unknown");
    // Both are a network error for whoever reads the code. Only one of them may have reached the provider.
    let (connection, message) = ("a".to_string(), "no route".to_string());
    let sent = LlmError::Network {
        connection: connection.clone(),
        message: message.clone(),
    };
    let unsent = LlmError::NotConnected {
        connection,
        message,
    };
    assert_eq!(
        (sent.code(), unsent.code()),
        ("network_error", "network_error")
    );
    assert!(!sent.retryable() && unsent.retryable());
}

#[test]
fn a_plan_refusal_has_its_own_code_and_is_never_retried() {
    let error = LlmError::Plan {
        connection: "chatgpt".into(),
        code: "subscription_sharing_usage_limit_exceeded".into(),
        message: "the plan's usage limit is reached".into(),
    };
    assert_eq!(error.code(), "plan_refused");
    assert!(!error.retryable());
    assert_eq!(error.to_string(), "the plan's usage limit is reached");
}

#[test]
fn stop_reason_serializes_with_a_reason_tag() {
    let stop = StopReason::Refusal {
        category: Some("cyber".into()),
        explanation: None,
    };
    let value = serde_json::to_value(&stop).unwrap();
    assert_eq!(value["reason"], "refusal");
    assert_eq!(value["category"], "cyber");
    assert_eq!(
        serde_json::to_value(StopReason::EndTurn).unwrap()["reason"],
        "end_turn"
    );
}
