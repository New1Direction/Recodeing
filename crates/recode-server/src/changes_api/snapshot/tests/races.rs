//! Something else writes to the files that a rewind is at. Each edit happens at an exact moment
//! ([`Moment`]), so nothing here depends on how fast the computer is.

use super::*;
use std::io::ErrorKind;
use std::time::{Duration, SystemTime};

const MINE: &str = "an hour of work\n";

/// Whether the disk can have two files change places.
#[derive(Clone, Copy, Debug)]
enum Disk {
    Swaps,
    CannotSwap,
}

const DISKS: [Disk; 2] = [Disk::Swaps, Disk::CannotSwap];

/// Have `edit` happen once, when the file `name` is at `moment`.
fn meanwhile(disk: Disk, moment: Moment, name: &'static str, edit: impl FnOnce() + 'static) {
    let mut edit = Some(edit);
    act(move |now, path| {
        if (now, path) == (moment, Path::new(name))
            && let Some(edit) = edit.take()
        {
            edit();
        }
        match (disk, now) {
            (Disk::CannotSwap, Moment::Swapping) => Err(ErrorKind::Unsupported.into()),
            _ => Ok(()),
        }
    });
}

/// Which moments of a file come before something takes its place.
const BEFORE: [Moment; 2] = [Moment::Writing, Moment::Looked];

/// The files in the project that are not in their place yet, or no longer.
fn beside(project: &Path) -> Vec<String> {
    let mut names = names(project);
    names.retain(|name| name.starts_with(".recode-"));
    names
}

/// A write as an editor does it that gives the file the time it had, like `cp -p` and `rsync -t`.
fn write_with_the_same_time(file: &Path, text: &str) {
    let was = std::fs::metadata(file).unwrap().modified().unwrap();
    write(file, text);
    set_time(file, was);
}

fn set_time(file: &Path, time: SystemTime) {
    let file = std::fs::OpenOptions::new().write(true).open(file).unwrap();
    file.set_modified(time).unwrap();
}

#[tokio::test]
async fn an_edit_while_a_rewind_writes_is_kept() {
    type Edit = fn(&Path);
    let edits: [(&str, Edit); 6] = [
        ("longer", |file| write(file, MINE)),
        ("as long, its time kept", |file| {
            write_with_the_same_time(file, "TWO\n")
        }),
        ("replaced", |file| {
            let new = file.with_file_name("new");
            write(&new, MINE);
            std::fs::rename(new, file).unwrap();
        }),
        ("made private", |file| set_mode(file, 0o600)),
        ("a link now", |file| {
            std::fs::remove_file(file).unwrap();
            std::os::unix::fs::symlink("a", file).unwrap();
        }),
        ("deleted", |file| std::fs::remove_file(file).unwrap()),
    ];
    for disk in DISKS {
        for moment in BEFORE {
            for (what, edit) in edits {
                let dir = tempfile::tempdir().unwrap();
                let (project, store, plan) = stopped(dir.path(), &["a", "b", "c"], 0).await;
                let file = project.join("b");
                let theirs = file.clone();
                let (tell, after) = std::sync::mpsc::channel();
                meanwhile(disk, moment, "b", move || {
                    edit(&theirs);
                    tell.send(what_is_at(&theirs)).unwrap();
                });
                let case = format!("{what}, {disk:?}, {moment:?}");
                let error = go(&store, &plan).await.expect_err(&case);
                assert!(
                    matches!(error, SnapshotError::PutBack(_)),
                    "{case}: {error}"
                );
                assert!(error.to_string().contains("`b`"), "{case}: {error}");
                assert_eq!(what_is_at(&file), after.recv().unwrap(), "{case}");
                assert_eq!(read(&project.join("a")), "two\n", "{case}: put back");
                assert_eq!(read(&project.join("c")), "two\n", "{case}: never written");
                assert_eq!(beside(&project), [""; 0], "{case}");
            }
        }
    }
}

/// Its text or where it leads to, and its permission bits. `None` when it is not there.
fn what_is_at(file: &Path) -> Option<(String, u32)> {
    let meta = file.symlink_metadata().ok()?;
    let text = match meta.is_symlink() {
        true => std::fs::read_link(file).unwrap().display().to_string(),
        false => read(file),
    };
    Some((text, meta.permissions().mode() & 0o7777))
}

#[tokio::test]
async fn a_file_made_while_a_rewind_writes_is_kept() {
    for disk in DISKS {
        for moment in BEFORE {
            let dir = tempfile::tempdir().unwrap();
            let files = [("a", "one\n"), ("gone", "one\n")];
            let (project, store) = project_with(dir.path(), &files).await;
            let saved = save(&store, &[]).await.unwrap();
            write(&project.join("a"), "two\n");
            let new = project.join("gone");
            std::fs::remove_file(&new).unwrap();
            let plan = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
            let theirs = new.clone();
            meanwhile(disk, moment, "gone", move || write(&theirs, MINE));
            let error = go(&store, &plan).await.unwrap_err();
            assert!(matches!(error, SnapshotError::PutBack(_)), "{error}");
            assert!(error.to_string().contains("`gone`"), "{error}");
            assert_eq!(read(&new), MINE, "{disk:?}, {moment:?}");
            assert_eq!(read(&project.join("a")), "two\n", "put back");
            assert_eq!(beside(&project), [""; 0]);
        }
    }
}

