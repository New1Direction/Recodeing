//! Taking back every turn since a message: the agent's changes go, and a person's own work stays.

use recode_ext::turn_undo::{
    RewoundFiles, Since, TurnUndoGuard, files_since, redo_with_base, rewind_files,
    status_with_base, undo_with_base,
};
use std::fs;
use std::path::PathBuf;

/// A project, its undo folder, and a conversation in which every message begins a turn.
struct Place {
    _top: tempfile::TempDir,
    project: PathBuf,
    undo: PathBuf,
    messages: Vec<String>,
}

impl Place {
    fn new(files: &[(&str, &str)]) -> Self {
        let top = tempfile::tempdir().unwrap();
        let (project, undo) = (top.path().join("project"), top.path().join("undo"));
        fs::create_dir(&project).unwrap();
        let place = Self {
            _top: top,
            project,
            undo,
            messages: Vec::new(),
        };
        for (name, text) in files {
            place.write(name, text);
        }
        place
    }

    fn write(&self, name: &str, text: &str) {
        let file = self.project.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.project.join(name)).ok()
    }

    fn turn(&mut self, work: impl FnOnce(&Self)) {
        let message = format!("m{}", self.messages.len() + 1);
        self.turn_of(&message, work);
        self.messages.push(message);
    }

    fn turn_of(&self, message: &str, work: impl FnOnce(&Self)) {
        let guard = TurnUndoGuard::capture(&self.project, &self.undo, message);
        let guard = guard.for_message(message);
        work(self);
        drop(guard);
    }

    /// Go back to before message `number`, counted from 1.
    fn rewind(&self, number: usize) -> Result<RewoundFiles, String> {
        let since = Since {
            messages: &self.messages[number - 1..],
            from_ms: 1,
        };
        let seen = files_since(&self.project, &self.undo, since);
        let done = rewind_files(&self.project, &self.undo, since, "test");
        if let Ok(done) = &done {
            assert_eq!(
                seen.as_ref(),
                Ok(done),
                "what was announced is what was done"
            );
        }
        done
    }
}

#[test]
fn every_turn_since_the_message_is_taken_back_and_redo_brings_them_back() {
    let mut place = Place::new(&[("a", "a0"), ("b", "b0"), ("gone", "g0"), ("own", "mine")]);
    place.turn(|p| p.write("a", "a1"));
    place.turn(|p| {
        p.write("a", "a2");
        p.write("new/file", "n2");
        fs::remove_file(p.project.join("gone")).unwrap();
    });
    place.turn(|p| {
        p.write("a", "a3");
        p.write("b", "b3");
        p.write("new/file", "n3");
    });
    // A file that no turn touched is the person's, whatever they do with it.
    place.write("own", "my own edit");

    let done = place.rewind(2).unwrap();
    assert_eq!(done.files, ["a", "b", "gone", "new/file"]);
    let texts = |p: &Place| ["a", "b", "gone", "new/file", "own"].map(|name| p.read(name));
    let own = |text: &str| Some(text.to_string());
    let before = [own("a1"), own("b0"), own("g0"), None, own("my own edit")];
    assert_eq!(texts(&place), before);
    assert_eq!(
        status_with_base(&place.project, &place.undo)
            .unwrap()
            .undo_entries
            .len(),
        1
    );

    redo_with_base(&place.project, &place.undo).unwrap();
    let after = [own("a3"), own("b3"), None, own("n3"), own("my own edit")];
    assert_eq!(texts(&place), after);

    // The turns are back one by one: undo takes the last, and a rewind can go between them.
    undo_with_base(&place.project, &place.undo, None).unwrap();
    assert_eq!(place.read("a"), own("a2"));
    assert_eq!(place.rewind(1).unwrap().files, ["a", "gone", "new/file"]);
    assert_eq!(place.read("a"), own("a0"));
    // There is nothing more to take back, and that is no error.
    assert_eq!(place.rewind(1).unwrap(), RewoundFiles::default());
}

