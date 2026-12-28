//! What can be planned, and what is refused before anything is written.

use super::Fixture;
use crate::swarm::handoff::target::open_target_file;
use crate::swarm::handoff::{Change, ChangeKind, CheckState, HandoffError, apply, inspect};
use crate::swarm::progress;
use std::fs::{self, Permissions};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;

#[test]
fn incomplete_runs_and_new_file_collisions_are_refused() {
    let f = Fixture::new(None);
    f.put("work", "new", "proposed");
    let plan = f.plan().unwrap();
    let id = plan.id().to_owned();
    f.put("project", "new", "existing");
    assert!(matches!(
        apply(plan, &id),
        Err(HandoffError::Conflict { .. })
    ));
    assert_eq!(
        fs::read_to_string(f.project.join("new")).unwrap(),
        "existing"
    );
    assert!(inspect(&f.workspace).unwrap().is_none());

    fs::write(
        f.workspace.join("progress.jsonl"),
        "{\"format\":\"recode-swarm-progress@v1\",\"phase\":\"build\",\"status\":\"started\"}\n",
    )
    .unwrap();
    assert!(matches!(f.plan(), Err(HandoffError::Incomplete)));
}

#[test]
fn failed_repair_cannot_be_disguised_as_a_completed_handoff() {
    let f = Fixture::new(None);
    f.put("base", "file", "old");
    f.put("work", "file", "new");
    f.put("project", "file", "old");
    fs::remove_file(f.workspace.join("progress.jsonl")).unwrap();
    let mut journal = progress::Writer::create(&f.workspace).unwrap();
    for phase in [progress::Phase::Build, progress::Phase::Review] {
        journal.record(phase, progress::Status::Started).unwrap();
        journal.record(phase, progress::Status::Finished).unwrap();
    }
    journal
        .record(progress::Phase::Repair, progress::Status::Started)
        .unwrap();
    journal
        .record(progress::Phase::Repair, progress::Status::Failed)
        .unwrap();
    journal
        .record(progress::Phase::Run, progress::Status::Complete)
        .unwrap();
    assert!(matches!(f.plan(), Err(HandoffError::Incomplete)));
    assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
}

#[test]
fn a_passed_recheck_after_a_failed_check_can_be_planned() {
    let f = Fixture::new(None);
    f.put("base", "file", "old");
    f.put("work", "file", "new");
    f.put("project", "file", "old");
    fs::remove_file(f.workspace.join("progress.jsonl")).unwrap();
    let mut journal = progress::Writer::create(&f.workspace).unwrap();
    for (phase, outcome) in [
        (progress::Phase::Build, progress::Status::Finished),
        (progress::Phase::Check, progress::Status::Failed),
        (progress::Phase::Review, progress::Status::Finished),
        (progress::Phase::Repair, progress::Status::Finished),
        (progress::Phase::Check, progress::Status::Finished),
        (progress::Phase::Review, progress::Status::Finished),
    ] {
        journal.record(phase, progress::Status::Started).unwrap();
        journal.record(phase, outcome).unwrap();
    }
    journal
        .record(progress::Phase::Run, progress::Status::Complete)
        .unwrap();
    assert_eq!(f.plan().unwrap().check(), CheckState::Passed);
    assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
}

#[test]
fn repair_without_a_followup_review_cannot_be_planned() {
    let f = Fixture::new(None);
    f.put("base", "file", "old");
    f.put("work", "file", "new");
    f.put("project", "file", "old");
    fs::remove_file(f.workspace.join("progress.jsonl")).unwrap();
    let mut journal = progress::Writer::create(&f.workspace).unwrap();
    for phase in [
        progress::Phase::Build,
        progress::Phase::Review,
        progress::Phase::Repair,
    ] {
        journal.record(phase, progress::Status::Started).unwrap();
        journal.record(phase, progress::Status::Finished).unwrap();
    }
    journal
        .record(progress::Phase::Run, progress::Status::Complete)
        .unwrap();
    assert!(matches!(f.plan(), Err(HandoffError::Incomplete)));
    assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
}

#[test]
fn failed_checks_symlinks_and_protected_files_are_refused() {
    let failed = Fixture::new(Some(false));
    assert!(matches!(failed.plan(), Err(HandoffError::CheckFailed)));
    let f = Fixture::new(None);
    f.put("base", "file", "old");
    f.put("work", "file", "new");
    f.put("project", "other", "old");
    std::os::unix::fs::symlink("other", f.project.join("file")).unwrap();
    assert!(matches!(f.plan(), Err(HandoffError::Conflict { .. })));
    fs::remove_file(f.project.join("file")).unwrap();
    f.put("project", "file", "old");
    f.put("work", ".env", "not a secret");
    assert!(matches!(f.plan(), Err(HandoffError::Invalid(_))));
}

/// Git goes where such a file says, and runs what the settings there name.
#[test]
fn a_file_that_leads_git_elsewhere_is_not_brought_back() {
    for path in [".git", "vendor/lib/.git", "vendor/lib/.GIT"] {
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "new");
        f.put("project", "file", "old");
        f.put("work", path, "gitdir: ../other\n");
        let planned = f.plan();
        assert!(matches!(planned, Err(HandoffError::Invalid(_))), "{path}");
    }
}

