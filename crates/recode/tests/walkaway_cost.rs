//! What a Walk Away run costs, and its limit. The agents are shell scripts that say what the real ones
//! say of their cost.
#![cfg(unix)]

#[path = "common/walkaway.rs"]
mod walkaway;

use serde_json::{Value, json};
use std::time::{Duration, Instant};
use walkaway::Race;

/// Run `agent`, which is this script, with a limit of `cap` dollars until it is in `state`.
async fn run(agent: &str, model: &str, script: &str, cap: f64, state: &str) -> (Race, Value) {
    let race = Race::with("0", &[(agent, script)]).await;
    let ask = json!({"prompt": "Set the answer", "provider": agent, "model": model, "spend_cap_usd": cap});
    let id = race.call("launch", Some(ask)).await["runs"][0]["id"].clone();
    let run = race.wait(id.as_str().unwrap(), state).await;
    (race, run)
}

fn spent(run: &Value) -> &Value {
    &run["fuse"]["spent_micro_usd"]
}

#[tokio::test]
async fn claude_is_given_the_limit_and_its_total_is_counted_once() {
    let script = r#"echo "$@" > "$HOME/given"
echo '{"type":"assistant","message":{"content":[]}}'
echo '{"type":"result","subtype":"success","total_cost_usd":0.5}'"#;
    let (race, run) = run("claude", "a", script, 2.5, "COMPLETED").await;
    assert_eq!(*spent(&run), 500_000, "{:#}", run["fuse"]);
    let given = std::fs::read_to_string(race.home.path().join("given")).unwrap();
    assert!(given.contains("--max-budget-usd 2.500000"), "{given}");
}

#[tokio::test]
async fn a_total_that_grows_is_not_added_up() {
    let script = r#"echo "$@" > "$HOME/given"
for total in 0.1 0.25 0.25; do echo "{\"type\":\"system\",\"subtype\":\"meter\",\"total_cost_usd\":$total}"; done
echo '{"type":"result","subtype":"success","total_cost_usd":0.25}'"#;
    let (race, run) = run("recode", "a", script, 2.5, "COMPLETED").await;
    assert_eq!(*spent(&run), 250_000, "{:#}", run["fuse"]);
    let given = std::fs::read_to_string(race.home.path().join("given")).unwrap();
    assert!(given.contains("--max-cost 2.500000"), "{given}");
}

#[tokio::test]
async fn steps_are_added_up_and_the_run_is_stopped_at_the_limit() {
    let step =
        r#"echo '{"type":"step_finish","part":{"type":"step-finish","cost":0.2,"tokens":{}}}'"#;
    let (_race, done) = run(
        "opencode",
        "a",
        &format!("{step}; {step}"),
        1.0,
        "COMPLETED",
    )
    .await;
    assert_eq!(*spent(&done), 400_000, "{:#}", done["fuse"]);

    // It makes no difference whether the agent ends by itself before it is stopped.
    for rest in [format!("; sleep 30; {step}"), String::new()] {
        let script = format!("{step}; {step}{rest}");
        let (_race, stopped) = run("opencode", "a", &script, 0.3, "FUSE_BLOWN").await;
        assert_eq!(*spent(&stopped), 400_000, "{:#}", stopped["fuse"]);
        assert_eq!(stopped["fuse"]["trip_reason"], "spend_limit");
    }
}

#[tokio::test]
async fn tokens_are_priced_and_what_has_no_price_is_unknown() {
    // A million new tokens in, a million that were cached, and a million out.
    let usage = r#"echo '{"type":"turn.completed","usage":{"input_tokens":2000000,"cached_input_tokens":1000000,"output_tokens":1000000}}'"#;
    let (_race, priced) = run("codex", "gpt-6-astra", usage, 200.0, "COMPLETED").await;
    // The table's prices are for each of these: $10, $1 and $50.
    assert_eq!(*spent(&priced), 61_000_000, "{:#}", priced["fuse"]);

    for (model, script) in [("a-model-nobody-knows", usage), ("gpt-6-astra", "true")] {
        let (_race, run) = run("codex", model, script, 200.0, "COMPLETED").await;
        assert_eq!(*spent(&run), Value::Null, "{model}: {:#}", run["fuse"]);
    }
}

#[tokio::test]
async fn a_run_that_failed_did_not_cost_nothing() {
    let (_race, failed) = run("claude", "a", "exit 3", 5.0, "FAILED").await;
    assert_eq!(*spent(&failed), Value::Null, "{:#}", failed["fuse"]);
}

#[tokio::test]
async fn an_agent_that_says_nothing_is_stopped_with_all_it_started() {
    // The process that is watched is one that the agent started.
    let script = "sleep 60 & echo $! > \"$HOME/pid\"; wait";
    let (race, running) = run("claude", "a", script, 5.0, "RUNNING").await;
    let file = race.home.path().join("pid");
    let pid = loop {
        match std::fs::read_to_string(&file) {
            Ok(pid) if pid.ends_with('\n') => break pid.trim().to_string(),
            _ => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    };
    // A process that has ended and was not looked after yet is a zombie.
    let runs = || {
        let ps = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid])
            .output();
        let stat = String::from_utf8(ps.unwrap().stdout).unwrap();
        !stat.trim().is_empty() && !stat.starts_with('Z')
    };
    assert!(runs());
    race.stop(running["id"].as_str().unwrap()).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while runs() {
        assert!(Instant::now() < deadline, "it still runs");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
