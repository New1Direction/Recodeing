//! Permission bits beyond "may be read, written and run", and those of folders.

use super::*;

fn all_bits(file: &Path) -> u32 {
    std::fs::metadata(file).unwrap().permissions().mode() & 0o7777
}

fn make_folder(folder: &Path, bits: u32) {
    std::fs::create_dir(folder).unwrap();
    set_mode(folder, bits);
}

/// Go back to `saved`, as the dashboard does: by the note that the checkpoint has.
async fn go_back(store: &Store, saved: &super::super::Saved) -> Plan {
    let modes = Modes::from_note(&saved.modes.note());
    let plan = plan(store, &saved.tree, &modes, None).await.unwrap();
    go(store, &plan).await.unwrap();
    plan
}

#[tokio::test]
async fn a_file_comes_back_with_its_special_permission_bits() {
    let dir = tempfile::tempdir().unwrap();
    let given = [
        ("group", 0o2755),
        ("person", 0o4755),
        ("sticky", 0o1644),
        ("usual", 0o644),
    ];
    let files = given.map(|(name, _)| (name, "one\n"));
    let (project, store) = project_with(dir.path(), &files).await;
    for (name, bits) in given {
        set_mode(&project.join(name), bits);
        assert_eq!(all_bits(&project.join(name)), bits, "{name} is given them");
    }
    let saved = save(&store, &[]).await.unwrap();
    for (name, _) in given {
        write(&project.join(name), "two\n");
        set_mode(&project.join(name), 0o600);
    }
    std::fs::remove_file(project.join("group")).unwrap();
    go_back(&store, &saved).await;
    for (name, bits) in given {
        assert_eq!(read(&project.join(name)), "one\n");
        assert_eq!(all_bits(&project.join(name)), bits, "{name}");
    }
}

/// 1.31.0 and earlier noted three digits, whatever the file had.
#[tokio::test]
async fn a_checkpoint_that_does_not_know_special_permission_bits_does_not_take_them_away() {
    let dir = tempfile::tempdir().unwrap();
    let files = [("same", "one\n"), ("edited", "one\n")];
    let (project, store) = project_with(dir.path(), &files).await;
    for (name, _) in files {
        set_mode(&project.join(name), 0o2755);
    }
    let saved = save(&store, &[]).await.unwrap();
    write(&project.join("edited"), "two\n");
    set_mode(&project.join("edited"), 0o2755);
    let old = Modes::from_note("755 -\n");
    let plan = plan(&store, &saved.tree, &old, None).await.unwrap();
    assert_eq!(plan.written(), 1, "only the edited one");
    go(&store, &plan).await.unwrap();
    for (name, _) in files {
        assert_eq!(all_bits(&project.join(name)), 0o2755, "{name}");
    }
}

#[tokio::test]
async fn a_folder_that_was_gone_is_as_private_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store) = project_with(dir.path(), &[]).await;
    let folders = [
        ("private", 0o700),
        ("private/group", 0o750),
        ("usual", 0o755),
        ("also", 0o755),
        ("shared", 0o2775),
    ];
    for (folder, bits) in folders {
        make_folder(&project.join(folder), bits);
        write(&project.join(folder).join("file"), "one\n");
    }
    let saved = save(&store, &[]).await.unwrap();
    for folder in ["private", "usual", "also", "shared"] {
        std::fs::remove_dir_all(project.join(folder)).unwrap();
    }
    go_back(&store, &saved).await;
    for (folder, bits) in folders {
        assert_eq!(read(&project.join(folder).join("file")), "one\n");
        assert_eq!(all_bits(&project.join(folder)), bits, "{folder}");
    }
}

/// Nothing can be written into it once it has its bits back.
#[tokio::test]
async fn a_folder_that_nobody_may_write_to_comes_back_with_all_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store) = project_with(dir.path(), &[]).await;
    let folder = project.join("fixed");
    make_folder(&folder, 0o755);
    write(&folder.join("a"), "one\n");
    write(&folder.join("b"), "one\n");
    set_mode(&folder, 0o555);
    let saved = save(&store, &[]).await.unwrap();
    set_mode(&folder, 0o755);
    std::fs::remove_dir_all(&folder).unwrap();
    go_back(&store, &saved).await;
    let bits = all_bits(&folder);
    set_mode(&folder, 0o755);
    assert_eq!(bits, 0o555);
    assert_eq!(names(&folder), ["a", "b"]);
}

/// Checkpoints of 1.31.0 and earlier say nothing about folders.
#[tokio::test]
async fn a_folder_of_which_nothing_is_known_is_for_the_person_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store) = project_with(dir.path(), &[]).await;
    make_folder(&project.join("folder"), 0o755);
    write(&project.join("folder/file"), "one\n");
    let saved = save(&store, &[]).await.unwrap();
    std::fs::remove_dir_all(project.join("folder")).unwrap();
    let note = saved.modes.note();
    let old: String = note
        .lines()
        .filter(|line| !line.starts_with('d'))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_ne!(note, old);
    let plan = plan(&store, &saved.tree, &Modes::from_note(&old), None)
        .await
        .unwrap();
    go(&store, &plan).await.unwrap();
    assert_eq!(all_bits(&project.join("folder")), 0o700);
}

#[tokio::test]
async fn a_stopped_rewind_takes_its_folders_away_and_leaves_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store) = project_with(dir.path(), &[("z", "one\n")]).await;
    for folder in ["made", "there"] {
        make_folder(&project.join(folder), 0o755);
        write(&project.join(folder).join("file"), "one\n");
    }
    let saved = save(&store, &[]).await.unwrap();
    std::fs::remove_dir_all(project.join("made")).unwrap();
    // This one is empty, and somebody's all the same.
    std::fs::remove_file(project.join("there/file")).unwrap();
    write(&project.join("z"), "two\n");
    let plan = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
    full_disk_at("z", 1);
    let error = go(&store, &plan).await.unwrap_err();
    assert!(matches!(error, SnapshotError::PutBack(_)), "{error}");
    assert_eq!(names(&project), [".git", "locked", "there", "z"]);
    assert_eq!(names(&project.join("there")), [""; 0]);
}

/// A folder that a rewind brought goes away with its files when that rewind is undone.
#[tokio::test]
async fn a_folder_that_was_taken_away_is_put_back_as_private_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store) = project_with(dir.path(), &[]).await;
    let copy = save(&store, &[]).await.unwrap();
    for folder in ["a", "b"] {
        make_folder(&project.join(folder), 0o700);
        write(&project.join(folder).join("file"), "one\n");
    }
    let brought = save(&store, &[]).await.unwrap();
    let undo = plan(&store, &copy.tree, &copy.modes, Some(&brought.tree));
    let undo = undo.await.unwrap();
    assert_eq!(undo.removed(), 2);
    full_disk_at("b/file", 1);
    let error = go(&store, &undo).await.unwrap_err();
    assert!(matches!(error, SnapshotError::PutBack(_)), "{error}");
    assert_eq!(read(&project.join("a/file")), "one\n");
    assert_eq!(all_bits(&project.join("a")), 0o700);
}
