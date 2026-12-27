//! Applying a plan once, and what the journal says about an attempt that stopped.

use super::Fixture;
use crate::swarm::handoff::applying::apply_inner;
use crate::swarm::handoff::{
    ApplyRequirements, CheckState, HandoffError, JOURNAL_NAME, apply, inspect,
};
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;

#[test]
fn review_then_apply_updates_existing_and_creates_new_files() {
    let f = Fixture::new(Some(true));
    f.put("base", "file.c", "old\n");
    f.put("work", "file.c", "new\n");
    f.put("project", "file.c", "old\n");
    fs::set_permissions(f.project.join("file.c"), Permissions::from_mode(0o640)).unwrap();
    f.put("work", "new/empty.txt", "");
    f.put("work", "new/code.c", "int x;\n");
    f.put("project", "unrelated", "keep\n");
    let plan = f.plan().unwrap();
    assert_eq!(plan.check(), CheckState::Passed);
    let handoff = serde_json::to_value(plan.handoff()).unwrap();
    assert_eq!(handoff["check"]["status"], "passed");
    assert!(handoff["check"]["matches_current_proposal"].is_null());
    assert_eq!(plan.changes().len(), 3);
    assert!(plan.diff().contains("-old\n+new"));
    assert!(plan.diff().contains("empty file created"));
    let id = plan.id().to_owned();
    assert_eq!(apply(plan, &id).unwrap(), 3);
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "new\n"
    );
    assert_eq!(
        fs::read_to_string(f.project.join("new/code.c")).unwrap(),
        "int x;\n"
    );
    assert!(f.project.join("new/empty.txt").exists());
    assert_eq!(
        fs::read_to_string(f.project.join("unrelated")).unwrap(),
        "keep\n"
    );
    assert_eq!(
        fs::metadata(f.project.join("file.c"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
    let state = inspect(&f.workspace).unwrap().unwrap();
    assert!(state.complete && state.active.is_none() && !state.incomplete_tail);
    assert_eq!(state.plan_id.as_deref(), Some(id.as_str()));
    assert_eq!(state.applied, vec!["file.c", "new/code.c", "new/empty.txt"]);
}

#[test]
fn all_targets_are_rechecked_before_the_first_write() {
    let f = Fixture::new(None);
    for name in ["a", "z"] {
        f.put("base", name, "old\n");
        f.put("work", name, "new\n");
        f.put("project", name, "old\n");
    }
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    f.put("project", "z", "someone else's edit\n");
    assert!(matches!(
        apply(plan, &id),
        Err(HandoffError::Conflict { .. })
    ));
    assert_eq!(fs::read_to_string(f.project.join("a")).unwrap(), "old\n");
    assert_eq!(
        fs::read_to_string(f.project.join("z")).unwrap(),
        "someone else's edit\n"
    );
    assert!(inspect(&f.workspace).unwrap().is_none());
}

#[test]
fn changed_proposal_requires_a_new_review_id() {
    let f = Fixture::new(None);
    f.put("base", "file", "old");
    f.put("work", "file", "first");
    f.put("project", "file", "old");
    let previous = f.plan().unwrap().id().to_owned();
    f.put("work", "file", "second");
    let current = f.plan().unwrap();
    assert_ne!(previous, current.id());
    assert!(matches!(
        apply(current, &previous),
        Err(HandoffError::PlanChanged)
    ));
    assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
    assert!(inspect(&f.workspace).unwrap().is_none());
}

#[test]
fn interrupted_write_is_recorded_and_cannot_be_replayed() {
    let f = Fixture::new(None);
    for name in ["a", "b"] {
        f.put("base", name, "old");
        f.put("work", name, "new");
        f.put("project", name, "old");
    }
    let first = f.plan().unwrap();
    let second = f.plan().unwrap();
    let id = first.id().to_owned();
    assert!(matches!(
        apply_inner(first, &id, ApplyRequirements::default(), None, |_| Err(
            "simulated interruption".into()
        )),
        Err(HandoffError::Interrupted { .. })
    ));
    let state = inspect(&f.workspace).unwrap().unwrap();
    assert_eq!(state.active.as_deref(), Some("a"));
    assert!(!state.complete);
    assert!(state.applied.is_empty());
    assert_eq!(fs::read_to_string(f.project.join("a")).unwrap(), "new");
    assert_eq!(fs::read_to_string(f.project.join("b")).unwrap(), "old");
    assert!(matches!(
        apply(second, &id),
        Err(HandoffError::AlreadyAttempted)
    ));
}

#[test]
fn competing_application_attempts_cannot_both_start() {
    use std::sync::{Arc, Barrier};
    let f = Fixture::new(None);
    f.put("base", "file", "old");
    f.put("work", "file", "new");
    f.put("project", "file", "old");
    let plans = [f.plan().unwrap(), f.plan().unwrap()];
    let barrier = Arc::new(Barrier::new(2));
    let workers: Vec<_> = plans
        .into_iter()
        .map(|plan| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let id = plan.id().to_owned();
                barrier.wait();
                apply(plan, &id)
            })
        })
        .collect();
    let results: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "new");
    assert!(inspect(&f.workspace).unwrap().unwrap().complete);
}

#[test]
fn a_torn_start_record_is_unknown_and_blocks_another_attempt() {
    let f = Fixture::new(None);
    f.put("base", "file", "old");
    f.put("work", "file", "new");
    f.put("project", "file", "old");
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    fs::write(
        f.workspace.join(JOURNAL_NAME),
        b"{\"format\":\"recode-swarm-apply",
    )
    .unwrap();
    let state = inspect(&f.workspace).unwrap().unwrap();
    assert!(state.incomplete_tail && !state.complete);
    assert!(state.plan_id.is_none() && state.project.is_none());
    assert!(matches!(
        apply(plan, &id),
        Err(HandoffError::AlreadyAttempted)
    ));
    assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
}

#[test]
fn partial_multi_file_application_reports_completed_and_unknown_files() {
    let f = Fixture::new(None);
    for name in ["a", "b", "c"] {
        f.put("base", name, "old");
        f.put("work", name, "new");
        f.put("project", name, "old");
    }
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    let result = apply_inner(plan, &id, ApplyRequirements::default(), None, |index| {
        if index == 1 {
            Err("simulated interruption".into())
        } else {
            Ok(())
        }
    });
    assert!(matches!(result, Err(HandoffError::Interrupted { .. })));
    let state = inspect(&f.workspace).unwrap().unwrap();
    assert_eq!(state.applied, vec!["a"]);
    assert_eq!(state.active.as_deref(), Some("b"));
    assert!(!state.complete);
    assert_eq!(fs::read_to_string(f.project.join("a")).unwrap(), "new");
    assert_eq!(fs::read_to_string(f.project.join("b")).unwrap(), "new");
    assert_eq!(fs::read_to_string(f.project.join("c")).unwrap(), "old");
}

#[test]
fn hardlinked_application_journal_is_not_used_to_report_recovery_state() {
    let f = Fixture::new(None);
    fs::write(f.workspace.join(JOURNAL_NAME), b"").unwrap();
    fs::hard_link(f.workspace.join(JOURNAL_NAME), f.workspace.join("alias")).unwrap();
    assert!(inspect(&f.workspace).is_err());
}

#[test]
fn missing_workspace_is_not_mistaken_for_a_missing_application_journal() {
    let temp = tempfile::tempdir().unwrap();
    assert!(inspect(&temp.path().join("missing")).is_err());
}
