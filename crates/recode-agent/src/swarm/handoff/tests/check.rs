//! A check counts for a plan only when it ran on the bytes that the plan applies.

use super::{Fixture, checked_fixture};
use crate::swarm::handoff::check::planned_changes_match_reference;
use crate::swarm::handoff::planning::plan_inner;
use crate::swarm::handoff::{
    ApplyRequirements, Change, ChangeKind, HandoffError, apply, apply_with_matching_check,
    apply_with_requirements, inspect,
};
use crate::swarm::progress;
use recode_core::Coded;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;

#[test]
fn strict_apply_refuses_missing_or_unverifiable_checks_without_writing() {
    for check in [None, Some(true)] {
        let f = Fixture::new(check);
        f.put("base", "file.c", "old\n");
        f.put("project", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        let error = apply_with_matching_check(plan, &id).unwrap_err();
        assert_eq!(
            error.code(),
            if check.is_none() {
                "handoff_check_required"
            } else {
                "handoff_check_unverified"
            }
        );
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());
    }
}

#[test]
fn strict_apply_rechecks_mismatched_or_missing_evidence_before_writing() {
    let f = checked_fixture();
    f.put("check-reference", "file.c", "different\n");
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    assert!(matches!(
        apply_with_matching_check(plan, &id),
        Err(HandoffError::CheckMismatch)
    ));
    assert!(!f.workspace.join("apply.jsonl").exists());

    let f = checked_fixture();
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    f.put("work", "file.c", "changed after review\n");
    assert!(matches!(
        apply_with_matching_check(plan, &id),
        Err(HandoffError::CheckMismatch)
    ));
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "old\n"
    );
    assert!(!f.workspace.join("apply.jsonl").exists());

    let f = checked_fixture();
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    fs::remove_dir_all(f.workspace.join("check-reference")).unwrap();
    assert!(matches!(
        apply_with_matching_check(plan, &id),
        Err(HandoffError::CheckUnverified)
    ));
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "old\n"
    );
    assert!(!f.workspace.join("apply.jsonl").exists());
}

#[test]
fn strict_apply_accepts_a_matching_checked_plan() {
    let f = checked_fixture();
    let plan = f.plan().unwrap();
    assert!(matches!(
        apply_with_matching_check(plan, "incorrect-plan-id"),
        Err(HandoffError::PlanChanged)
    ));
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "old\n"
    );
    assert!(!f.workspace.join("apply.jsonl").exists());

    let f = checked_fixture();
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    assert_eq!(plan.check_matches_current_proposal(), Some(true));
    assert_eq!(apply_with_matching_check(plan, &id).unwrap(), 1);
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "checked\n"
    );
    assert!(inspect(&f.workspace).unwrap().unwrap().complete);
}

#[test]
fn matching_check_and_copied_context_allow_apply_together() {
    let f = checked_fixture();
    for directory in ["base", "work", "check-reference", "project"] {
        f.put(directory, "context.txt", "same\n");
    }
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    let requirements = ApplyRequirements {
        check_match: true,
        context_match: true,
    };
    assert_eq!(
        apply_with_requirements(plan, &id, f.temp.path(), None, requirements).unwrap(),
        1
    );
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "checked\n"
    );
    assert_eq!(
        fs::read_to_string(f.project.join("context.txt")).unwrap(),
        "same\n"
    );
    assert!(inspect(&f.workspace).unwrap().unwrap().complete);

    let f = Fixture::new(None);
    f.put("base", "file.c", "old\n");
    f.put("work", "file.c", "new\n");
    f.put("project", "file.c", "old\n");
    for directory in ["base", "work", "project"] {
        f.put(directory, "context.txt", "same\n");
    }
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    let requirements = ApplyRequirements {
        check_match: false,
        context_match: true,
    };
    assert_eq!(
        apply_with_requirements(plan, &id, f.temp.path(), None, requirements).unwrap(),
        1
    );
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "new\n"
    );
}