#[test]
fn hard_linked_targets_are_refused_without_changing_either_name() {
    let f = Fixture::new(None);
    f.put("base", "file", "old");
    f.put("work", "file", "new");
    f.put("project", "file", "old");
    fs::hard_link(f.project.join("file"), f.project.join("alias")).unwrap();
    assert!(matches!(
        f.plan(),
        Err(HandoffError::Conflict {
            reason: "hard-linked files are unsupported",
            ..
        })
    ));
    assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
    assert_eq!(fs::read_to_string(f.project.join("alias")).unwrap(), "old");
}

#[test]
fn target_open_refuses_links_swapped_in_after_inspection() {
    use std::os::unix::fs::symlink;

    let f = Fixture::new(None);
    f.put("project", "file", "original");
    let change = Change {
        path: "file".into(),
        kind: ChangeKind::Update,
        before: Some(b"original".to_vec()),
        after: b"proposed".to_vec(),
        new_mode: 0o600,
    };
    let mut file = open_target_file(&f.project, &change).unwrap();
    let mut contents = String::new();
    file.read_to_string(&mut contents).unwrap();
    assert_eq!(contents, "original");
    drop(file);

    let target = f.project.join("file");
    let outside = f.temp.path().join("outside.txt");
    fs::write(&outside, "outside data").unwrap();
    assert!(fs::symlink_metadata(&target).unwrap().is_file());
    fs::remove_file(&target).unwrap();
    symlink(&outside, &target).unwrap();
    assert!(matches!(
        open_target_file(&f.project, &change),
        Err(HandoffError::Conflict { .. })
    ));
    fs::remove_file(&target).unwrap();
    fs::hard_link(&outside, &target).unwrap();
    assert!(matches!(
        open_target_file(&f.project, &change),
        Err(HandoffError::Conflict { .. })
    ));
    assert_eq!(fs::read_to_string(outside).unwrap(), "outside data");
}

#[test]
fn hard_linked_retained_files_are_refused_without_reading_them_into_a_plan() {
    for directory in ["base", "work"] {
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "new");
        f.put("project", "file", "old");
        let outside = f.temp.path().join("outside.txt");
        let value = if directory == "base" { "old" } else { "new" };
        fs::write(&outside, value).unwrap();
        let linked = f.workspace.join(directory).join("file");
        fs::remove_file(&linked).unwrap();
        fs::hard_link(&outside, &linked).unwrap();

        assert!(matches!(f.plan(), Err(HandoffError::Invalid(_))));
        assert!(!f.workspace.join("apply.jsonl").exists());
        assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
        assert_eq!(fs::read_to_string(outside).unwrap(), value);
    }
}

#[test]
fn mode_only_changes_are_refused_instead_of_being_silently_lost() {
    let f = Fixture::new(None);
    f.put("base", "file", "same");
    f.put("work", "file", "same");
    f.put("project", "file", "same");
    fs::set_permissions(f.workspace.join("base/file"), Permissions::from_mode(0o644)).unwrap();
    fs::set_permissions(f.workspace.join("work/file"), Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(f.plan(), Err(HandoffError::Invalid(_))));
    assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "same");
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn targets_with_visible_extended_attributes_are_refused() {
    let f = Fixture::new(None);
    f.put("base", "file", "old");
    f.put("work", "file", "new");
    f.put("project", "file", "old");
    #[cfg(target_os = "macos")]
    let outcome = std::process::Command::new("/usr/bin/xattr")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-w", "user.recode_test", "value"])
        .arg(f.project.join("file"))
        .output();
    #[cfg(target_os = "linux")]
    let outcome = std::process::Command::new("/usr/bin/python3")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("PYTHONNOUSERSITE", "1")
        .arg("-c")
        .arg("import os, sys; os.setxattr(sys.argv[1], 'user.recode_test', b'value')")
        .arg(f.project.join("file"))
        .output();
    if !outcome.as_ref().is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: extended attributes tool unavailable on this filesystem");
        return;
    }
    assert!(matches!(
        f.plan(),
        Err(HandoffError::Conflict {
            reason: "visible extended attributes or ACLs are unsupported",
            ..
        })
    ));
    assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
}

#[test]
#[cfg(target_os = "macos")]
fn targets_with_extended_acls_are_refused() {
    let f = Fixture::new(None);
    f.put("base", "file", "old");
    f.put("work", "file", "new");
    f.put("project", "file", "old");
    let outcome = std::process::Command::new("/bin/chmod")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["+a", "everyone deny write"])
        .arg(f.project.join("file"))
        .output();
    if !outcome.as_ref().is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: chmod +a ACLs unavailable on this filesystem");
        return;
    }
    assert!(matches!(
        f.plan(),
        Err(HandoffError::Conflict {
            reason: "visible extended attributes or ACLs are unsupported",
            ..
        })
    ));
    assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
}

#[test]
fn secret_like_proposed_text_and_file_deletions_are_refused() {
    let f = Fixture::new(None);
    f.put("base", "file", "old");
    f.put("work", "file", "API_TOKEN=abcdefghijklmnopqrstuvwx\n");
    f.put("project", "file", "old");
    assert!(matches!(f.plan(), Err(HandoffError::Invalid(_))));
    fs::remove_file(f.workspace.join("work/file")).unwrap();
    assert!(matches!(f.plan(), Err(HandoffError::Invalid(_))));
    assert!(inspect(&f.workspace).unwrap().is_none());
}
