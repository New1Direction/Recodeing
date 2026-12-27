//! The comparison of copied, unchanged files, and what a plan ID binds of them.

use super::{Fixture, checked_fixture};
use crate::swarm::handoff::context::{
    ContextFile, compare_context_file_inner, compare_copied_context_with_limits,
};
use crate::swarm::handoff::planning::ContextFingerprintBudget;
use crate::swarm::handoff::{
    ApplyRequirements, ContextStatus, ContextStop, CopiedContextFile, HandoffError,
    apply_with_requirements, compare_copied_context,
};
use recode_core::Coded;
use std::fs::{self, File, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

#[test]
fn copied_context_reports_drift_and_unavailable_files_without_contents() {
    let f = Fixture::new(None);
    f.put("base", "file.c", "old\n");
    f.put("work", "file.c", "new\n");
    f.put("project", "file.c", "old\n");
    let original_context = "x".repeat(40);
    for directory in ["base", "work", "project"] {
        f.put(directory, "context.txt", &original_context);
    }
    let plan = f.plan().unwrap();
    let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
    assert_eq!(context.status, ContextStatus::Identical);
    assert_eq!(context.copied_unchanged_files, 1);
    assert_eq!(
        (
            context.examined,
            context.identical,
            context.different,
            context.unknown
        ),
        (1, 1, 0, 0)
    );
    assert_eq!(context.unexamined, 0);

    let target = f.project.join("context.txt");
    let original_mode = fs::metadata(&target).unwrap().permissions().mode();
    fs::set_permissions(&target, Permissions::from_mode(original_mode ^ 0o100)).unwrap();
    let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
    assert_eq!(context.status, ContextStatus::Different);
    fs::set_permissions(&target, Permissions::from_mode(original_mode)).unwrap();

    let fake_secret = format!("ghp_{}", "a".repeat(36));
    f.put("project", "context.txt", &fake_secret);
    let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
    assert_eq!(context.status, ContextStatus::Different);
    assert_eq!(context.different, 1);
    let rendered = serde_json::to_string(&context).unwrap();
    assert!(!rendered.contains(&fake_secret));
    assert!(!rendered.contains("context.txt"));
    assert!(!rendered.contains(&original_context));

    fs::remove_file(f.project.join("context.txt")).unwrap();
    let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
    assert_eq!(context.status, ContextStatus::Different);
    let outside = f.temp.path().join("outside");
    fs::write(&outside, &original_context).unwrap();
    fs::hard_link(&outside, f.project.join("context.txt")).unwrap();
    let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
    assert_eq!(context.status, ContextStatus::Unknown);
    assert_eq!(context.unknown, 1);
}

#[test]
fn copied_context_keeps_limits_and_empty_scope_explicit() {
    let f = Fixture::new(None);
    f.put("base", "file.c", "old\n");
    f.put("work", "file.c", "new\n");
    f.put("project", "file.c", "old\n");
    let plan = f.plan().unwrap();
    let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
    assert_eq!(context.status, ContextStatus::NoFiles);
    assert_eq!(context.copied_unchanged_files, 0);
    assert!(!context.plan_id_binds_context_contents);
    assert_eq!(context.unbound_files, 0);

    for directory in ["base", "work", "project"] {
        f.put(directory, "context.txt", "unchanged\n");
    }
    let plan = f.plan().unwrap();
    let limited = compare_copied_context_with_limits(
        &plan,
        f.temp.path(),
        None,
        0,
        1024,
        Duration::from_secs(5),
        || {},
    )
    .unwrap();
    assert_eq!(limited.status, ContextStatus::Unknown);
    assert_eq!(limited.stopped_at, Some(ContextStop::FileLimit));
    assert_eq!((limited.examined, limited.unexamined), (0, 1));
    let limited = compare_copied_context_with_limits(
        &plan,
        f.temp.path(),
        None,
        1,
        1,
        Duration::from_secs(5),
        || {},
    )
    .unwrap();
    assert_eq!(limited.status, ContextStatus::Unknown);
    assert_eq!(limited.stopped_at, Some(ContextStop::ByteLimit));
    assert_eq!((limited.examined, limited.unexamined), (0, 1));
    let limited = compare_copied_context_with_limits(
        &plan,
        f.temp.path(),
        None,
        1,
        1024,
        Duration::ZERO,
        || {},
    )
    .unwrap();
    assert_eq!(limited.status, ContextStatus::Unknown);
    assert_eq!(limited.stopped_at, Some(ContextStop::TimeLimit));

    for directory in ["base", "work", "project"] {
        f.put(directory, "z-context.txt", "also unchanged\n");
    }
    let plan = f.plan().unwrap();
    f.put("project", "context.txt", "different size\n");
    let limited = compare_copied_context_with_limits(
        &plan,
        f.temp.path(),
        None,
        1,
        1024,
        Duration::from_secs(5),
        || {},
    )
    .unwrap();
    assert_eq!(limited.status, ContextStatus::Different);
    assert_eq!((limited.different, limited.unexamined), (1, 1));
    assert_eq!(limited.stopped_at, Some(ContextStop::FileLimit));
}

#[test]
fn copied_context_does_not_read_protected_paths() {
    let f = Fixture::new(None);
    f.put("base", "file.c", "old\n");
    f.put("work", "file.c", "new\n");
    f.put("project", "file.c", "old\n");
    for directory in ["base", "work", "project"] {
        f.put(directory, ".env", "sensitive-test-data\n");
    }
    let plan = f.plan().unwrap();
    let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
    assert_eq!(context.status, ContextStatus::Unknown);
    assert_eq!(context.unknown, 1);
    assert_eq!(context.unbound_files, 1);
    assert!(plan.copied_context[0].before_sha256.is_none());
    let rendered = serde_json::to_string(&context).unwrap();
    assert!(!rendered.contains(".env"));
    assert!(!rendered.contains("sensitive-test-data"));
}

#[test]
fn copied_context_reports_unknown_if_both_files_shrink_during_reading() {
    let temp = tempfile::tempdir().unwrap();
    let baseline_path = temp.path().join("base");
    let project_path = temp.path().join("project");
    fs::create_dir(&baseline_path).unwrap();
    fs::create_dir(&project_path).unwrap();
    fs::write(baseline_path.join("file"), "contents").unwrap();
    fs::write(project_path.join("file"), "contents").unwrap();
    let baseline = recode_ffi::open_directory(&baseline_path).unwrap();
    let project = recode_ffi::open_directory(&project_path).unwrap();
    let entry = CopiedContextFile {
        path: "file".to_string(),
        before_sha256: Some(hex::encode(recode_ffi::sha256(b"contents"))),
        mode: fs::metadata(baseline_path.join("file"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
    };
    let mut remaining = 100;
    let result = compare_context_file_inner(&baseline, &project, &entry, &mut remaining, || {
        fs::write(baseline_path.join("file"), "").unwrap();
        fs::write(project_path.join("file"), "").unwrap();
    });
    assert_eq!(result, ContextFile::Unknown);
}

#[test]
fn copied_context_reports_unknown_if_target_changes_after_inspection() {
    let temp = tempfile::tempdir().unwrap();
    let baseline_path = temp.path().join("base");
    let project_path = temp.path().join("project");
    fs::create_dir(&baseline_path).unwrap();
    fs::create_dir(&project_path).unwrap();
    fs::write(baseline_path.join("file"), "original").unwrap();
    fs::write(project_path.join("file"), "modified").unwrap();
    let baseline = recode_ffi::open_directory(&baseline_path).unwrap();
    let project = recode_ffi::open_directory(&project_path).unwrap();
    let entry = CopiedContextFile {
        path: "file".to_string(),
        before_sha256: Some(hex::encode(recode_ffi::sha256(b"original"))),
        mode: fs::metadata(baseline_path.join("file"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
    };
    let mut remaining = 100;
    let result = compare_context_file_inner(&baseline, &project, &entry, &mut remaining, || {
        let path = project_path.join("file");
        fs::write(&path, "original").unwrap();
        File::open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
            .unwrap();
    });
    assert_eq!(result, ContextFile::Unknown);
}

#[test]
fn copied_context_refuses_replaced_roots() {
    for replace_project in [false, true] {
        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        for directory in ["base", "work", "project"] {
            f.put(directory, "context.txt", "same\n");
        }
        let plan = f.plan().unwrap();
        let root = if replace_project {
            f.project.clone()
        } else {
            f.workspace.join("base")
        };
        let moved = f.temp.path().join("moved-root");
        let result = compare_copied_context_with_limits(
            &plan,
            f.temp.path(),
            None,
            10,
            1024,
            Duration::from_secs(5),
            || {
                fs::rename(&root, &moved).unwrap();
                fs::create_dir(&root).unwrap();
            },
        );
        assert!(result.is_err());
    }
}

#[test]
fn context_requirement_refuses_drift_or_unknown_without_writing() {
    let requirements = ApplyRequirements {
        check_match: true,
        context_match: true,
    };
    let f = checked_fixture();
    for directory in ["base", "work", "check-reference", "project"] {
        f.put(directory, "context.txt", "same\n");
    }
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    f.put("project", "context.txt", "drift\n");
    let error = apply_with_requirements(plan, &id, f.temp.path(), None, requirements).unwrap_err();
    assert_eq!(error.code(), "handoff_context_mismatch");
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "old\n"
    );
    assert!(!f.workspace.join("apply.jsonl").exists());

    let f = checked_fixture();
    for directory in ["base", "work", "check-reference", "project"] {
        f.put(directory, "context.txt", "same\n");
    }
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    let outside = f.temp.path().join("outside");
    fs::write(&outside, "same\n").unwrap();
    fs::remove_file(f.project.join("context.txt")).unwrap();
    fs::hard_link(outside, f.project.join("context.txt")).unwrap();
    let error = apply_with_requirements(plan, &id, f.temp.path(), None, requirements).unwrap_err();
    assert_eq!(error.code(), "handoff_context_unverified");
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "old\n"
    );
    assert!(!f.workspace.join("apply.jsonl").exists());

    let f = checked_fixture();
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    let error = apply_with_requirements(plan, &id, f.temp.path(), None, requirements).unwrap_err();
    assert_eq!(error.code(), "handoff_context_unverified");
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "old\n"
    );
    assert!(!f.workspace.join("apply.jsonl").exists());
}

#[test]
fn context_requirement_refuses_a_shrunken_retained_scope() {
    let f = Fixture::new(None);
    f.put("base", "file.c", "old\n");
    f.put("work", "file.c", "new\n");
    f.put("project", "file.c", "old\n");
    for directory in ["base", "work", "project"] {
        f.put(directory, "a-context.txt", "same\n");
        f.put(directory, "b-context.txt", "same\n");
    }
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    fs::remove_file(f.workspace.join("base/b-context.txt")).unwrap();
    fs::remove_file(f.workspace.join("work/b-context.txt")).unwrap();
    f.put("project", "b-context.txt", "changed\n");
    let requirements = ApplyRequirements {
        check_match: false,
        context_match: true,
    };
    assert!(matches!(
        apply_with_requirements(plan, &id, f.temp.path(), None, requirements),
        Err(HandoffError::ContextUnverified)
    ));
    assert_eq!(
        fs::read_to_string(f.project.join("file.c")).unwrap(),
        "old\n"
    );
    assert!(!f.workspace.join("apply.jsonl").exists());
}

#[test]
fn plan_id_changes_when_copied_unchanged_scope_shrinks() {
    let f = Fixture::new(None);
    f.put("base", "file.c", "old\n");
    f.put("work", "file.c", "new\n");
    f.put("project", "file.c", "old\n");
    for directory in ["base", "work", "project"] {
        f.put(directory, "a-context.txt", "same\n");
        f.put(directory, "b-context.txt", "same\n");
    }
    let original = f.plan().unwrap().id().to_owned();
    fs::remove_file(f.workspace.join("base/b-context.txt")).unwrap();
    fs::remove_file(f.workspace.join("work/b-context.txt")).unwrap();
    f.put("project", "b-context.txt", "changed\n");
    let revised = f.plan().unwrap().id().to_owned();
    assert_ne!(original, revised);
}

#[test]
fn context_requirement_refuses_rewritten_retained_contents_and_modes() {
    for change_mode in [false, true] {
        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        for directory in ["base", "work", "project"] {
            f.put(directory, "context.txt", "same\n");
        }
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        if change_mode {
            for path in [
                f.workspace.join("base/context.txt"),
                f.workspace.join("work/context.txt"),
                f.project.join("context.txt"),
            ] {
                let mode = fs::metadata(&path).unwrap().permissions().mode();
                fs::set_permissions(path, Permissions::from_mode(mode ^ 0o100)).unwrap();
            }
        } else {
            for directory in ["base", "work", "project"] {
                f.put(directory, "context.txt", "rewritten\n");
            }
        }
        let requirements = ApplyRequirements {
            check_match: false,
            context_match: true,
        };
        assert!(matches!(
            apply_with_requirements(plan, &id, f.temp.path(), None, requirements),
            Err(HandoffError::ContextUnverified)
        ));
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());
    }
}

#[test]
fn context_requirement_refuses_unclean_baselines_without_disclosing_them() {
    let fake_secret = format!("ghp_{}", "a".repeat(36));
    for contents in [fake_secret.as_bytes(), &[0xff, 0x00, 0x01]] {
        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        for root in [
            &f.workspace.join("base"),
            &f.workspace.join("work"),
            &f.project,
        ] {
            fs::write(root.join("context.txt"), contents).unwrap();
        }
        let plan = f.plan().unwrap();
        assert!(plan.copied_context[0].before_sha256.is_none());
        let report = compare_copied_context(&plan, f.temp.path(), None).unwrap();
        assert_eq!(report.status, ContextStatus::Unknown);
        assert_eq!(report.unbound_files, 1);
        assert_eq!(report.unknown, 1);
        assert!(!report.plan_id_binds_context_contents);
        let report_json = serde_json::to_string(&report).unwrap();
        let handoff_json = serde_json::to_string(&plan.handoff()).unwrap();
        assert!(!report_json.contains(&fake_secret));
        assert!(!handoff_json.contains(&fake_secret));
        let id = plan.id().to_owned();
        let requirements = ApplyRequirements {
            check_match: false,
            context_match: true,
        };
        assert!(matches!(
            apply_with_requirements(plan, &id, f.temp.path(), None, requirements),
            Err(HandoffError::ContextUnverified)
        ));
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());
    }
}