#[test]
fn check_input_comparison_is_bound_to_the_plan_and_old_runs_remain_unknown() {
    let f = Fixture::new(Some(true));
    f.put("base", "file.c", "old\n");
    f.put("work", "file.c", "new\n");
    f.put("project", "file.c", "old\n");
    f.put("check-reference", "file.c", "new\n");
    let role = serde_json::json!({
        "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
    });
    let mut summary = serde_json::json!({
        "format": "recode-swarm-summary@v2", "investigator": role,
        "test_scout": role, "builder": role, "first_review": null, "reviewer": role,
        "check": {"is_error": false, "completed": true, "stale": false,
                  "snapshot_stage": "initial"}
    });
    let summary_path = f.workspace.join("summary.json");
    fs::write(&summary_path, summary.to_string()).unwrap();

    let reviewed = f.plan().unwrap();
    assert_eq!(reviewed.check_matches_current_proposal(), Some(true));
    let id = reviewed.id().to_owned();
    f.put("check-reference", "file.c", "different\n");
    let changed = f.plan().unwrap();
    assert_eq!(changed.check_matches_current_proposal(), Some(false));
    assert_ne!(id, changed.id());
    assert!(matches!(
        apply(changed, &id),
        Err(HandoffError::PlanChanged)
    ));
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "old\n"
    );
    assert!(!f.workspace.join("apply.jsonl").exists());

    summary["check"]["stale"] = serde_json::json!(true);
    fs::write(&summary_path, summary.to_string()).unwrap();
    assert_eq!(f.plan().unwrap().check_matches_current_proposal(), None);
    summary["check"]["stale"] = serde_json::json!(false);
    summary["check"]["snapshot_stage"] = serde_json::json!("recheck");
    fs::write(&summary_path, summary.to_string()).unwrap();
    assert_eq!(f.plan().unwrap().check_matches_current_proposal(), None);

    fs::remove_dir_all(f.workspace.join("check-reference")).unwrap();
    summary["check"]["snapshot_stage"] = serde_json::json!("initial");
    fs::write(&summary_path, summary.to_string()).unwrap();
    assert_eq!(f.plan().unwrap().check_matches_current_proposal(), None);
    summary["format"] = serde_json::json!("recode-swarm-summary@v1");
    summary["check"]
        .as_object_mut()
        .unwrap()
        .remove("snapshot_stage");
    fs::write(&summary_path, summary.to_string()).unwrap();
    assert_eq!(f.plan().unwrap().check_matches_current_proposal(), None);
}

#[test]
fn check_comparison_uses_the_bytes_the_plan_will_apply() {
    let f = Fixture::new(Some(true));
    f.put("base", "file.c", "old\n");
    f.put("project", "file.c", "old\n");
    f.put("work", "file.c", "checked\n");
    f.put("check-reference", "file.c", "checked\n");
    let role = serde_json::json!({
        "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
    });
    let summary = serde_json::json!({
        "format": "recode-swarm-summary@v2", "investigator": role,
        "test_scout": role, "builder": role, "first_review": null, "reviewer": role,
        "check": {"is_error": false, "completed": true, "stale": false,
                  "snapshot_stage": "initial"}
    });
    fs::write(f.workspace.join("summary.json"), summary.to_string()).unwrap();

    let plan = plan_inner(
        &f.workspace,
        &f.project,
        f.temp.path(),
        None,
        || {
            f.put("work", "file.c", "changed after comparison\n");
        },
        || {},
        || {},
    )
    .unwrap();
    assert_eq!(plan.changes[0].after, b"changed after comparison\n");
    assert_eq!(plan.check_matches_current_proposal(), Some(false));
}

#[test]
fn check_comparison_does_not_substitute_restored_work_for_planned_bytes() {
    let f = Fixture::new(Some(true));
    f.put("base", "file.c", "old\n");
    f.put("project", "file.c", "old\n");
    f.put("work", "file.c", "checked\n");
    f.put("check-reference", "file.c", "checked\n");
    let role = serde_json::json!({
        "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
    });
    let summary = serde_json::json!({
        "format": "recode-swarm-summary@v2", "investigator": role,
        "test_scout": role, "builder": role, "first_review": null, "reviewer": role,
        "check": {"is_error": false, "completed": true, "stale": false,
                  "snapshot_stage": "initial"}
    });
    fs::write(f.workspace.join("summary.json"), summary.to_string()).unwrap();
    let plan = plan_inner(
        &f.workspace,
        &f.project,
        f.temp.path(),
        None,
        || f.put("work", "file.c", "planned but unchecked\n"),
        || f.put("work", "file.c", "checked\n"),
        || {},
    )
    .unwrap();
    assert_eq!(plan.changes[0].after, b"planned but unchecked\n");
    assert_eq!(plan.check_matches_current_proposal(), Some(false));
}

#[test]
fn check_comparison_does_not_reopen_a_replaced_reference() {
    let f = Fixture::new(Some(true));
    f.put("base", "file.c", "old\n");
    f.put("project", "file.c", "old\n");
    f.put("work", "file.c", "checked\n");
    f.put("check-reference", "file.c", "checked\n");
    let role = serde_json::json!({
        "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
    });
    let summary = serde_json::json!({
        "format": "recode-swarm-summary@v2", "investigator": role,
        "test_scout": role, "builder": role, "first_review": null, "reviewer": role,
        "check": {"is_error": false, "completed": true, "stale": false,
                  "snapshot_stage": "initial"}
    });
    fs::write(f.workspace.join("summary.json"), summary.to_string()).unwrap();
    let plan = plan_inner(
        &f.workspace,
        &f.project,
        f.temp.path(),
        None,
        || f.put("work", "file.c", "planned but unchecked\n"),
        || f.put("work", "file.c", "checked\n"),
        || {
            fs::rename(
                f.workspace.join("check-reference"),
                f.workspace.join("old-reference"),
            )
            .unwrap();
            f.put("check-reference", "file.c", "planned but unchecked\n");
        },
    )
    .unwrap();
    assert_eq!(plan.changes[0].after, b"planned but unchecked\n");
    assert_eq!(plan.check_matches_current_proposal(), None);
}

