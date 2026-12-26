//! Undo and redo of single turns.

use super::*;

#[test]
fn turn_undo_and_redo_restore_created_modified_deleted_and_app_db_without_git() {
    let tmp = tempfile::tempdir().unwrap();
    let proj = tmp.path().join("my-app");
    let undo_base = tmp.path().join("undo-store");
    fs::create_dir_all(proj.join(".recode")).unwrap();
    fs::write(proj.join("index.html"), "<h1>v1</h1>").unwrap();
    fs::write(proj.join("old.txt"), "keep me").unwrap();
    fs::write(proj.join(".recode/app-db.json"), "{\"todos\":[1]}").unwrap();

    {
        let _guard = TurnUndoGuard::capture(&proj, &undo_base, "Add dark mode and todo");
        fs::write(proj.join("index.html"), "<h1>v2 dark</h1>").unwrap();
        fs::write(proj.join("new.css"), "body{background:#000}").unwrap();
        fs::remove_file(proj.join("old.txt")).unwrap();
        fs::write(proj.join(".recode/app-db.json"), "{\"todos\":[1,2]}").unwrap();
    }

    let st = status_with_base(&proj, &undo_base);
    assert!(st.can_undo);
    assert!(!st.can_redo);
    assert_eq!(st.undo_entries.len(), 1);
    assert!(st.undo_entries[0].touches_app_db);

    let undone = undo_with_base(&proj, &undo_base, None).unwrap();
    assert_eq!(undone.files_changed.len(), 4);
    assert_eq!(
        fs::read_to_string(proj.join("index.html")).unwrap(),
        "<h1>v1</h1>"
    );
    assert_eq!(fs::read_to_string(proj.join("old.txt")).unwrap(), "keep me");
    assert!(!proj.join("new.css").exists());
    assert_eq!(
        fs::read_to_string(proj.join(".recode/app-db.json")).unwrap(),
        "{\"todos\":[1]}"
    );

    let redone = redo_with_base(&proj, &undo_base).unwrap();
    assert_eq!(redone.files_changed.len(), 4);
    assert_eq!(
        fs::read_to_string(proj.join("index.html")).unwrap(),
        "<h1>v2 dark</h1>"
    );
    assert!(proj.join("new.css").exists());
    assert!(!proj.join("old.txt").exists());
    assert_eq!(
        fs::read_to_string(proj.join(".recode/app-db.json")).unwrap(),
        "{\"todos\":[1,2]}"
    );
}

/// A project and an undo folder of its own.
fn place() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let undo = tmp.path().join("undo");
    fs::create_dir_all(&project).unwrap();
    (tmp, project, undo)
}

#[test]
fn a_file_that_was_too_large_to_capture_is_not_deleted_by_undo() {
    let (_tmp, project, undo) = place();
    fs::write(project.join("data.csv"), "x".repeat(600 * 1024)).unwrap();
    fs::write(project.join("a.txt"), "before").unwrap();
    let guard = TurnUndoGuard::capture(&project, &undo, "trim the data");
    fs::write(project.join("data.csv"), "now it is small").unwrap();
    fs::write(project.join("a.txt"), "after").unwrap();
    drop(guard);
    undo_with_base(&project, &undo, None).unwrap();
    assert_eq!(fs::read_to_string(project.join("a.txt")).unwrap(), "before");
    assert_eq!(
        fs::read_to_string(project.join("data.csv")).unwrap(),
        "now it is small"
    );
}

#[test]
fn a_file_that_grew_past_the_limit_is_not_deleted_by_redo() {
    let (_tmp, project, undo) = place();
    fs::write(project.join("data.csv"), "small").unwrap();
    fs::write(project.join("a.txt"), "before").unwrap();
    let guard = TurnUndoGuard::capture(&project, &undo, "grow the data");
    let large = "x".repeat(600 * 1024);
    fs::write(project.join("data.csv"), &large).unwrap();
    fs::write(project.join("a.txt"), "after").unwrap();
    drop(guard);
    undo_with_base(&project, &undo, None).unwrap();
    redo_with_base(&project, &undo).unwrap();
    assert_eq!(fs::read_to_string(project.join("data.csv")).unwrap(), large);
}

#[test]
fn undo_leaves_files_alone_that_only_came_under_the_file_limit() {
    let (_tmp, project, undo) = place();
    for i in 0..MAX_WORKSPACE_FILES + 5 {
        fs::write(project.join(format!("f{i:05}.txt")), format!("{i}")).unwrap();
    }
    let guard = TurnUndoGuard::capture(&project, &undo, "delete one file");
    fs::remove_file(project.join("f00000.txt")).unwrap();
    drop(guard);
    undo_with_base(&project, &undo, None).unwrap();
    for i in 0..MAX_WORKSPACE_FILES + 5 {
        assert!(
            project.join(format!("f{i:05}.txt")).is_file(),
            "f{i:05}.txt is gone"
        );
    }
}

#[test]
fn undo_refuses_to_overwrite_an_edit_made_after_the_turn() {
    let (_tmp, project, undo) = place();
    fs::write(project.join("a.txt"), "before").unwrap();
    fs::write(project.join("b.txt"), "before").unwrap();
    let guard = TurnUndoGuard::capture(&project, &undo, "edit both");
    fs::write(project.join("a.txt"), "after").unwrap();
    fs::write(project.join("b.txt"), "after").unwrap();
    drop(guard);
    fs::write(project.join("b.txt"), "the person's own work").unwrap();
    let error = undo_with_base(&project, &undo, None).unwrap_err();
    assert!(error.contains("b.txt"), "{error}");
    // Nothing was written, and the entry is still there for later.
    assert_eq!(fs::read_to_string(project.join("a.txt")).unwrap(), "after");
    assert_eq!(
        fs::read_to_string(project.join("b.txt")).unwrap(),
        "the person's own work"
    );
    fs::write(project.join("b.txt"), "after").unwrap();
    undo_with_base(&project, &undo, None).unwrap();
    assert_eq!(fs::read_to_string(project.join("b.txt")).unwrap(), "before");
}