#[test]
fn context_reports_unknown_for_a_rewritten_baseline_even_when_target_differs() {
    for missing_target in [false, true] {
        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        for directory in ["base", "work", "project"] {
            f.put(directory, "context.txt", "same\n");
        }
        let plan = f.plan().unwrap();
        f.put("base", "context.txt", "rewritten baseline\n");
        if missing_target {
            fs::remove_file(f.project.join("context.txt")).unwrap();
        } else {
            f.put("project", "context.txt", "a different target length\n");
        }
        let report = compare_copied_context(&plan, f.temp.path(), None).unwrap();
        assert_eq!(report.status, ContextStatus::Unknown);
        assert_eq!((report.unknown, report.different), (1, 0));
    }
}

#[test]
fn fingerprint_budget_limits_files_and_scanned_bytes() {
    let mut budget = ContextFingerprintBudget {
        remaining_files: 2,
        remaining_bytes: 3,
    };
    assert!(budget.capture(b"too long").is_none());
    assert!(budget.capture(b"ok").is_some());
    assert!(budget.capture(&[0xff]).is_none());
    assert!(budget.capture(b"").is_none());
    assert_eq!(budget.remaining_bytes, 0);
}

#[test]
fn plan_id_changes_when_copied_unchanged_contents_or_modes_change() {
    for change_mode in [false, true] {
        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        for directory in ["base", "work", "project"] {
            f.put(directory, "context.txt", "same\n");
        }
        let original = f.plan().unwrap().id().to_owned();
        if change_mode {
            for directory in ["base", "work"] {
                let path = f.workspace.join(directory).join("context.txt");
                let mode = fs::metadata(&path).unwrap().permissions().mode();
                fs::set_permissions(path, Permissions::from_mode(mode ^ 0o100)).unwrap();
            }
        } else {
            f.put("base", "context.txt", "rewritten\n");
            f.put("work", "context.txt", "rewritten\n");
        }
        let revised = f.plan().unwrap().id().to_owned();
        assert_ne!(original, revised);
    }
}