#[test]
fn check_match_becomes_unknown_if_a_root_changes_after_work_comparison() {
    for replace_work in [false, true] {
        let f = checked_fixture();
        assert_eq!(
            f.plan().unwrap().check_matches_current_proposal(),
            Some(true)
        );
        let root = f.workspace.join(if replace_work {
            "work"
        } else {
            "check-reference"
        });
        let plan = plan_inner(
            &f.workspace,
            &f.project,
            f.temp.path(),
            None,
            || {},
            || {},
            || {
                fs::rename(&root, f.workspace.join("old-copy")).unwrap();
                fs::create_dir(&root).unwrap();
                fs::write(root.join("file.c"), "replacement\n").unwrap();
            },
        )
        .unwrap();
        assert_eq!(plan.check_matches_current_proposal(), None);
        let id = plan.id().to_owned();
        assert!(matches!(
            apply_with_matching_check(plan, &id),
            Err(HandoffError::CheckUnverified)
        ));
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());
    }
}

#[test]
fn planned_bytes_comparison_reports_differences_and_unavailable_inputs() {
    let temp = tempfile::tempdir().unwrap();
    let reference = temp.path().join("reference");
    fs::create_dir(&reference).unwrap();
    let file = reference.join("file.c");
    fs::write(&file, "checked\n").unwrap();
    fs::set_permissions(&file, Permissions::from_mode(0o644)).unwrap();
    let directory = recode_ffi::open_directory(&reference).unwrap();
    let changes = [Change {
        path: "file.c".into(),
        kind: ChangeKind::Update,
        before: Some(b"old\n".to_vec()),
        after: b"checked\n".to_vec(),
        new_mode: 0o644,
    }];
    assert_eq!(
        planned_changes_match_reference(&directory, &changes),
        Some(true)
    );
    fs::write(&file, "other\n").unwrap();
    assert_eq!(
        planned_changes_match_reference(&directory, &changes),
        Some(false)
    );
    fs::write(&file, "checked\n").unwrap();
    fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        planned_changes_match_reference(&directory, &changes),
        Some(false)
    );
    fs::remove_file(&file).unwrap();
    assert_eq!(planned_changes_match_reference(&directory, &changes), None);
    let outside = temp.path().join("outside");
    fs::write(&outside, "checked\n").unwrap();
    fs::hard_link(&outside, &file).unwrap();
    assert_eq!(planned_changes_match_reference(&directory, &changes), None);
}

#[test]
fn a_recheck_compares_against_its_own_retained_input() {
    let f = Fixture::new(None);
    f.put("base", "file.c", "old\n");
    f.put("work", "file.c", "new\n");
    f.put("project", "file.c", "old\n");
    f.put("check-reference", "file.c", "earlier\n");
    f.put("check-after-repair-reference", "file.c", "new\n");
    fs::remove_file(f.workspace.join("progress.jsonl")).unwrap();
    let mut journal = progress::Writer::create(&f.workspace).unwrap();
    for phase in [
        progress::Phase::Build,
        progress::Phase::Check,
        progress::Phase::Review,
        progress::Phase::Repair,
        progress::Phase::Check,
        progress::Phase::Review,
    ] {
        journal.record(phase, progress::Status::Started).unwrap();
        journal.record(phase, progress::Status::Finished).unwrap();
    }
    journal
        .record(progress::Phase::Run, progress::Status::Complete)
        .unwrap();
    let role = serde_json::json!({
        "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
    });
    let summary = serde_json::json!({
        "format": "recode-swarm-summary@v2", "investigator": role,
        "test_scout": role, "builder": role, "first_review": role, "reviewer": role,
        "check": {"is_error": false, "completed": true, "stale": false,
                  "snapshot_stage": "recheck"}
    });
    fs::write(f.workspace.join("summary.json"), summary.to_string()).unwrap();
    assert_eq!(
        f.plan().unwrap().check_matches_current_proposal(),
        Some(true)
    );
    f.put("check-after-repair-reference", "file.c", "changed\n");
    assert_eq!(
        f.plan().unwrap().check_matches_current_proposal(),
        Some(false)
    );
}
