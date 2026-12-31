//! How SQLite looks for what is asked again and again. A search through all steps for each helper or each call takes
//! minutes in a long conversation.

use super::*;
use crate::index::profile::HELPER_LABEL;
use crate::index::trail::{SAME_AFTER, SAME_BEFORE};
use crate::index::view::{FAILED_ITSELF, LAST_OF_ITS_OWN};
use crate::index::write::CALL_OF_TURN;

/// What SQLite says it does for `sql`.
fn plan(sql: &str) -> Vec<String> {
    let index = chat().empty();
    let mut read = index
        .db
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap();
    let nothing = vec![rusqlite::types::Null; read.parameter_count()];
    let steps = read.query_map(rusqlite::params_from_iter(nothing), |row| row.get(3));
    steps.unwrap().map(|step| step.unwrap()).collect()
}

#[test]
fn what_a_helper_was_started_for_is_found_at_once() {
    let plan = plan(HELPER_LABEL);
    assert_eq!(plan, ["SEARCH events USING INDEX events_of_helpers (by=?)"]);
}

/// Some models count their calls from one again in every reply, so many calls have the same id.
#[test]
fn a_call_is_looked_for_in_its_own_turn_only() {
    let plan = plan(&format!("SELECT id FROM events WHERE {CALL_OF_TURN}"));
    assert_eq!(
        plan,
        ["SEARCH events USING INDEX events_by_mark (mark=? AND turn=?)"]
    );
}

#[test]
fn the_last_of_many_calls_with_one_id_is_found_without_the_others() {
    let plan = plan(&format!("SELECT id FROM events e WHERE {LAST_OF_ITS_OWN}"));
    assert_eq!(plan, ["SEARCH e USING INDEX events_by_mark (mark=?)"]);
}

#[test]
fn the_next_failure_is_found_without_what_went_well() {
    let plan = plan(&format!(
        "SELECT id FROM events e WHERE e.id > ? AND {FAILED_ITSELF} ORDER BY e.id LIMIT 1"
    ));
    let looks = |step: &&String| step.starts_with("SEARCH") || step.starts_with("SCAN");
    let looks: Vec<&String> = plan.iter().filter(looks).collect();
    assert_eq!(looks.len(), 3, "{plan:?}");
    assert!(looks[0].contains("INDEX events_failed"), "{plan:?}");
    assert!(looks[1].contains("PRIMARY KEY"), "{plan:?}");
    assert!(looks[2].contains("INDEX events_failed"), "{plan:?}");
}

/// An agent can run the same tests hundreds of times. The nearest few are found without the others.
#[test]
fn the_same_call_is_looked_for_from_the_nearest_on() {
    for (sql, sign) in [(SAME_BEFORE, "<"), (SAME_AFTER, ">")] {
        let plan = plan(sql);
        let nearest =
            format!("SEARCH c USING COVERING INDEX calls_by_input (input=? AND rowid{sign}?)");
        assert!(plan.contains(&nearest), "{plan:?}");
        let has_to_sort = plan.iter().any(|step| step.contains("ORDER BY"));
        assert!(!has_to_sort, "{plan:?}");
    }
}
