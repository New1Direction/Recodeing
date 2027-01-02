//! The journal of turns: one that is damaged is reported and left alone, and turns that end at once
//! are all kept.

use super::*;
use std::sync::Barrier;

/// A project with one recorded turn, and where its journal is.
fn one_turn() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let (project, undo) = (tmp.path().join("project"), tmp.path().join("undo"));
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), "a0").unwrap();
    let guard = TurnUndoGuard::capture(&project, &undo, "first").for_message("m1");
    fs::write(project.join("a.txt"), "a1").unwrap();
    drop(guard);
    let journal = project_bucket_dir(&undo, &project).join("journal.json");
    (tmp, project, undo, journal)
}

#[test]
fn a_damaged_journal_is_reported_and_never_written_over() {
    let (_tmp, project, undo, journal) = one_turn();
    let whole = fs::read(&journal).unwrap();
    let damaged = &whole[..whole.len() - 3];
    fs::write(&journal, damaged).unwrap();

    let messages = ["m1".to_owned()];
    let since = Since {
        messages: &messages,
        from_ms: 1,
    };
    let refusals = [
        undo_with_base(&project, &undo, None).unwrap_err(),
        redo_with_base(&project, &undo).unwrap_err(),
        files_since(&project, &undo, since).unwrap_err(),
        rewind_files(&project, &undo, since, "back").unwrap_err(),
    ];
    for refusal in refusals {
        let named = format!("`{}` is damaged", journal.display());
        assert!(refusal.contains(&named), "{refusal}");
    }
    status_with_base(&project, &undo).unwrap_err();
    assert_eq!(fs::read_to_string(project.join("a.txt")).unwrap(), "a1");

    // A turn that ends now cannot be entered yet. The turns before it are still in the file.
    let guard = TurnUndoGuard::capture(&project, &undo, "second");
    fs::write(project.join("a.txt"), "a2").unwrap();
    drop(guard);
    assert_eq!(fs::read(&journal).unwrap(), damaged);

    // Put right by hand, both turns are there, in their order.
    fs::write(&journal, &whole).unwrap();
    let held = status_with_base(&project, &undo).unwrap().undo_entries;
    let labels: Vec<&str> = held.iter().map(|turn| turn.label.as_str()).collect();
    assert_eq!(labels, ["first", "second"]);
    for before in ["a1", "a0"] {
        undo_with_base(&project, &undo, None).unwrap();
        assert_eq!(fs::read_to_string(project.join("a.txt")).unwrap(), before);
    }
}

fn since<'a>(messages: &'a [String], from_ms: u64) -> Since<'a> {
    Since { messages, from_ms }
}

/// A turn that changes `a.txt` to `text`.
fn turn(project: &Path, undo: &Path, message: &str, text: &str) {
    let guard = TurnUndoGuard::capture(project, undo, message).for_message(message);
    fs::write(project.join("a.txt"), text).unwrap();
    drop(guard);
}

#[test]
fn a_turn_that_ends_while_the_journal_is_locked_can_still_be_taken_back() {
    let (_tmp, project, undo, journal) = one_turn();
    undo_with_base(&project, &undo, None).unwrap();
    let lock = fs::File::options()
        .write(true)
        .open(journal.with_file_name(".journal.json.lock"))
        .unwrap();
    lock.lock().unwrap();
    turn(&project, &undo, "m2", "a2");
    drop(lock);

    // What was undone before it belongs to a state that is gone.
    let refusal = redo_with_base(&project, &undo).unwrap_err();
    assert!(refusal.contains("Nothing to redo"), "{refusal}");
    turn(&project, &undo, "m3", "a3");
    let messages = ["m2".to_owned(), "m3".to_owned()];
    let known = files_since(&project, &undo, since(&messages, 1)).unwrap();
    assert_eq!(known.files, ["a.txt"]);
    rewind_files(&project, &undo, since(&messages, 1), "back").unwrap();
    assert_eq!(fs::read_to_string(project.join("a.txt")).unwrap(), "a0");
}

