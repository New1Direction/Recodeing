//! What the routes cannot bring about: a rewind stops, and putting the files back fails too.

mod bits;
mod fill;
mod full_disk;
mod kinds;
mod races;
mod unreadable;

use super::moments::{Moment, act};
use super::{Modes, Plan, SnapshotError, Store, go, plan, save, unchanged};
use recode_core::Coded;
use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn write(file: &Path, text: &str) {
    std::fs::write(file, text).unwrap();
}

fn set_mode(file: &Path, mode: u32) {
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn mode(file: &Path) -> u32 {
    std::fs::metadata(file).unwrap().permissions().mode() & 0o777
}

/// Put back the first `done` steps of a rewind.
async fn put_back(store: &Store, plan: &Plan, done: usize) -> super::NotBack {
    let mut places = super::place::Places::new(store.project(), plan);
    super::go::put_back(store, &plan.steps[..done], &mut places).await
}

/// The names in a folder.
fn names(folder: &Path) -> Vec<String> {
    let listed = std::fs::read_dir(folder).unwrap();
    let mut names: Vec<String> = listed
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A project with `files`, and its store.
async fn project_with(dir: &Path, files: &[(&str, &str)]) -> (PathBuf, Store) {
    let project = dir.join("project");
    std::fs::create_dir_all(project.join("locked")).unwrap();
    let made = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&project)
        .status();
    assert!(made.unwrap().success());
    for (name, text) in files {
        write(&project.join(name), text);
    }
    let store = Store::open(&dir.join("data"), &project).await.unwrap();
    (project, store)
}

fn read(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap()
}

/// Have the disk be full when the file `name` is written for the `time`th time.
fn full_disk_at(name: &'static str, mut time: usize) {
    act(move |moment, path| {
        if (moment, path) == (Moment::Writing, Path::new(name)) {
            time -= 1;
            if time == 0 {
                return Err(std::io::ErrorKind::StorageFull.into());
            }
        }
        Ok(())
    });
}

#[tokio::test]
async fn files_that_could_not_be_put_back_are_named() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store, plan) = stopped(dir.path(), &["a", "b", "c"], 0).await;
    let locked = project.join("locked");
    std::fs::rename(project.join("c"), locked.join("c")).unwrap();
    // `c` is gone, so it fails, and `a` cannot be written a second time.
    full_disk_at("a", 2);
    let error = go(&store, &plan).await.unwrap_err();
    assert!(matches!(error, SnapshotError::HalfWay(..)), "{error}");
    assert_eq!(error.code(), "rewind_half_way");
    let said = error.to_string();
    assert!(said.contains("stopped half way: `c`"), "{said}");
    let left = "Not all files could be put back as they were. Not put back (1): `a`.";
    assert!(said.ends_with(left), "{said}");
    assert_eq!(read(&project.join("a")), "one\nand more\n", "written");
    assert_eq!(read(&project.join("b")), "two\n", "put back");
    let there = [".git", "a", "b", "locked"];
    assert_eq!(names(&project), there, "nothing beside them");
}

#[test]
fn a_message_names_ten_files_and_counts_the_others() {
    let files = |count: u32| -> Vec<PathBuf> { (0..count).map(|n| n.to_string().into()).collect() };
    assert_eq!(super::go::names(&files(2)), "`0`, `1`");
    let said = super::go::names(&files(12));
    assert!(said.ends_with("`9` and 2 more"), "{said}");
}

/// A rewind of `files` from "two" to "one" that wrote the first `done` of them and then stopped.
async fn stopped(dir: &Path, files: &[&str], done: usize) -> (PathBuf, Store, Plan) {
    let ones: Vec<(&str, &str)> = files
        .iter()
        .map(|name| (*name, "one\nand more\n"))
        .collect();
    let (project, store) = project_with(dir, &ones).await;
    for name in files {
        // Not what the umask of whoever runs the tests gives.
        set_mode(&project.join(name), 0o644);
    }
    let saved = save(&store, &[]).await.unwrap();
    for name in files {
        write(&project.join(name), "two\n");
    }
    let plan = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
    let steps: Vec<&Path> = plan.steps.iter().map(|step| step.path.as_path()).collect();
    assert_eq!(steps, files.iter().map(Path::new).collect::<Vec<_>>());
    for name in &files[..done] {
        write(&project.join(name), "one\nand more\n");
    }
    (project, store, plan)
}

#[tokio::test]
async fn only_what_the_rewind_wrote_is_put_back() {
    let dir = tempfile::tempdir().unwrap();
    let files = ["brought.txt", "taken.txt", "written.txt"];
    let (project, store) = project_with(dir.path(), &files.map(|name| (name, "one\n"))).await;
    let saved = save(&store, &[]).await.unwrap();
    for name in ["taken.txt", "written.txt"] {
        write(&project.join(name), "two\n");
    }
    std::fs::remove_file(project.join("brought.txt")).unwrap();
    write(&project.join("other.txt"), "two\n");
    let plan = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();

    // The rewind wrote all three, and somebody else wrote these after it.
    for name in files {
        write(&project.join(name), "one\n");
    }
    write(&project.join("taken.txt"), "an hour of work\n");
    write(&project.join("other.txt"), "an hour of work\n");

    let left = put_back(&store, &plan, files.len()).await;
    assert_eq!(left.0, [Path::new("taken.txt")]);
    assert_eq!(read(&project.join("written.txt")), "two\n");
    assert!(!project.join("brought.txt").exists());
    assert_eq!(read(&project.join("taken.txt")), "an hour of work\n");
    assert_eq!(read(&project.join("other.txt")), "an hour of work\n");
}

