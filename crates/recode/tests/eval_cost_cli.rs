//! What `recode --eval` says that it cost, with a scripted model that has a price.

use serde_json::{Value, json};
use std::path::Path;

#[path = "common/project.rs"]
mod project;

use project::{Project, said};

/// The example evaluation, in which every request costs 200 micro-dollars. The model's name is not in
/// Recodeing's price table, so the script's own price holds. Without its usage the last one costs an
/// unknown sum.
fn evaluation(last_is_known: bool) -> String {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-eval.json");
    let mut script: Value =
        serde_json::from_str(&std::fs::read_to_string(example).unwrap()).unwrap();
    script["caps"] = json!({
        "vision": false, "tools": true, "efforts": [], "brisk": false,
        "price": {"input": 0, "output": 2_000_000, "cache_read": 0, "cache_write": 0}
    });
    let steps = script["steps"].as_array_mut().unwrap();
    assert_eq!(steps.len(), 21);
    for step in steps.iter_mut().take(if last_is_known { 21 } else { 20 }) {
        step["usage"] = json!({"input": 100, "output": 100});
    }
    let project = Project::new();
    let file = project.home().join("evaluation.json");
    std::fs::write(&file, script.to_string()).unwrap();
    let file = file.to_str().unwrap();
    let output = project
        .recode(&["--eval", "--mock", file, "--model", "offline"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", said(&output));
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn the_report_ends_with_what_the_attempts_cost() {
    let report = evaluation(true);
    assert!(report.contains("; cost $0.0012\n"), "{report}");
    assert!(report.contains("; cost $0.0030\n"), "{report}");
    assert!(report.ends_with(" Cost: $0.0042.\n"), "{report}");
}

#[test]
fn an_unknown_part_makes_the_sum_a_lower_bound() {
    let report = evaluation(false);
    assert!(report.contains("; cost $0.0012\n"), "{report}");
    assert!(report.contains("; cost at least $0.0020\n"), "{report}");
    assert!(report.ends_with(" Cost: at least $0.0032.\n"), "{report}");
}