#[test]
fn a_rewind_refuses_to_go_back_past_a_journal_that_was_lost() {
    let set_aside = |project: &Path, undo: &Path, journal: &Path| {
        fs::write(journal, "{\"undo_stack\": [").unwrap();
        let stores = stores(project, undo.parent().unwrap());
        let moved = stores.iter().filter_map(|store| store.set_aside().unwrap());
        assert_eq!(moved.count(), 1);
    };
    let emptied_by_a_crash = |_: &Path, _: &Path, journal: &Path| fs::write(journal, "").unwrap();
    let ways: [fn(&Path, &Path, &Path); 2] = [set_aside, emptied_by_a_crash];
    for lose in ways {
        let (_tmp, project, undo, journal) = one_turn();
        let text = || fs::read_to_string(project.join("a.txt")).unwrap();
        lose(&project, &undo, &journal);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let after = now_ms();
        turn(&project, &undo, "m2", "a2");

        let messages = ["m1".to_owned(), "m2".to_owned()];
        let refusals = [
            files_since(&project, &undo, since(&messages, 1)).unwrap_err(),
            rewind_files(&project, &undo, since(&messages, 1), "back").unwrap_err(),
        ];
        for refusal in refusals {
            assert!(refusal.contains("no longer kept"), "{refusal}");
        }
        assert_eq!(text(), "a2");

        rewind_files(&project, &undo, since(&messages[1..], after), "back").unwrap();
        assert_eq!(text(), "a1");
    }
}

/// A failure on the way must not leave turns that nobody knows and that nobody says are missing.
#[test]
fn a_file_of_turns_is_never_lost_without_a_rewind_past_it_being_refused() {
    for (damaged, busy) in [
        ("late.json", ".journal.json.lock"),
        ("late.json", ".late.json.lock"),
        ("journal.json", ".journal.json.lock"),
    ] {
        let (_tmp, project, undo, journal) = one_turn();
        fs::write(journal.with_file_name(damaged), "{").unwrap();
        let mut options = fs::File::options();
        let lock = options.write(true).create(true).truncate(false);
        let lock = lock.open(journal.with_file_name(busy)).unwrap();
        lock.lock().unwrap();
        for store in stores(&project, undo.parent().unwrap()) {
            // It may fail while something else has the file. It must not half succeed.
            let _ = store.set_aside();
        }
        drop(lock);
        let messages = ["m1".to_owned()];
        rewind_files(&project, &undo, since(&messages, 1), "back").unwrap_err();
        for store in stores(&project, undo.parent().unwrap()) {
            store.set_aside().unwrap();
        }
        let refusal = rewind_files(&project, &undo, since(&messages, 1), "back").unwrap_err();
        assert!(refusal.contains("no longer kept"), "{damaged}: {refusal}");
        let kept = fs::read_to_string(project.join("a.txt")).unwrap();
        assert_eq!(kept, "a1");
    }
}

/// As on a disk that has room for the journal and not for the files.
#[test]
fn a_file_of_which_no_copy_can_be_saved_is_named() {
    let tmp = tempfile::tempdir().unwrap();
    let (project, undo) = (tmp.path().join("project"), tmp.path().join("undo"));
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("a.txt"), "a0").unwrap();
    let bucket = project_bucket_dir(&undo, &project);
    fs::create_dir_all(&bucket).unwrap();
    // No folder can be made where a file is.
    fs::write(bucket.join("blobs"), "").unwrap();
    for (message, has_calls) in [("m1", false), ("m2", true)] {
        let mut guard = TurnUndoGuard::capture(&project, &undo, message).for_message(message);
        if has_calls {
            guard.call_begins("write_file");
        }
        fs::write(project.join("a.txt"), message).unwrap();
        guard.call_ended();
        drop(guard);
        let messages = [message.to_owned()];
        let known = files_since(&project, &undo, since(&messages, 1)).unwrap();
        assert_eq!((known.files.len(), known.missed), (0, vec!["a.txt".into()]));
    }
    let recorded = status_with_base(&project, &undo).unwrap();
    assert_eq!(
        (recorded.can_undo, recorded.missed),
        (false, vec!["a.txt".into()])
    );
    let told = undo_with_base(&project, &undo, None).unwrap_err();
    assert!(told.starts_with("Nothing to undo"), "{told}");
    assert!(told.contains("`a.txt`"), "{told}");

    // With room again, the next turn can be undone, and that names what it could not bring back.
    fs::remove_file(bucket.join("blobs")).unwrap();
    let guard = TurnUndoGuard::capture(&project, &undo, "m3");
    fs::write(project.join("a.txt"), "a3").unwrap();
    fs::write(project.join("huge"), vec![0; 600 * 1024]).unwrap();
    drop(guard);
    let undone = undo_with_base(&project, &undo, None).unwrap();
    assert_eq!(undone.files_changed, ["a.txt"]);
    assert_eq!(undone.missed, ["huge"]);
}