#[test]
fn work_a_person_did_after_a_turn_or_between_two_stops_it_before_anything_is_written() {
    let mut place = Place::new(&[("a", "a0"), ("b", "b0")]);
    place.turn(|p| {
        p.write("a", "a1");
        p.write("b", "b1");
    });
    place.write("b", "b1 and a line of mine");
    let error = place.rewind(1).unwrap_err();
    assert!(error.contains("`b`") && !error.contains("`a`"), "{error}");
    assert_eq!(place.read("a").unwrap(), "a1");
    assert_eq!(place.read("b").unwrap(), "b1 and a line of mine");

    // The next turn builds on that line. Going back past both would lose it.
    place.turn(|p| p.write("b", "b2 with a line of mine"));
    let error = place.rewind(1).unwrap_err();
    assert!(
        error.contains("`b`") && error.contains("between"),
        "{error}"
    );
    assert_eq!(place.read("a").unwrap(), "a1");
    // Going back to where the line was there is fine.
    assert_eq!(place.rewind(2).unwrap().files, ["b"]);
    assert_eq!(place.read("b").unwrap(), "b1 and a line of mine");
}

#[test]
fn what_could_not_be_kept_is_named_and_left_alone() {
    let mut place = Place::new(&[("a", "a0"), ("same", &"s".repeat(600 * 1024))]);
    let large = "x".repeat(600 * 1024);
    place.turn(|p| {
        p.write("a", "a1");
        p.write("data", &large);
    });
    let done = place.rewind(1).unwrap();
    assert_eq!(
        (done.files, done.missed),
        (vec!["a".into()], vec!["data".into()])
    );
    assert_eq!(place.read("data").unwrap(), large);

    // A turn that changed nothing else is still remembered, and is nothing to undo.
    place.turn(|p| p.write("data", &"y".repeat(600 * 1024)));
    assert_eq!(place.rewind(2).unwrap().missed, ["data"]);
    let status = status_with_base(&place.project, &place.undo).unwrap();
    assert!(!status.can_undo);
}

#[test]
fn turns_of_another_conversation_stay() {
    let mut place = Place::new(&[("a", "a0"), ("theirs", "t0")]);
    place.turn(|p| p.write("a", "a1"));
    place.turn_of("other", |p| p.write("theirs", "t1"));
    assert_eq!(place.rewind(1).unwrap().files, ["a"]);
    assert_eq!(place.read("theirs").unwrap(), "t1");
    let status = status_with_base(&place.project, &place.undo).unwrap();
    let left = status.undo_entries;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].message.as_deref(), Some("other"));
}

#[test]
fn turns_that_nobody_can_place_or_that_are_no_longer_kept_stop_it() {
    let mut place = Place::new(&[("a", "a0")]);
    // As version 1.31.0 wrote it: no message.
    drop({
        let guard = TurnUndoGuard::capture(&place.project, &place.undo, "old");
        place.write("a", "a1");
        guard
    });
    place.turn(|p| p.write("a", "a2"));
    let error = place.rewind(1).unwrap_err();
    assert!(error.contains("older version"), "{error}");
    assert_eq!(place.read("a").unwrap(), "a2");

    let mut place = Place::new(&[("a", "a0")]);
    for turn in 1..=101 {
        place.turn(|p| p.write("a", &format!("a{turn}")));
    }
    let error = place.rewind(1).unwrap_err();
    assert!(error.contains("no longer kept"), "{error}");
    assert_eq!(place.read("a").unwrap(), "a101");
}

#[cfg(unix)]
#[test]
fn a_script_that_comes_back_can_still_be_run_and_no_link_is_followed() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let mut place = Place::new(&[("run.sh", "#!/bin/sh\n"), ("dir/x", "x0")]);
    let script = place.project.join("run.sh");
    let mode = |mode| fs::set_permissions(&script, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o755);
    place.turn(|p| fs::remove_file(p.project.join("run.sh")).unwrap());
    place.rewind(1).unwrap();
    assert_eq!(
        fs::metadata(&script).unwrap().permissions().mode() & 0o777,
        0o755
    );

    // A file that is there keeps the permissions it has now.
    place.turn(|p| p.write("run.sh", "#!/bin/sh\nexit 1\n"));
    mode(0o700);
    place.rewind(2).unwrap();
    assert_eq!(
        fs::metadata(&script).unwrap().permissions().mode() & 0o777,
        0o700
    );

    place.turn(|p| p.write("dir/x", "x1"));
    let elsewhere = tempfile::tempdir().unwrap();
    fs::write(elsewhere.path().join("x"), "x1").unwrap();
    fs::remove_dir_all(place.project.join("dir")).unwrap();
    symlink(elsewhere.path(), place.project.join("dir")).unwrap();
    let error = place.rewind(3).unwrap_err();
    assert!(error.contains("symlink"), "{error}");
    assert_eq!(
        fs::read_to_string(elsewhere.path().join("x")).unwrap(),
        "x1"
    );
}

