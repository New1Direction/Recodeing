//! The worker of a member never gets more than the level allows at the time it starts, however long it waited.

use super::stop_tests::{Swarm, until};
use serde_json::json;
use std::fs;

/// Asks `builder` for a turn at the level `asked_with`, and lets it start at the level `then`. Returns the gate that
/// its worker got, and what the member's card says.
async fn turn_that_waited(asked_with: &str, then: &str) -> (String, Option<String>) {
    let swarm = Swarm::new();
    let choose = |level: &str| {
        let mut chosen = swarm.state.permission_state.lock().unwrap();
        chosen.gate_mode = level.to_owned();
    };
    choose(asked_with);
    let other = swarm.state.agent_run_semaphore.acquire().await.unwrap();
    let post = json!({ "action": "post", "author": "user", "body": "@builder go on" });
    swarm.action(post).await;
    choose(then);
    drop(other);
    until("the worker starts", || !swarm.started().is_empty()).await;

    let asked = fs::read_to_string(swarm.temp.path().join("asked")).unwrap();
    let mut words = asked
        .split_whitespace()
        .skip_while(|word| *word != "--gate");
    let gate = words.nth(1).unwrap().to_owned();
    let mut note = None;
    swarm.change_member(|builder| note = builder.access_note.clone());
    (gate, note)
}

#[tokio::test]
async fn a_member_that_waited_gets_no_more_than_it_was_asked_for_with() {
    assert_eq!(
        turn_that_waited("ask", "free").await,
        ("workspace".into(), None)
    );
}

#[tokio::test]
async fn a_member_that_waited_starts_with_the_stricter_level_and_says_so() {
    let (gate, note) = turn_that_waited("free", "ask").await;
    assert_eq!(gate, "workspace");
    let note = note.expect("the card says it");
    assert!(
        note.contains("Full access") && note.contains("Ask first"),
        "{note}"
    );
}