#[test]
fn turns_that_wait_are_entered_once_and_in_order() {
    let turn = |created_ms, label: &str| TurnUndoEntry {
        id: format!("turn-{created_ms}"),
        created_ms,
        order: 0,
        label: label.into(),
        files: Vec::new(),
        touches_app_db: false,
        message: None,
        turns: Vec::new(),
        cut_off: None,
    };
    let mut journal = TurnUndoJournal::default();
    journal.push_undo(turn(1, "a"));
    journal.push_undo(turn(3, "c"));
    let waiting = TurnUndoJournal {
        undo_stack: vec![turn(2, "b"), turn(3, "d")],
        dropped_ms: 1,
        ..TurnUndoJournal::default()
    };
    // The second time stands for a crash after the journal was saved.
    journal.take_in(waiting.clone(), false);
    journal.take_in(waiting, false);
    let held = journal.undo_stack.iter();
    let held: Vec<(&str, &str)> = held.map(|t| (t.id.as_str(), t.label.as_str())).collect();
    let wanted = [
        ("turn-1", "a"),
        ("turn-2", "b"),
        ("turn-3", "c"),
        ("turn-4", "d"),
    ];
    assert_eq!(held, wanted);
    assert_eq!(journal.dropped_ms, 1);
}

#[test]
fn the_same_content_can_be_kept_by_many_at_once() {
    let folder = tempfile::tempdir().unwrap();
    let blobs = folder.path().join("blobs");
    for round in 0..50_u8 {
        let bytes = vec![round; 20_000];
        let (hash, start) = (sha256_hex(&bytes), Barrier::new(8));
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    write_blob(&blobs, &hash, &bytes).unwrap();
                    assert_eq!(read_blob(&blobs, &hash).unwrap(), bytes);
                });
            }
        });
    }
    // Nothing half-written is left.
    assert_eq!(fs::read_dir(&blobs).unwrap().count(), 50);
}

#[test]
fn turns_that_end_at_once_are_all_kept() {
    const TURNS: usize = 12;
    let (_tmp, project, undo, journal) = one_turn();
    let end = Barrier::new(TURNS);
    std::thread::scope(|scope| {
        for turn in 0..TURNS {
            let (project, undo, end) = (&project, &undo, &end);
            scope.spawn(move || {
                let label = format!("turn {turn}");
                let guard = TurnUndoGuard::capture(project, undo, &label);
                fs::write(project.join(format!("{turn}.txt")), &label).unwrap();
                end.wait();
                drop(guard);
            });
        }
    });
    let held: TurnUndoJournal = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    assert_eq!(held.undo_stack.len(), TURNS + 1);
}

/// The files move and the list is saved, or neither.
#[test]
fn files_are_where_they_were_when_the_list_cannot_be_saved() {
    // The first is noticed before a file moves, as on a full disk. The second is not.
    let no_new_file = |journal: &Path| {
        let mut access = fs::metadata(journal.parent().unwrap())
            .unwrap()
            .permissions();
        access.set_readonly(true);
        fs::set_permissions(journal.parent().unwrap(), access).unwrap();
    };
    let no_place_for_it = |journal: &Path| {
        fs::remove_file(journal).unwrap();
        fs::create_dir_all(journal.join("in the way")).unwrap();
    };
    type Way<'a> = &'a dyn Fn(&Path);
    let ways: [(Way, &str); 2] = [
        (&no_new_file, "). Nothing was undone."),
        (
            &no_place_for_it,
            "), so the files were put back. Nothing was undone.",
        ),
    ];
    for (stop, said) in ways {
        struct RestoreWritable(PathBuf);
        impl Drop for RestoreWritable {
            fn drop(&mut self) {
                let _ = create_private_dir(&self.0);
            }
        }
        let (_tmp, project, undo, journal) = one_turn();
        let bucket = project_bucket_dir(&undo, &project);
        let _restore = RestoreWritable(bucket.clone());
        let opened = Opened::to_move_files(&bucket, &project, "undoing").unwrap();
        let error = opened.move_files(&project, "undone", |list| {
            let entry = list.undo_stack.pop().unwrap();
            stop(&journal);
            Ok(plan(&entry, true))
        });
        create_private_dir(&bucket).unwrap(); // It can be written again.
        // Who may write everywhere, such as root, is not stopped by the first.
        if let Err(error) = error {
            assert!(
                error.contains("list of turns could not be saved"),
                "{error}"
            );
            assert!(error.ends_with(said), "{error}");
            let kept = fs::read_to_string(project.join("a.txt")).unwrap();
            assert_eq!(kept, "a1");
        }
        let left = fs::read_dir(&bucket).unwrap().flatten();
        let left = left.filter(|file| file.file_name().to_string_lossy().starts_with(".list-"));
        assert_eq!(left.count(), 0);
    }
}