#[test]
fn a_damaged_copy_is_never_written() {
    let mut place = Place::new(&[("a", "a0"), ("b", "b0")]);
    place.turn(|p| {
        p.write("a", "a1");
        p.write("b", "b1");
    });
    let bucket = fs::read_dir(&place.undo).unwrap().next().unwrap().unwrap();
    for blob in fs::read_dir(bucket.path().join("blobs")).unwrap().flatten() {
        if fs::read_to_string(blob.path()).unwrap() == "b0" {
            fs::write(blob.path(), "").unwrap();
        }
    }
    let error = place.rewind(1).unwrap_err();
    assert!(error.contains("damaged"), "{error}");
    assert_eq!(place.read("a").unwrap(), "a1");
}

const CRASH: &str = "RECODE_TEST_REWIND_IN";
const MANY: usize = 300;

fn crash_text(state: &str, file: usize) -> String {
    format!("{state} {file} {}\n", "x".repeat(4_000))
}

/// The process that is killed. It does nothing unless the test below starts it.
#[test]
fn a_rewind_to_be_killed() {
    let Some(top) = std::env::var_os(CRASH).map(PathBuf::from) else {
        return;
    };
    let messages = ["m1".to_string()];
    let since = Since {
        messages: &messages,
        from_ms: 1,
    };
    rewind_files(&top.join("project"), &top.join("undo"), since, "test").unwrap();
}

/// Killed at any moment, every file is whole: as the turn left it, or as it was before. Going back
/// again finishes the work.
#[test]
fn a_rewind_that_is_killed_leaves_whole_files_and_can_be_done_again() {
    let mut cut = 0;
    for round in 0..10_u64 {
        let names: Vec<String> = (0..MANY).map(|n| format!("d{}/f{n}", n % 7)).collect();
        let texts: Vec<String> = (0..MANY).map(|n| crash_text("old", n)).collect();
        let files: Vec<(&str, &str)> = names
            .iter()
            .zip(&texts)
            .map(|(n, t)| (n.as_str(), t.as_str()))
            .collect();
        let mut place = Place::new(&files);
        place.turn(|p| {
            for (n, name) in names.iter().enumerate() {
                p.write(name, &crash_text("new", n));
            }
        });
        let top = place.project.parent().unwrap().to_path_buf();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_rewind_to_be_killed"])
            .env(CRASH, &top)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // Everything is looked at first. The files go back in the order of their names.
        while place.read("d0/f0").as_ref() != Some(&texts[0]) {
            std::thread::yield_now();
        }
        std::thread::sleep(std::time::Duration::from_micros(round * 700));
        child.kill().unwrap();
        child.wait().unwrap();

        let mut back = 0;
        for (n, name) in names.iter().enumerate() {
            let text = place.read(name).unwrap();
            assert!(
                text == texts[n] || text == crash_text("new", n),
                "{name} is not whole"
            );
            back += usize::from(text == texts[n]);
        }
        cut += usize::from(back > 0 && back < MANY);
        place.rewind(1).unwrap();
        for (n, name) in names.iter().enumerate() {
            assert_eq!(place.read(name).as_ref(), Some(&texts[n]));
        }
        let folders = (0..7).map(|n| {
            fs::read_dir(place.project.join(format!("d{n}")))
                .unwrap()
                .count()
        });
        assert_eq!(folders.sum::<usize>(), MANY, "nothing unfinished is left");
    }
    assert!(
        cut > 0,
        "none of them was cut in the middle, so this showed nothing"
    );
    eprintln!("{cut} of 10 were cut in the middle");
}
