//! Files and folders that may not be read. They are left out and named, and never taken for deleted or
//! for unchanged. As an administrator, who may read everything, there is nothing to see here.

use super::*;

/// A project in which `kept` and `gone` were "one" at the checkpoint, and `folder/file` too.
async fn with_a_checkpoint(dir: &Path) -> (PathBuf, Store, super::super::Saved) {
    let (project, store) = project_with(dir, &[("kept", "one\n"), ("gone", "one\n")]).await;
    std::fs::create_dir(project.join("folder")).unwrap();
    write(&project.join("folder/file"), "one\n");
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", "one"]] {
        git(&project, args);
    }
    let saved = save(&store, &[]).await.unwrap();
    assert!(saved.unreadable.is_empty());
    (project, store, saved)
}

fn git(project: &Path, args: &[&str]) {
    let who = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
    let mut git = std::process::Command::new("git");
    let ran = git.args(who).args(args).current_dir(project).status();
    assert!(ran.unwrap().success(), "git {args:?}");
}

async fn held(store: &Store, tree: &str) -> String {
    let names = store.git(&["ls-tree", "-r", "--name-only", tree]).await;
    String::from_utf8(names.unwrap()).unwrap()
}

#[tokio::test]
async fn a_new_file_that_cannot_be_read_stops_neither_a_checkpoint_nor_a_rewind() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store, saved) = with_a_checkpoint(dir.path()).await;
    let lock = project.join("db.lock");
    write(&lock, "x");
    set_mode(&lock, 0o000);
    write(&project.join("kept"), "two\n");

    let second = save(&store, &[]).await.unwrap();
    assert_eq!(second.unreadable, [Path::new("db.lock")]);
    let left_out = &second.left_out;
    assert!(left_out.is_empty(), "it is among those that cannot be read");
    assert_eq!(
        held(&store, &second.tree).await,
        "folder/file\ngone\nkept\n"
    );

    let plan = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
    assert_eq!(plan.before.unreadable, [Path::new("db.lock")]);
    assert_eq!(plan.left_alone, 0);
    unchanged(&store, &plan).unwrap();
    go(&store, &plan).await.unwrap();
    assert_eq!(read(&project.join("kept")), "one\n");
    assert_eq!(mode(&lock), 0o000);
    set_mode(&lock, 0o600);
    assert_eq!(read(&lock), "x");
}

#[tokio::test]
async fn a_tracked_file_that_cannot_be_read_is_named_and_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store, saved) = with_a_checkpoint(dir.path()).await;
    let file = project.join("gone");
    for name in ["gone", "kept"] {
        write(&project.join(name), "two\n");
    }
    set_mode(&file, 0o000);

    let second = save(&store, &[]).await.unwrap();
    assert_eq!(second.unreadable, [Path::new("gone")]);
    assert_eq!(held(&store, &second.tree).await, "folder/file\nkept\n");

    // It is in the checkpoint, and what is there now cannot be saved first.
    let back = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
    assert_eq!(back.before.unreadable, [Path::new("gone")]);
    assert_eq!((back.written(), back.removed()), (1, 0), "only `kept`");
    go(&store, &back).await.unwrap();
    assert_eq!(read(&project.join("kept")), "one\n");
    assert_eq!(mode(&file), 0o000);

    // A checkpoint without it does not say that it was not there.
    let undo = plan(
        &store,
        &back.before.tree,
        &back.before.modes,
        Some(&saved.tree),
    );
    let undo = undo.await.unwrap();
    assert_eq!((undo.written(), undo.removed()), (1, 0));
    go(&store, &undo).await.unwrap();
    set_mode(&file, 0o600);
    assert_eq!(read(&file), "two\n");
}

#[tokio::test]
async fn a_folder_that_cannot_be_opened_is_named_once_and_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store, saved) = with_a_checkpoint(dir.path()).await;
    let folder = project.join("folder");
    write(&folder.join("file"), "two\n");
    write(&folder.join("new"), "two\n");
    write(&project.join("kept"), "two\n");
    set_mode(&folder, 0o000);

    let second = save(&store, &[]).await.unwrap();
    assert_eq!(second.unreadable, [Path::new("folder")]);
    assert_eq!(second.unreadable[0].to_str(), Some("folder/"));
    assert_eq!(held(&store, &second.tree).await, "gone\nkept\n");
    let plan = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
    assert_eq!((plan.written(), plan.removed()), (1, 0), "only `kept`");
    unchanged(&store, &plan).unwrap();
    go(&store, &plan).await.unwrap();
    assert_eq!(read(&project.join("kept")), "one\n");
    set_mode(&folder, 0o755);
    assert_eq!(read(&folder.join("file")), "two\n");
    assert_eq!(read(&folder.join("new")), "two\n");
}

/// Git names a folder as seen from the top of the repository.
#[tokio::test]
async fn a_folder_that_cannot_be_opened_is_named_as_seen_from_the_open_project() {
    let dir = tempfile::tempdir().unwrap();
    let (project, _, _) = with_a_checkpoint(dir.path()).await;
    let below = project.join("folder");
    std::fs::create_dir(below.join("closed")).unwrap();
    write(&below.join("closed/new"), "one\n");
    let store = Store::open(&dir.path().join("data"), &below).await.unwrap();
    set_mode(&below.join("closed"), 0o000);
    let saved = save(&store, &[]).await;
    set_mode(&below.join("closed"), 0o755);
    assert_eq!(saved.unwrap().unreadable, [Path::new("closed")]);
}
