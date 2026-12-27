//! What the `--stream-json` lines say that a run costs, with a scripted model that has a price.

use serde_json::{Value, json};

#[path = "common/project.rs"]
mod project;

use project::{OPEN, Project, said};

/// Its name is in no list of prices, so the script's own price holds.
const MODEL: [&str; 2] = ["--model", "offline"];

/// The lines of a run of this script, which must end well.
fn lines_of(project: &Project, script: &Value, more: &[&str]) -> Vec<Value> {
    let file = project.home().join("priced.json");
    std::fs::write(&file, script.to_string()).unwrap();
    let mock = ["--mock", file.to_str().unwrap()];
    let args = [
        &OPEN[..],
        &mock,
        &MODEL,
        &["--stream-json"],
        more,
        &["-x", "go"],
    ]
    .concat();
    let output = project.recode(&args).output().unwrap();
    assert!(output.status.success(), "{}", said(&output));
    let lines = String::from_utf8(output.stdout).unwrap();
    lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// What the model can do and what it costs, in micro-dollars for a million tokens.
fn caps(input: u64, output: u64) -> Value {
    json!({"vision": false, "tools": true, "efforts": [], "brisk": false,
           "price": {"input": input, "output": output, "cache_read": 0, "cache_write": 0}})
}

/// A run of two requests, the first of which costs 200 micro-dollars.
fn run(project: &Project, second_usage: Value, more: &[&str]) -> Vec<Value> {
    let known = json!({"input": 100, "output": 100});
    let script = json!({
        "format": "recode-mock@v1",
        "caps": caps(0, 2_000_000),
        "steps": [
            {"tool_calls": [{"name": "list_files", "input": {}}], "usage": known},
            {"text": "Done.", "usage": second_usage}
        ]
    });
    lines_of(project, &script, more)
}

/// The cost in each meter line and in the last line, in micro-dollars.
fn costs(lines: &[Value]) -> (Vec<Option<u64>>, Option<u64>) {
    let cost = |line: &Value| line["total_cost_micro_usd"].as_u64();
    let meters = lines.iter().filter(|line| line["subtype"] == "meter");
    let last = lines.last().unwrap();
    assert_eq!(last["type"], "result", "{last}");
    (meters.map(cost).collect(), cost(last))
}

#[test]
fn every_meter_line_and_the_result_say_what_the_run_has_cost() {
    let lines = run(&Project::new(), json!({"input": 100, "output": 50}), &[]);

    assert_eq!(costs(&lines), (vec![Some(200), Some(300)], Some(300)));
    assert_eq!(lines.last().unwrap()["total_cost_usd"], 0.0003);
}

#[test]
fn a_request_of_unknown_cost_makes_the_cost_unknown() {
    let lines = run(&Project::new(), json!({"input": 100}), &[]);

    assert_eq!(costs(&lines), (vec![Some(200), None], None));
}

#[test]
fn a_resumed_conversation_says_what_all_of_it_has_cost() {
    let project = Project::new();
    let usage = json!({"input": 100, "output": 100});
    let first = run(&project, usage.clone(), &[]);
    let id = first[0]["session_id"].as_str().unwrap().to_owned();

    let second = run(&project, usage, &["--resume", &id]);

    assert_eq!(costs(&first).1, Some(400));
    assert_eq!(costs(&second), (vec![Some(600), Some(800)], Some(800)));
    // Only the cost of the earlier requests is written down with the conversation.
    assert_eq!(second.last().unwrap()["usage"], Value::Null);

    let printed = project.recode(&["capabilities"]).output().unwrap().stdout;
    let printed: Value = serde_json::from_slice(&printed).unwrap();
    let output = &printed["json_output"];
    assert_eq!(output["cost"], "from_known_prices_or_null");
    assert_eq!(output["resumed_cost"], "whole_take");
    assert_eq!(output["resumed_lifetime_usage"], "unknown");
}

#[test]
fn a_resumed_conversation_with_an_unknown_cost_stays_unknown() {
    let project = Project::new();
    let first = run(&project, json!({"input": 100}), &[]);
    let id = first[0]["session_id"].as_str().unwrap().to_owned();

    let second = run(
        &project,
        json!({"input": 100, "output": 100}),
        &["--resume", &id],
    );

    assert_eq!(costs(&second), (vec![None, None], None));
}

/// Two requests of the main model and two of its helper, 12 micro-dollars each.
#[test]
fn delegated_requests_are_included_in_fresh_run_usage() {
    let shipped = include_str!("../../../examples/mock-delegate.json");
    let mut script: Value = serde_json::from_str(shipped).unwrap();
    for step in script["steps"].as_array_mut().unwrap() {
        step["usage"] = json!({"input": 10, "output": 1});
    }
    script["caps"] = caps(1_000_000, 2_000_000);
    let project = Project::new();
    project.write("public.txt", "example\n");
    let limits = ["--no-save", "--delegate-readonly", "--max-requests", "8"];

    let lines = lines_of(&project, &script, &limits);

    let usage = &lines.last().unwrap()["usage"];
    assert_eq!([&usage["input_tokens"], &usage["output_tokens"]], [40, 4]);
    assert_eq!(costs(&lines).1, Some(48));
}
