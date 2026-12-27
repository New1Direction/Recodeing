//! Which requests a run may still send, checked against the cases that Solo's budget is checked
//! against too (solo/tests/test_rules.cpp).

use recode_kernel::budget::{Budget, Limits, Refusal, Reply, Report};
use serde_json::Value;

const CASES: &str = include_str!("../../recode-tape/tests/recode-run-budget-v1.json");

/// What the shared cases call the answer to a request.
fn word(refusal: Refusal) -> &'static str {
    match refusal {
        Refusal::Requests { .. } => "requests",
        Refusal::SpendReached { .. } | Refusal::EstimateOverflow => "spend",
        Refusal::Unpriced => "unpriced",
        Refusal::SpendUnknown => "unknown",
        Refusal::Output | Refusal::Reservation => "a limit that no case sets",
    }
}

#[test]
fn the_budget_answers_as_the_shared_cases_say() {
    let doc: Value = serde_json::from_str(CASES).unwrap();
    assert_eq!(doc["policy"], "recode-run-budget@v1");
    for case in doc["cases"].as_array().unwrap() {
        let requests = case["requests"].as_u64().unwrap_or(1_000);
        let limits = Limits::new(u32::try_from(requests).unwrap(), 1)
            .and_then(|limits| limits.with_spend_ceiling(case["ceiling"].as_u64()))
            .unwrap();
        let mut budget = Budget::new(limits);
        for step in case["steps"].as_array().unwrap() {
            let place = format!("{}: {step}", case["name"]);
            if step.get("ceiling").is_some() {
                budget = budget
                    .with_spend_ceiling(step["ceiling"].as_u64())
                    .expect(&place);
                continue;
            }
            if step.get("done").is_some() {
                let reply = Reply::Completed(Report {
                    cost_micro_usd: step["done"].as_u64(),
                    ..Report::default()
                });
                budget = budget
                    .finish_estimated(reply, step["held"].as_u64())
                    .expect(&place);
                continue;
            }
            let answer = match budget.admit_estimated(step["ask"].as_u64()) {
                Ok((next, _)) => {
                    budget = next;
                    "ok"
                }
                Err(refusal) => word(refusal),
            };
            assert_eq!(answer, step["rust"], "{place}");
            assert!(
                step["rust"] == step["solo"] || case["why"].is_string(),
                "{place} says no reason"
            );
        }
    }
}
