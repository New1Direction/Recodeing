//! Models with a price, and budgets that count it.

use recode_agent::budget::{RunBudget, RunLimits};
use recode_llm::{MockProvider, MockScript, MockStep};
use std::sync::Arc;

/// A mock whose every model charges nothing for input and two micro-dollars per output token, so
/// a request's worst case is twice its output cap: 200 under [`ceiling`].
pub fn priced(steps: Vec<MockStep>) -> Arc<MockProvider> {
    let mut script = MockScript::new().with_caps(recode_core::ModelCaps {
        price: Some(recode_core::model::Price {
            input: 0,
            output: 2_000_000,
            cache_read: 0,
            cache_write: 0,
        }),
        ..recode_core::ModelCaps::default()
    });
    script.steps = steps;
    Arc::new(MockProvider::new("mock", script))
}

/// 100 tokens in and 100 out: 200 micro-dollars on the priced mock, its worst case.
pub fn costs_200(step: MockStep) -> MockStep {
    step.with_usage(recode_core::Usage {
        input: Some(100),
        output: Some(100),
        ..recode_core::Usage::default()
    })
}

pub fn ceiling(limit: u64) -> Arc<RunBudget> {
    up_to(Some(limit))
}

/// A budget with this ceiling, or without one.
pub fn up_to(limit: Option<u64>) -> Arc<RunBudget> {
    Arc::new(
        RunBudget::new(RunLimits {
            max_requests: 10,
            output_per_request: 100,
            max_requested_output: None,
        })
        .unwrap()
        .with_spend_limit(limit)
        .unwrap(),
    )
}
