use super::*;
use crate::turn_undo::{MAX_UNDO_ENTRIES, TurnUndoGuard, redo_with_base, undo_with_base};
use std::path::PathBuf;

struct Folder {
    dir: tempfile::TempDir,
    root: PathBuf,
    undo: PathBuf,
}

impl Folder {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (root, undo) = (dir.path().join("notes"), dir.path().join("undo"));
        fs::create_dir(&root).unwrap();
        Self { dir, root, undo }
    }

    /// A turn of an agent that does `work` in the folder.
    fn turn(&self, work: impl FnOnce(&Path)) {
        let guard = TurnUndoGuard::capture(&self.root, &self.undo, "a turn").for_message("m1");
        work(&self.root);
        drop(guard);
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.root.join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.root.join(name)).ok()
    }

    /// The changed files, each as "path: before -> now".
    fn changed(&self) -> Vec<String> {
        let text = |bytes: Option<&[u8]>| match bytes {
            Some(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            None => "none".to_owned(),
        };
        let changed = changed_files(&self.root, &self.undo, 100).unwrap();
        let shown = changed.files.iter().map(|file| {
            let now = match &file.now {
                Now::Gone => "gone".to_owned(),
                Now::File(bytes) => text(Some(bytes)),
                other => format!("{other:?}"),
            };
            format!("{}: {} -> {now}", file.path, text(file.before.as_deref()))
        });
        shown.collect()
    }
}

#[test]
fn a_file_is_compared_with_how_it_was_before_the_first_turn_that_changed_it() {
    let folder = Folder::new();
    folder.write("a.txt", "one");
    folder.write("old.txt", "old");
    folder.write("untouched.txt", "mine");
    assert_eq!(
        changed_files(&folder.root, &folder.undo, 9).unwrap(),
        Changed::default()
    );

    folder.turn(|root| fs::write(root.join("a.txt"), "two").unwrap());
    folder.turn(|root| {
        fs::write(root.join("a.txt"), "three").unwrap();
        fs::write(root.join("new.txt"), "new").unwrap();
        fs::remove_file(root.join("old.txt")).unwrap();
    });
    folder.write("untouched.txt", "changed by the person");
    let all = [
        "a.txt: one -> three",
        "new.txt: none -> new",
        "old.txt: old -> gone",
    ];
    assert_eq!(folder.changed(), all);
    // Nothing of it is in the person's folder.
    assert_eq!(fs::read_dir(&folder.root).unwrap().count(), 3);

    let first = changed_files(&folder.root, &folder.undo, 1).unwrap();
    assert_eq!((first.files.len(), first.more), (1, 2));
    let one = |path| changed_file(&folder.root, &folder.undo, path).unwrap();
    assert_eq!(one("old.txt").unwrap().before.as_deref(), Some(&b"old"[..]));
    assert_eq!(one("untouched.txt"), None);

    undo_with_base(&folder.root, &folder.undo, None).unwrap();
    assert_eq!(folder.changed(), ["a.txt: one -> two"]);
    redo_with_base(&folder.root, &folder.undo).unwrap();
    assert_eq!(folder.changed(), all);
    folder.write("a.txt", "one");
    assert_eq!(folder.changed(), all[1..]);
}

#[test]
fn kept_changes_are_the_new_start() {
    let folder = Folder::new();
    folder.write("a.txt", "one");
    folder.turn(|root| fs::write(root.join("a.txt"), "two").unwrap());
    keep_changes(&folder.root, &folder.undo).unwrap();
    assert!(folder.changed().is_empty());
    folder.turn(|root| fs::write(root.join("a.txt"), "three").unwrap());
    assert_eq!(folder.changed(), ["a.txt: two -> three"]);
    // The turns before stay on the list of those that can be undone.
    undo_with_base(&folder.root, &folder.undo, None).unwrap();
    undo_with_base(&folder.root, &folder.undo, None).unwrap();
    assert_eq!(folder.read("a.txt").unwrap(), "one");
}

#[test]
fn turns_that_fall_off_the_list_still_count() {
    let folder = Folder::new();
    folder.write("a.txt", "one");
    folder.turn(|root| fs::write(root.join("a.txt"), "two").unwrap());
    for turn in 0..MAX_UNDO_ENTRIES + 2 {
        folder.turn(|root| fs::write(root.join("b.txt"), turn.to_string()).unwrap());
    }
    folder.turn(|root| fs::write(root.join("a.txt"), "three").unwrap());
    let last = MAX_UNDO_ENTRIES + 1;
    let expected = [
        "a.txt: one -> three".to_owned(),
        format!("b.txt: none -> {last}"),
    ];
    assert_eq!(folder.changed(), expected);
    keep_changes(&folder.root, &folder.undo).unwrap();
    assert!(folder.changed().is_empty());
}

