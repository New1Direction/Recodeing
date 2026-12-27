//! No room for more. Nothing is mounted for that: a limit on the size of a file that a process may write
//! stands for a full disk, or the write is made to fail at an exact moment.

use super::*;
use std::process::Command;

/// Names the folder for a test that runs once more in a process of its own.
const CHILD: &str = "RECODE_TEST_FULL_DISK";
const TOO_LARGE: usize = 400_000;

/// Text that does not become shorter when Git packs it.
fn random_text(length: usize) -> String {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let hex = std::iter::repeat_with(|| {
        // Xorshift.
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        format!("{state:016x}")
    });
    hex.take(length / 16).collect()
}

/// Run `test` again with `dir`, in a process that, like every program it starts, can write no file larger
/// than about 64 KiB.
fn in_little_room(test: &str, dir: &Path) {
    let test = format!("{}::{test}", module_path!());
    let (_, test) = test.split_once("::").unwrap();
    let ran = Command::new("sh")
        // Without the signal, a write that is too large is an error.
        .args(["-c", "trap '' XFSZ; ulimit -f 128; exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, dir)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stdout);
    let error = String::from_utf8_lossy(&ran.stderr);
    assert!(said.contains("1 passed"), "{said}{error}");
}

fn child() -> Option<PathBuf> {
    std::env::var_os(CHILD).map(PathBuf::from)
}

#[tokio::test]
async fn a_checkpoint_for_which_there_is_no_room_is_refused_and_the_next_one_is_whole() {
    if let Some(dir) = child() {
        let store = Store::open(&dir.join("data"), &dir.join("project"))
            .await
            .unwrap();
        let error = save(&store, &[]).await.unwrap_err();
        assert_eq!(error.code(), "snapshot_failed", "{error}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (project, store) = project_with(dir.path(), &[("small", "one\n")]).await;
    let first = save(&store, &[]).await.unwrap();
    let large = random_text(TOO_LARGE);
    write(&project.join("large"), &large);
    write(&project.join("small"), "two\n");
    drop(store);
    in_little_room(
        "a_checkpoint_for_which_there_is_no_room_is_refused_and_the_next_one_is_whole",
        dir.path(),
    );
    assert_eq!(read(&project.join("small")), "two\n");

    let store = Store::open(&dir.path().join("data"), &project)
        .await
        .unwrap();
    let second = save(&store, &[]).await.unwrap();
    std::fs::remove_file(project.join("large")).unwrap();
    for (saved, small) in [(&first, "one\n"), (&second, "two\n")] {
        let plan = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
        go(&store, &plan).await.unwrap();
        assert_eq!(read(&project.join("small")), small);
    }
    assert_eq!(read(&project.join("large")), large);
}

#[tokio::test]
async fn a_rewind_for_which_there_is_no_room_changes_nothing() {
    if let Some(dir) = child() {
        let store = Store::open(&dir.join("data"), &dir.join("project"))
            .await
            .unwrap();
        let tree = std::fs::read_to_string(dir.join("tree")).unwrap();
        let none = Modes::default();
        let plan = plan(&store, &tree, &none, None).await.unwrap();
        assert_eq!(plan.written(), 2);
        let error = go(&store, &plan).await.unwrap_err();
        assert_eq!(error.code(), "rewind_failed", "{error}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (project, store) = project_with(dir.path(), &[("a", "one\n")]).await;
    write(&project.join("large"), &random_text(TOO_LARGE));
    let saved = save(&store, &[]).await.unwrap();
    write(&dir.path().join("tree"), &saved.tree);
    write(&project.join("a"), "two\n");
    write(&project.join("large"), "two\n");
    drop(store);
    in_little_room(
        "a_rewind_for_which_there_is_no_room_changes_nothing",
        dir.path(),
    );
    assert_eq!(read(&project.join("a")), "two\n");
    assert_eq!(read(&project.join("large")), "two\n");
    assert_eq!(names(&project), [".git", "a", "large", "locked"]);
}

/// A part of the file is written, and then the disk is full.
#[tokio::test]
async fn a_file_that_is_written_in_part_is_not_left_beside_its_place() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store, plan) = stopped(dir.path(), &["a", "b", "c"], 0).await;
    let folder = project.clone();
    act(move |moment, path| match (moment, path.to_str()) {
        (Moment::Written, Some("b")) => {
            let beside = names(&folder)
                .into_iter()
                .any(|name| name.starts_with(".recode-"));
            assert!(beside, "it is there at this moment");
            Err(std::io::ErrorKind::StorageFull.into())
        }
        _ => Ok(()),
    });
    let error = go(&store, &plan).await.unwrap_err();
    assert!(matches!(error, SnapshotError::PutBack(_)), "{error}");
    for name in ["a", "b", "c"] {
        assert_eq!(read(&project.join(name)), "two\n");
    }
    assert_eq!(names(&project), [".git", "a", "b", "c", "locked"]);
}