/// Going back to the copy that a rewind made removes the files which that rewind brought.
#[tokio::test]
async fn an_edit_right_before_a_file_is_removed_is_kept() {
    for moment in BEFORE {
        let dir = tempfile::tempdir().unwrap();
        let (project, store) = project_with(dir.path(), &[("brought", "one\n")]).await;
        let saved = save(&store, &[]).await.unwrap();
        let file = project.join("brought");
        std::fs::remove_file(&file).unwrap();
        let copy = save(&store, &[]).await.unwrap();
        write(&file, "one\n");
        let plan = plan(&store, &copy.tree, &copy.modes, Some(&saved.tree));
        let plan = plan.await.unwrap();
        assert_eq!(plan.removed(), 1);
        let theirs = file.clone();
        meanwhile(Disk::Swaps, moment, "brought", move || write(&theirs, MINE));
        let error = go(&store, &plan).await.unwrap_err();
        assert!(error.to_string().contains("`brought`"), "{error}");
        assert_eq!(read(&file), MINE, "{moment:?}");
        assert_eq!(beside(&project), [""; 0]);
    }
}

/// The first edit is moved aside, and the second one is made to what took its place.
#[tokio::test]
async fn of_two_edits_at_the_same_moment_both_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store, plan) = stopped(dir.path(), &["a", "b"], 0).await;
    let file = project.join("b");
    act(move |moment, path| {
        match (moment, path.to_str()) {
            (Moment::Looked, Some("b")) => write(&file, MINE),
            (Moment::Moved, Some("b")) => write(&file, "and another\n"),
            _ => {}
        }
        Ok(())
    });
    let error = go(&store, &plan).await.unwrap_err();
    assert_eq!(read(&project.join("a")), "two\n", "put back");
    let [other] = &beside(&project)[..] else {
        panic!("{error}: {:?}", names(&project));
    };
    let mut both = [read(&project.join("b")), read(&project.join(other))];
    both.sort();
    assert_eq!(both, [MINE, "and another\n"]);
    assert!(error.to_string().contains(other), "{error} names {other}");
}

/// Where files cannot change places, there is no file for a moment.
#[tokio::test]
async fn a_file_made_in_the_empty_place_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store, plan) = stopped(dir.path(), &["a", "b"], 0).await;
    let file = project.join("b");
    let theirs = file.clone();
    meanwhile(Disk::CannotSwap, Moment::Moved, "b", move || {
        assert!(!theirs.exists());
        write(&theirs, MINE);
    });
    let error = go(&store, &plan).await.unwrap_err();
    assert!(matches!(error, SnapshotError::PutBack(_)), "{error}");
    assert_eq!(read(&file), MINE, "{error}");
    assert_eq!(read(&project.join("a")), "two\n", "put back");
    assert_eq!(beside(&project), [""; 0]);
}

#[tokio::test]
async fn an_edit_while_files_are_put_back_is_kept_and_named() {
    for disk in DISKS {
        for moment in BEFORE {
            let dir = tempfile::tempdir().unwrap();
            let (project, store, plan) = stopped(dir.path(), &["a", "b", "c"], 0).await;
            let file = project.join("a");
            let mut times = 0;
            act(move |now, path| {
                match (now, path.to_str()) {
                    // First it is written, then put back.
                    (now, Some("a")) if now == moment => {
                        times += 1;
                        if times == 2 {
                            write(&file, MINE);
                        }
                    }
                    (Moment::Writing, Some("c")) => {
                        return Err(ErrorKind::StorageFull.into());
                    }
                    (Moment::Swapping, _) if matches!(disk, Disk::CannotSwap) => {
                        return Err(ErrorKind::Unsupported.into());
                    }
                    _ => {}
                }
                Ok(())
            });
            let error = go(&store, &plan).await.unwrap_err();
            assert_eq!(error.code(), "rewind_half_way", "{error}");
            let said = error.to_string();
            assert!(said.contains("`a`") && !said.contains("`b`"), "{said}");
            assert_eq!(read(&project.join("a")), MINE, "{disk:?}, {moment:?}");
            assert_eq!(read(&project.join("b")), "two\n", "put back");
            assert_eq!(beside(&project), [""; 0]);
        }
    }
}

/// Git compares the times of a file in whole seconds. Here everything is in one.
async fn at_the_start_of_a_second() {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let rest = 1000 - u64::from(now.unwrap().subsec_millis());
    tokio::time::sleep(Duration::from_millis(rest)).await;
}

#[tokio::test]
async fn an_edit_that_kept_length_and_time_is_seen_before_the_first_write() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store) = project_with(dir.path(), &[("a", "one\n")]).await;
    let saved = save(&store, &[]).await.unwrap();
    let file = project.join("a");
    at_the_start_of_a_second().await;
    write(&file, "two\n");
    set_time(&file, SystemTime::now() - Duration::from_secs(5000));
    let plan = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
    unchanged(&store, &plan).unwrap();
    write_with_the_same_time(&file, "new\n");
    let error = unchanged(&store, &plan).unwrap_err();
    assert_eq!(error.code(), "files_changing", "{error}");
}

#[tokio::test]
async fn an_edit_that_kept_length_and_time_is_in_the_next_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store) = project_with(dir.path(), &[("a", "one\n")]).await;
    let file = project.join("a");
    at_the_start_of_a_second().await;
    set_time(&file, SystemTime::now() - Duration::from_secs(5000));
    let first = save(&store, &[]).await.unwrap();
    write_with_the_same_time(&file, "two\n");
    let second = save(&store, &[]).await.unwrap();
    assert_ne!(first.tree, second.tree, "Git took the edit for no change");
}
