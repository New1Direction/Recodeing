//! Undo and redo of single turns.

use super::look::MAX_WORKSPACE_FILES;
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

    let st = status_with_base(&proj, &undo_base).unwrap();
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
fn what_others_changed_while_a_turn_ran_can_stay() {
    let (tmp, project, undo) = place();
    let read = |name: &str| fs::read_to_string(project.join(name)).unwrap_or_default();
    let write = |name: &str, text: &str| fs::write(project.join(name), text).unwrap();
    let turn = |label: &str, changes: &[(&str, &str)]| {
        let _guard = TurnUndoGuard::capture(&project, &undo, label);
        changes.iter().for_each(|(name, text)| write(name, text));
    };
    write("own.txt", "before");
    let large = "x".repeat(600 * 1024);
    turn(
        "one",
        &[
            ("own.txt", "after"),
            ("theirs.txt", "theirs"),
            ("large.bin", &large),
        ],
    );
    turn("two", &[("later.txt", "of the next turn")]);

    let turns = status_with_base(&project, &undo).unwrap().undo_entries;
    let others = ["theirs.txt", "large.bin"].map(str::to_owned).into();
    let undone = undo_latest(&project, Some(tmp.path()), Some(&turns[0].id), &others).unwrap();
    assert_eq!(undone.files_changed, ["own.txt"]);
    assert!(undone.missed.is_empty(), "{:?}", undone.missed);
    assert_eq!([read("own.txt"), read("theirs.txt")], ["before", "theirs"]);
    assert_eq!(read("later.txt"), "of the next turn");

    // What stayed is not part of the turn any more.
    write("theirs.txt", "changed since");
    let redone = redo_latest(&project, Some(tmp.path()), Some(&undone.id)).unwrap();
    assert_eq!(redone.files_changed, ["own.txt"]);
    assert_eq!(
        [read("own.txt"), read("theirs.txt")],
        ["after", "changed since"]
    );
    let gone = redo_latest(&project, Some(tmp.path()), Some(&undone.id)).unwrap_err();
    assert!(gone.contains("cannot be redone"), "{gone}");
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

/// No copy is kept of what lies beyond the limit, but nothing that happens there goes unsaid.
#[test]
fn every_change_beyond_the_file_limit_is_named() {
    let (_tmp, project, undo) = place();
    for i in 0..MAX_WORKSPACE_FILES + 5 {
        fs::write(project.join(format!("f{i:05}.txt")), format!("{i}")).unwrap();
    }
    let beyond = |more: usize| format!("f{:05}.txt", MAX_WORKSPACE_FILES + more);
    let guard = TurnUndoGuard::capture(&project, &undo, "beyond the limit");
    fs::write(project.join("f00000.txt"), "within it").unwrap();
    fs::write(project.join(beyond(1)), "changed").unwrap();
    fs::remove_file(project.join(beyond(3))).unwrap();
    fs::write(project.join(beyond(9)), "made").unwrap();
    drop(guard);
    let undone = undo_with_base(&project, &undo, None).unwrap();
    assert_eq!(undone.files_changed, ["f00000.txt"]);
    assert_eq!(undone.missed, [beyond(1), beyond(3), beyond(9)]);
    assert_eq!(fs::read(project.join("f00000.txt")).unwrap(), b"0");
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

/// What a turn that does a bit of everything leaves in the journal: the changes, whether the app
/// database is among them, and the files it could not keep.
#[cfg(unix)]
fn busy_turn(
    guard: impl FnOnce(&Path, &Path) -> TurnUndoGuard,
) -> (Vec<TurnFileDelta>, bool, Vec<Vec<String>>) {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, project, undo) = place();
    fs::create_dir_all(project.join("src/deep")).unwrap();
    fs::create_dir_all(project.join(".recode")).unwrap();
    for name in [
        "a",
        "b",
        "mode",
        "gone",
        "swapped",
        "src/kept",
        "src/deep/moved",
    ] {
        fs::write(project.join(name), format!("{name} before")).unwrap();
    }
    fs::write(project.join(".recode/app-db.json"), "{}").unwrap();
    fs::write(project.join("large"), "x".repeat(600 * 1024)).unwrap();
    fs::write(project.join("grows"), "small").unwrap();
    let guard = guard(&project, &undo);
    // Long enough for the slowest clock of a common file system.
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(project.join("a"), "a after!").unwrap();
    // Written again with what it held: no change.
    fs::write(project.join("b"), "b before").unwrap();
    fs::set_permissions(project.join("mode"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_file(project.join("gone")).unwrap();
    // Another file under the old name, with the same size.
    fs::write(project.join("next"), "swapped behind").unwrap();
    fs::rename(project.join("next"), project.join("swapped")).unwrap();
    fs::rename(project.join("src/deep/moved"), project.join("src/moved")).unwrap();
    fs::write(project.join(".recode/app-db.json"), "[]").unwrap();
    fs::write(project.join("large"), "y".repeat(600 * 1024)).unwrap();
    fs::write(project.join("grows"), "z".repeat(600 * 1024)).unwrap();
    drop(guard);
    let journal = read_journal(&project_bucket_dir(&undo, &project)).unwrap();
    let missed: Vec<_> = journal
        .missed
        .into_iter()
        .map(|missed| missed.files)
        .collect();
    let entry = journal.undo_stack.into_iter().next().unwrap();
    (entry.files, entry.touches_app_db, missed)
}

#[cfg(unix)]
#[test]
fn a_turn_records_what_changed_and_nothing_else() {
    let (files, app_db, missed) =
        busy_turn(|project, undo| TurnUndoGuard::capture(project, undo, "a turn"));
    let digest = |text: &str| Some(sha256_hex(text.as_bytes()));
    let changed: Vec<_> = files
        .iter()
        .map(|file| {
            (
                file.path.as_str(),
                file.before_blob.clone(),
                file.after_blob.clone(),
            )
        })
        .collect();
    assert_eq!(
        changed,
        [
            (".recode/app-db.json", digest("{}"), digest("[]")),
            ("a", digest("a before"), digest("a after!")),
            ("gone", digest("gone before"), None),
            ("src/deep/moved", digest("src/deep/moved before"), None),
            ("src/moved", None, digest("src/deep/moved before")),
            (
                "swapped",
                digest("swapped before"),
                digest("swapped behind")
            ),
        ]
    );
    assert!(app_db);
    assert_eq!(missed, [["grows", "large"]]);
}

#[test]
fn undo_restores_all_edited_files_beyond_1500_when_captured_before_edit() {
    let (_tmp, project, undo) = place();
    let total = MAX_WORKSPACE_FILES + 50;
    for i in 0..total {
        fs::write(project.join(format!("f{i:05}.txt")), format!("orig-{i}")).unwrap();
    }
    let far_edit_a = format!("f{:05}.txt", MAX_WORKSPACE_FILES + 5);
    let far_edit_b = format!("f{:05}.txt", MAX_WORKSPACE_FILES + 30);
    let far_delete = format!("f{:05}.txt", MAX_WORKSPACE_FILES + 40);
    let far_create = format!("f{:05}.txt", total + 5);

    let mut guard = TurnUndoGuard::capture(&project, &undo, "edit in large project");
    // Inside initial 1,500-file snapshot
    guard.capture_before_edit("f00000.txt");
    fs::write(project.join("f00000.txt"), "new-0").unwrap();
    // Beyond 1,500-file snapshot: edit twice (first capture must preserve original bytes!)
    guard.capture_before_edit(&far_edit_a);
    fs::write(project.join(&far_edit_a), "mid-a").unwrap();
    guard.capture_before_edit(&far_edit_a);
    fs::write(project.join(&far_edit_a), "new-a").unwrap();
    // Second far edit via absolute path
    let abs_b = project.join(&far_edit_b);
    guard.capture_before_edit(abs_b.to_str().unwrap());
    fs::write(&abs_b, "new-b").unwrap();
    // Delete beyond 1,500
    guard.capture_before_edit(&far_delete);
    fs::remove_file(project.join(&far_delete)).unwrap();
    // Create brand-new file beyond 1,500
    guard.capture_before_edit(&far_create);
    fs::write(project.join(&far_create), "created").unwrap();
    drop(guard);

    let undone = undo_with_base(&project, &undo, None).unwrap();
    assert!(
        undone.missed.is_empty(),
        "expected zero missed files, got {:?}",
        undone.missed
    );
    assert_eq!(undone.files_changed.len(), 5);
    assert_eq!(
        fs::read_to_string(project.join("f00000.txt")).unwrap(),
        "orig-0"
    );
    assert_eq!(
        fs::read_to_string(project.join(&far_edit_a)).unwrap(),
        format!("orig-{}", MAX_WORKSPACE_FILES + 5)
    );
    assert_eq!(
        fs::read_to_string(project.join(&far_edit_b)).unwrap(),
        format!("orig-{}", MAX_WORKSPACE_FILES + 30)
    );
    assert_eq!(
        fs::read_to_string(project.join(&far_delete)).unwrap(),
        format!("orig-{}", MAX_WORKSPACE_FILES + 40)
    );
    assert!(!project.join(&far_create).exists());

    // Redo puts all 5 back cleanly.
    redo_with_base(&project, &undo).unwrap();
    assert_eq!(
        fs::read_to_string(project.join(&far_edit_a)).unwrap(),
        "new-a"
    );
    assert_eq!(
        fs::read_to_string(project.join(&far_create)).unwrap(),
        "created"
    );
    assert!(!project.join(&far_delete).exists());
}

#[test]
fn missed_text_names_snapshot_file_and_size_limits() {
    let text = missed_text(&["f01600.txt".to_owned()]).unwrap();
    assert!(text.contains("1,500-file"), "{text}");
    assert!(text.contains("16 MB"), "{text}");
    assert!(text.contains("512 KB"), "{text}");
}

/// The names in a folder.
fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap().flatten();
    let mut names: Vec<String> = entries
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Most disks of a Mac find `README.md` by this name too. Elsewhere it is a new file.
#[test]
fn a_file_that_is_named_in_another_spelling_goes_back() {
    for is_a_turn in [true, false] {
        let (_tmp, project, undo) = place();
        fs::write(project.join("README.md"), "before").unwrap();
        let mut guard = match is_a_turn {
            true => TurnUndoGuard::capture(&project, &undo, "say it better"),
            false => TurnUndoGuard::of_files(&project, &undo, "a branch", &["readme.md".into()]),
        };
        guard.capture_before_edit("readme.md");
        fs::write(project.join("readme.md"), "after").unwrap();
        drop(guard);
        let is = names(&project);
        undo_with_base(&project, &undo, None).unwrap();
        assert_eq!(names(&project), ["README.md"]);
        let text = || fs::read_to_string(project.join("README.md")).unwrap();
        assert_eq!(text(), "before");
        redo_with_base(&project, &undo).unwrap();
        assert_eq!(names(&project), is);
        let now = fs::read_to_string(project.join("readme.md")).unwrap();
        assert_eq!(now, "after");
    }
}

#[test]
fn a_folder_with_another_spelling_gets_its_own_back() {
    let (_tmp, project, undo) = place();
    fs::create_dir(project.join("src")).unwrap();
    fs::write(project.join("src/lib.rs"), "before").unwrap();
    let files = ["Src/lib.rs", "src/lib.rs"].map(PathBuf::from);
    let guard = TurnUndoGuard::of_files(&project, &undo, "a branch", &files);
    fs::rename(project.join("src"), project.join("Src")).unwrap();
    fs::write(project.join("Src/lib.rs"), "after").unwrap();
    drop(guard);
    // Where a disk tells the two names apart, a folder without files is left behind.
    let is_one = project.join("SRC").exists();
    let text = |folder: &str| fs::read_to_string(project.join(folder).join("lib.rs")).ok();
    let proves = |name: &str, other: &str, content: &str| {
        assert_eq!(text(name).as_deref(), Some(content));
        match is_one {
            true => assert_eq!(names(&project), [name]),
            false => assert_eq!(text(other), None),
        }
    };
    undo_with_base(&project, &undo, None).unwrap();
    proves("src", "Src", "before");
    redo_with_base(&project, &undo).unwrap();
    proves("Src", "src", "after");
}
