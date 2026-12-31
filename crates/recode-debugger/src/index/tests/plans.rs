//! How SQLite looks for what is asked again and again. A search through all steps for each helper or each call takes
//! minutes in a long conversation.

use super::*;
use crate::index::profile::HELPER_LABEL;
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