#[test]
fn a_file_or_a_part_of_it_is_taken_back_and_undo_brings_it_again() {
    let folder = Folder::new();
    folder.write("a.txt", "one\ntwo\n");
    folder.turn(|root| {
        fs::write(root.join("a.txt"), "ONE\nTWO\n").unwrap();
        fs::write(root.join("new.txt"), "new").unwrap();
    });
    let back = |path: &str, seen: Option<&str>, part: Option<&str>| {
        take_back(
            &folder.root,
            &folder.undo,
            path,
            seen.map(str::as_bytes),
            part.map(str::as_bytes),
        )
    };
    let code =
        |result: Result<String, TakeBackError>| recode_core::Coded::code(&result.unwrap_err());
    assert_eq!(code(back("a.txt", Some("other"), None)), "changed_since");
    assert_eq!(code(back("b.txt", None, None)), "not_changed");
    assert_eq!(code(back("../a.txt", None, None)), "not_changed");

    back("a.txt", Some("ONE\nTWO\n"), Some("one\nTWO\n")).unwrap();
    assert_eq!(folder.changed()[0], "a.txt: one\ntwo\n -> one\nTWO\n");
    let rest = back("a.txt", Some("one\nTWO\n"), None).unwrap();
    assert_eq!(folder.changed(), ["new.txt: none -> new"]);
    let new = back("new.txt", Some("new"), None).unwrap();
    assert!(folder.changed().is_empty());
    assert_eq!(folder.read("new.txt"), None);

    // The id that comes back is of that one, whatever was taken back after it.
    undo_with_base(&folder.root, &folder.undo, Some(&rest)).unwrap();
    assert_eq!(folder.read("a.txt").unwrap(), "one\nTWO\n");
    assert_eq!(folder.read("new.txt"), None);
    undo_with_base(&folder.root, &folder.undo, Some(&new)).unwrap();
    assert_eq!(folder.read("new.txt").as_deref(), Some("new"));
    assert_eq!(folder.read("a.txt").unwrap(), "one\nTWO\n");
    // What was taken back belongs to the turn's message, so a rewind of that knows both.
    let since = crate::turn_undo::Since {
        messages: &["m1".to_owned()],
        from_ms: 1,
    };
    crate::turn_undo::rewind_files(&folder.root, &folder.undo, since, "Rewind").unwrap();
    assert_eq!(folder.read("a.txt").unwrap(), "one\ntwo\n");
}

#[test]
fn nothing_is_taken_back_while_a_turn_runs() {
    let folder = Folder::new();
    folder.write("a.txt", "one");
    folder.turn(|root| fs::write(root.join("a.txt"), "two").unwrap());
    let running = TurnUndoGuard::capture(&folder.root, &folder.undo, "a turn");
    let refused = take_back(&folder.root, &folder.undo, "a.txt", Some(b"two"), None);
    assert!(refused.unwrap_err().to_string().contains("active turn"));
    drop(running);
    take_back(&folder.root, &folder.undo, "a.txt", Some(b"two"), None).unwrap();
}

#[test]
fn a_file_without_a_copy_is_named() {
    let folder = Folder::new();
    let large = "x".repeat(600 * 1024);
    folder.write("large.txt", &large);
    folder.turn(|root| fs::write(root.join("large.txt"), "small").unwrap());
    let changed = changed_files(&folder.root, &folder.undo, 9).unwrap();
    assert_eq!(changed.without_a_copy, ["large.txt"]);
    keep_changes(&folder.root, &folder.undo).unwrap();
    assert_eq!(
        changed_files(&folder.root, &folder.undo, 9).unwrap(),
        Changed::default()
    );
}

#[cfg(unix)]
#[test]
fn a_link_in_the_place_of_a_file_is_not_followed() {
    let folder = Folder::new();
    folder.write("a.txt", "one");
    folder.turn(|root| fs::write(root.join("a.txt"), "two").unwrap());
    let secret = folder.dir.path().join("secret");
    fs::write(&secret, "secret").unwrap();
    fs::remove_file(folder.root.join("a.txt")).unwrap();
    std::os::unix::fs::symlink(&secret, folder.root.join("a.txt")).unwrap();
    assert_eq!(folder.changed(), ["a.txt: one -> Unreadable"]);
    assert!(take_back(&folder.root, &folder.undo, "a.txt", Some(b"secret"), None).is_err());
    assert_eq!(fs::read_to_string(secret).unwrap(), "secret");
}

/// In a home folder nobody looks through what is there.
#[test]
fn only_the_files_that_calls_name_are_looked_at_when_the_folder_is_not_to_be_looked_through() {
    use crate::turn_undo::Look;
    let folder = Folder::new();
    folder.write("a.txt", "one");
    folder.write("other.txt", "one");
    folder.write("large.txt", &"x".repeat(600 * 1024));
    let turn = |work: &dyn Fn(&mut TurnUndoGuard)| {
        let mut guard =
            TurnUndoGuard::capture_by(&folder.root, &folder.undo, "a turn", Look::NamedFiles);
        work(&mut guard);
    };
    let edit = |guard: &mut TurnUndoGuard, name: &str, text: &str| {
        guard.capture_before_edit(name);
        guard.call_begins("write_file");
        folder.write(name, text);
        guard.call_ended();
    };
    turn(&|guard| {
        edit(guard, "a.txt", "two");
        edit(guard, "new.txt", "new");
        edit(guard, "large.txt", "small");
        folder.write("other.txt", "two");
    });
    assert_eq!(
        folder.changed(),
        ["a.txt: one -> two", "new.txt: none -> new"]
    );
    let without = || {
        changed_files(&folder.root, &folder.undo, 9)
            .unwrap()
            .without_a_copy
    };
    assert_eq!(without(), ["./", "large.txt"]);
    undo_with_base(&folder.root, &folder.undo, None).unwrap();
    assert_eq!(
        (folder.read("a.txt").as_deref(), folder.read("new.txt")),
        (Some("one"), None)
    );
    assert_eq!(folder.read("other.txt").as_deref(), Some("two"));

    // Of a command nobody knows what it changed, also when no file is known to be.
    keep_changes(&folder.root, &folder.undo).unwrap();
    turn(&|_| {});
    assert!(without().is_empty());
    turn(&|guard| {
        guard.call_begins("execute_command");
        guard.call_ended();
    });
    assert_eq!(without(), ["./"]);
}