#[tokio::test]
async fn a_file_that_somebody_deleted_or_shortened_since_is_not_put_back() {
    let files = ["a", "b", "c"];
    for (what, text) in [
        ("deleted", None),
        ("emptied", Some("")),
        ("cut", Some("one\n")),
    ] {
        // The rewind had written the first two, and never came to the third.
        for theirs in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            let (project, store, plan) = stopped(dir.path(), &files, 2).await;
            let file = project.join(files[theirs]);
            match text {
                Some(text) => write(&file, text),
                None => std::fs::remove_file(&file).unwrap(),
            }
            let left = put_back(&store, &plan, 2).await;
            // The third is not one that the rewind has to answer for.
            let named = match theirs {
                1 => vec![PathBuf::from("b")],
                _ => Vec::new(),
            };
            assert_eq!(left.0, named, "{what} by somebody");
            let there = std::fs::read_to_string(&file).ok();
            assert_eq!(there.as_deref(), text, "{what} by somebody, file {theirs}");
            assert_eq!(read(&project.join("a")), "two\n", "the rewind's own");
        }
    }
}

#[tokio::test]
async fn a_file_that_somebody_made_private_since_is_not_put_back() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store, plan) = stopped(dir.path(), &["a", "b"], 2).await;
    set_mode(&project.join("b"), 0o600);
    let left = put_back(&store, &plan, 2).await;
    assert_eq!(left.0, [Path::new("b")]);
    assert_eq!(read(&project.join("a")), "two\n");
    assert_eq!(read(&project.join("b")), "one\nand more\n");
    assert_eq!(mode(&project.join("b")), 0o600);
}

#[tokio::test]
async fn files_that_are_put_back_have_the_permission_bits_they_had() {
    let dir = tempfile::tempdir().unwrap();
    let modes = [("group", 0o664), ("private", 0o600), ("read-only", 0o444)];
    let names_and_text = modes.map(|(name, _)| (name, "one\n"));
    let (project, store) = project_with(dir.path(), &names_and_text).await;
    write(&project.join("locked/z"), "one\n");
    write(&project.join("same"), "one\n");
    let saved = save(&store, &[]).await.unwrap();
    for (name, mode) in modes {
        write(&project.join(name), "two\n");
        set_mode(&project.join(name), mode);
    }
    set_mode(&project.join("same"), 0o600);
    write(&project.join("locked/z"), "two\n");
    let mut plan = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
    // The one that fails comes last.
    plan.steps
        .sort_by_key(|step| step.path.starts_with("locked"));

    set_mode(&project.join("locked"), 0o555);
    let error = go(&store, &plan).await.unwrap_err();
    set_mode(&project.join("locked"), 0o755);
    assert!(matches!(error, SnapshotError::PutBack(_)), "{error}");
    for (name, wanted) in modes {
        assert_eq!(read(&project.join(name)), "two\n");
        assert_eq!(mode(&project.join(name)), wanted, "{name}");
    }
    assert_eq!(mode(&project.join("same")), 0o600);
    assert_eq!(names(&project.join("locked")), ["z"], "nothing beside it");
}

#[tokio::test]
async fn a_file_that_fails_leaves_what_was_there_and_nothing_beside_it() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store, plan) = stopped(dir.path(), &["a", "b", "c"], 0).await;
    // Somebody makes a folder in its place after the last look.
    std::fs::remove_file(project.join("b")).unwrap();
    std::fs::create_dir(project.join("b")).unwrap();
    write(&project.join("b/mine"), "only copy\n");
    let error = go(&store, &plan).await.unwrap_err();
    assert!(matches!(error, SnapshotError::PutBack(_)), "{error}");
    assert!(error.to_string().contains("`b`"), "{error}");
    assert_eq!(read(&project.join("a")), "two\n", "put back");
    assert_eq!(read(&project.join("b/mine")), "only copy\n");
    assert_eq!(read(&project.join("c")), "two\n", "never written");
    assert_eq!(names(&project), [".git", "a", "b", "c", "locked"]);
}

#[tokio::test]
async fn new_permission_bits_right_before_a_rewind_stop_it() {
    let dir = tempfile::tempdir().unwrap();
    // Start early in a second, so that the file is written and gets new bits in the same one.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let rest = 1000 - u64::from(now.unwrap().subsec_millis());
    tokio::time::sleep(std::time::Duration::from_millis(rest)).await;
    let (project, store, plan) = stopped(dir.path(), &["a", "b"], 0).await;
    unchanged(&store, &plan).unwrap();
    set_mode(&project.join("b"), 0o600);
    let error = unchanged(&store, &plan).unwrap_err();
    assert_eq!(error.code(), "files_changing", "{error}");
}

/// A note that cannot be read says nothing about a file.
#[tokio::test]
async fn a_file_without_a_note_of_its_permission_bits_is_for_the_person_alone() {
    let dir = tempfile::tempdir().unwrap();
    let files = [("gone", "one\n"), ("there", "one\n")];
    let (project, store) = project_with(dir.path(), &files).await;
    let saved = save(&store, &[]).await.unwrap();
    std::fs::remove_file(project.join("gone")).unwrap();
    write(&project.join("there"), "two\n");
    set_mode(&project.join("there"), 0o640);
    let none = Modes::default();
    let plan = plan(&store, &saved.tree, &none, None).await.unwrap();
    go(&store, &plan).await.unwrap();
    assert_eq!(mode(&project.join("gone")), 0o600);
    assert_eq!(mode(&project.join("there")), 0o640, "as it was");
}
