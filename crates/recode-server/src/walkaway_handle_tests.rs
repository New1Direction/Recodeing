use super::*;
use serde_json::json;

/// A run with a limit of $0.10 that has stopped at it.
pub(in super::super) fn stopped_after(spent: &serde_json::Value) -> WalkAwayRunHandle {
    let run = json!({
        "id": "wa-1", "project_root": "/p", "title": "t", "prompt": "p", "provider": "claude",
        "model": "m", "branch": "b", "worktree_path": "/p/w", "isolated_worktree": true,
        "state": "FUSE_BLOWN", "spend_cap_micro_usd": 100_000, "spent_micro_usd": spent,
        "in_flight_estimate_micro_usd": 0, "egress_profile": "offline",
        "egress_allowlist": [], "egress_allowed": 0, "egress_blocked": 0, "gate_blocked": 0,
        "archived": false, "created_ms": 1, "updated_ms": 2
    });
    hydrate_handle_from_stored(serde_json::from_value(run).unwrap(), &[])
}

#[test]
fn a_checkpoint_of_an_unknown_cost_does_not_say_zero() {
    for spent in [json!(null), json!(90_000)] {
        let checkpoint = stopped_after(&spent).build_checkpoint();
        let saved = serde_json::to_value(checkpoint).unwrap();
        assert_eq!(saved["spent_micro_usd"], spent);
    }
}

#[test]
fn a_run_in_its_last_cent_is_not_shown_as_stopped() {
    let run = stopped_after(&json!(0));
    let count = |cost| {
        let mut budget = run.budget.lock().unwrap();
        *budget = budget.record_spend(Some(cost));
    };
    let held = run.budget.lock().unwrap().admit_estimated(Some(10_000));
    *run.budget.lock().unwrap() = held.unwrap().0;

    count(95_000);
    let fuse = run.snapshot_fuse(None);
    assert!(!fuse.tripped, "{fuse:?}");
    assert_eq!(
        (fuse.spent_micro_usd, fuse.trip_reason),
        (Some(95_000), None)
    );

    count(5_000);
    let reason = run.snapshot_fuse(None).trip_reason;
    assert_eq!(reason.as_deref(), Some("spend_limit"));
}
