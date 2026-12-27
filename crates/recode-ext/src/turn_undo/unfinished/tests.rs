//! Turns that were killed: what is entered in the journal for them, and when.

use super::super::{
    Since, files_since, project_bucket_dir, redo_with_base, status_with_base, undo_with_base,
};
use super::*;

struct Place {
    _top: tempfile::TempDir,
    project: PathBuf,
    undo: PathBuf,
}

impl Place {
    fn new() -> Self {
        let top = tempfile::tempdir().unwrap();
        let (project, undo) = (top.path().join("project"), top.path().join("undo"));
        fs::create_dir(&project).unwrap();
        let place = Self {
            _top: top,
            project,
            undo,
        };
        place.write("a", "old");
        place
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.project.join(file), text).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.project.join(file)).unwrap()
    }

    /// A turn that began with the message `label`.
    fn turn(&self, label: &str) -> TurnUndoGuard {
        TurnUndoGuard::capture(&self.project, &self.undo, label).for_message(label)
    }

    fn call(&self, turn: &mut TurnUndoGuard, tool: &str, file: &str, text: &str) {
        turn.call_begins(tool);
        self.write(file, text);
        turn.call_ended();
    }

    fn entries(&self) -> Vec<TurnUndoEntry> {
        let status = status_with_base(&self.project, &self.undo);
        status.unwrap().undo_entries
    }

    fn labels(&self) -> Vec<String> {
        self.entries().into_iter().map(|e| e.label).collect()
    }

    fn records(&self) -> Vec<PathBuf> {
        let folders = fs::read_dir(&self.undo).into_iter().flatten().flatten();
        let running = folders.filter_map(|folder| fs::read_dir(folder.path().join(FOLDER)).ok());
        running
            .flatten()
            .flatten()
            .map(|file| file.path())
            .collect()
    }
}

/// What a kill leaves: the files as they are, and no lock.
fn kill(mut turn: TurnUndoGuard) {
    drop(turn.record.take().map(Record::settled));
    std::mem::forget(turn);
}

fn during(entry: &TurnUndoEntry) -> Option<&str> {
    entry.cut_off.as_ref().unwrap().during.as_deref()
}

#[test]
fn a_killed_turn_is_entered_once_with_what_its_ended_calls_changed() {
    let place = Place::new();
    let mut turn = place.turn("one");
    // The same length and, on a coarse clock, the same time as before the turn.
    place.call(&mut turn, "write_file", "a", "new");
    place.call(&mut turn, "write_file", "b", "made");
    turn.call_begins("execute_command");
    place.write("c", "not looked at");
    assert!(place.entries().is_empty(), "the turn still runs");
    kill(turn);

    let entries = place.entries();
    assert_eq!(entries.len(), 1, "{entries:?}");
    let files: Vec<&str> = entries[0].files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(files, ["a", "b"]);
    assert_eq!(entries[0].message.as_deref(), Some("one"));
    assert_eq!(during(&entries[0]), Some("execute_command"));
    assert_eq!(place.entries(), entries);
    assert!(place.records().is_empty());

    undo_with_base(&place.project, &place.undo, None).unwrap();
    assert_eq!(place.read("a"), "old");
    assert!(!place.project.join("b").exists());
    redo_with_base(&place.project, &place.undo).unwrap();
    assert_eq!(
        (place.read("a"), place.read("b")),
        ("new".into(), "made".into())
    );
    assert_eq!(place.read("c"), "not looked at");
}

#[test]
fn a_turn_killed_between_two_calls_has_no_unknown_one() {
    let place = Place::new();
    let mut turn = place.turn("one");
    place.call(&mut turn, "write_file", "a", "new");
    kill(turn);
    let entries = place.entries();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(during(&entries[0]), None);
    let text = cut_off_text(entries[0].cut_off.as_slice()).unwrap();
    assert!(text.contains("may not have been recorded"), "{text}");
    assert_eq!(cut_off_text(&[]), None);
}

#[test]
fn a_killed_turn_that_changed_nothing_leaves_nothing() {
    let place = Place::new();
    let mut turn = place.turn("one");
    turn.call_begins("execute_command");
    turn.call_ended();
    kill(turn);
    assert!(place.entries().is_empty());
    assert!(place.records().is_empty());
    // Neither does one that changed a file and changed it back.
    let mut turn = place.turn("two");
    place.call(&mut turn, "write_file", "a", "new");
    place.call(&mut turn, "write_file", "a", "old");
    kill(turn);
    assert!(place.entries().is_empty());
}

#[test]
fn a_turn_that_ends_is_entered_as_ever_and_leaves_no_record() {
    let place = Place::new();
    let mut turn = place.turn("one");
    place.call(&mut turn, "write_file", "a", "new");
    assert!(!place.records().is_empty());
    drop(turn);
    let entries = place.entries();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].cut_off, None);
    assert!(place.records().is_empty());
}

#[test]
fn a_turn_killed_after_it_was_entered_is_not_entered_again() {
    let place = Place::new();
    let mut turn = place.turn("one");
    place.call(&mut turn, "write_file", "a", "new");
    let record = turn.record.take().map(Record::settled);
    // It ends, and the process dies before the record is removed.
    drop(turn);
    drop(record);
    assert_eq!(place.entries().len(), 1);
    assert_eq!(place.entries()[0].cut_off, None);
    assert!(place.records().is_empty());
}

#[test]
fn a_damaged_end_of_the_record_loses_only_what_was_there() {
    let place = Place::new();
    let mut turn = place.turn("one");
    place.call(&mut turn, "write_file", "a", "new");
    turn.call_begins("patch");
    kill(turn);
    let turn_file = |ending: &str| {
        let mut files = place.records().into_iter();
        files.find(|path| path.extension().is_some_and(|e| e == ending))
    };
    let mut calls = File::options()
        .append(true)
        .open(turn_file(TURN).unwrap())
        .unwrap();
    calls.write_all(b"\"execute_co\0\0\0").unwrap();
    drop(calls);
    fs::write(turn_file(SEEN).unwrap(), b"{\"calls\":1,").unwrap();
    let entries = place.entries();
    assert_eq!(entries.len(), 1, "{entries:?}");
    // Without the last look nothing is known to have ended, and nothing is written back.
    assert!(entries[0].files.is_empty());
    assert_eq!(during(&entries[0]), Some("patch"));
    let error = undo_with_base(&place.project, &place.undo, None).unwrap_err();
    assert!(
        error.contains("Nothing was put back") && error.contains("`patch`"),
        "{error}"
    );
    assert_eq!(place.read("a"), "new");
    assert!(place.entries().is_empty());
}

#[test]
fn a_file_too_large_to_keep_is_named_when_going_back() {
    let place = Place::new();
    place.write("data", &"x".repeat(600 * 1024));
    let mut turn = place.turn("one");
    place.call(&mut turn, "write_file", "data", &"y".repeat(601 * 1024));
    turn.call_begins("execute_command");
    kill(turn);
    let messages = ["one".to_owned()];
    let since = Since {
        messages: &messages,
        from_ms: 1,
    };
    let seen = files_since(&place.project, &place.undo, since).unwrap();
    assert!(seen.files.is_empty());
    assert_eq!(seen.missed, ["data"]);
    assert_eq!(seen.cut_off.len(), 1);
}

#[test]
fn a_killed_turn_takes_its_place_before_the_ones_that_ended_later() {
    let place = Place::new();
    let mut first = place.turn("first");
    place.call(&mut first, "write_file", "a", "first");
    // Another process works in the same project, and ends its turn after this one was killed.
    let second = place.turn("second");
    std::thread::sleep(std::time::Duration::from_millis(5));
    place.write("b", "second");
    kill(first);
    drop(second);
    assert_eq!(place.labels(), ["first", "second"]);
}

#[test]
fn turns_wait_while_the_journal_is_damaged_and_are_entered_when_it_is_put_right() {
    let place = Place::new();
    let mut turn = place.turn("one");
    place.call(&mut turn, "write_file", "a", "one");
    drop(turn);
    let journal = project_bucket_dir(&place.undo, &place.project).join("journal.json");
    let whole = fs::read(&journal).unwrap();
    let damaged = &whole[..whole.len() - 3];

    let mut killed = place.turn("killed");
    place.call(&mut killed, "write_file", "b", "killed");
    killed.call_begins("execute_command");
    fs::write(&journal, damaged).unwrap();
    kill(killed);
    std::thread::sleep(std::time::Duration::from_millis(5));
    let mut ended = place.turn("ended");
    place.call(&mut ended, "write_file", "c", "ended");
    drop(ended);

    status_with_base(&place.project, &place.undo).unwrap_err();
    let error = undo_with_base(&place.project, &place.undo, None).unwrap_err();
    assert!(error.contains("journal.json` is damaged"), "{error}");
    assert_eq!(
        fs::read(&journal).unwrap(),
        damaged,
        "nothing wrote it over"
    );
    assert!(place.project.join("b").exists() && place.project.join("c").exists());

    fs::write(&journal, &whole).unwrap();
    assert_eq!(place.labels(), ["one", "killed", "ended"]);
    assert_eq!(during(&place.entries()[1]), Some("execute_command"));
    assert!(place.records().is_empty());
    for _ in 0..3 {
        undo_with_base(&place.project, &place.undo, None).unwrap();
    }
    assert_eq!(place.read("a"), "old");
    assert!(!place.project.join("b").exists() && !place.project.join("c").exists());
}

/// The list as it would be had the clock been an hour ahead until now. `keep` also keeps the numbers of
/// the turns, which older versions did not write.
fn set_the_clock_back(place: &Place, keep_numbers: bool) {
    fn later(value: &mut serde_json::Value, keep_numbers: bool) {
        match value {
            serde_json::Value::Array(all) => all.iter_mut().for_each(|v| later(v, keep_numbers)),
            serde_json::Value::Object(entry) => {
                if let Some(ms) = entry.get_mut("created_ms") {
                    *ms = (ms.as_u64().unwrap() + 3_600_000).into();
                }
                if !keep_numbers {
                    entry.remove("order");
                }
                entry.values_mut().for_each(|v| later(v, keep_numbers));
            }
            _ => {}
        }
    }
    let journal = project_bucket_dir(&place.undo, &place.project).join("journal.json");
    let mut list = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    later(&mut list, keep_numbers);
    fs::write(&journal, serde_json::to_vec(&list).unwrap()).unwrap();
}

#[test]
fn a_clock_that_was_set_back_does_not_change_which_turn_is_the_newest() {
    for keep_numbers in [true, false] {
        let place = Place::new();
        place.write("b", "old");
        let mut first = place.turn("first");
        place.call(&mut first, "write_file", "a", "first");
        drop(first);
        set_the_clock_back(&place, keep_numbers);
        let mut second = place.turn("second");
        place.call(&mut second, "write_file", "b", "second");
        drop(second);
        assert_eq!(place.labels(), ["first", "second"], "{keep_numbers}");
        let undone = undo_with_base(&place.project, &place.undo, None).unwrap();
        assert_eq!(undone.label, "second");
        assert_eq!(
            (place.read("a"), place.read("b")),
            ("first".into(), "old".into())
        );
    }
}

#[test]
fn a_killed_turn_keeps_its_place_when_the_clock_was_set_back() {
    let place = Place::new();
    let mut first = place.turn("first");
    place.call(&mut first, "write_file", "a", "first");
    drop(first);
    set_the_clock_back(&place, true);
    let mut killed = place.turn("killed");
    place.call(&mut killed, "write_file", "a", "killed");
    kill(killed);
    assert_eq!(place.labels(), ["first", "killed"]);
}

/// It ended and was entered, and died before its record was gone.
#[test]
fn a_turn_is_not_entered_twice_when_the_clock_was_set_back_while_it_ran() {
    let place = Place::new();
    let mut turn = place.turn("one");
    turn.started_ms += 3_600_000;
    place.call(&mut turn, "write_file", "a", "new");
    let record = turn.record.take().map(Record::settled);
    drop(turn);
    drop(record);
    assert_eq!(place.labels(), ["one"]);
    assert_eq!(place.entries()[0].cut_off, None);
}

#[test]
fn files_without_a_copy_are_named_whatever_the_clock_says() {
    let place = Place::new();
    let large = |letter: &str| letter.repeat(600 * 1024);
    place.write("large", &large("x"));
    let mut turn = place.turn("one");
    place.call(&mut turn, "write_file", "a", "one");
    place.write("large", &large("y"));
    drop(turn);
    let messages = ["one".to_owned(), "two".to_owned()];
    // The message was stored before the clock was set back.
    let from_ms = place.entries()[0].created_ms + 5;
    let mut turn = place.turn("two");
    place.call(&mut turn, "write_file", "a", "two");
    drop(turn);
    let since = Since {
        messages: &messages,
        from_ms,
    };
    let seen = files_since(&place.project, &place.undo, since).unwrap();
    assert_eq!(seen.missed, ["large"]);
}

impl Place {
    /// The file of the only record that ends in `ending`.
    fn record(&self, ending: &str) -> PathBuf {
        let mut files = self.records().into_iter();
        let is_it = |path: &PathBuf| path.extension().is_some_and(|e| e == ending);
        files.find(is_it).unwrap()
    }
}

/// As on a disk that is full for a while.
#[test]
fn every_call_after_the_last_saved_look_is_named() {
    let place = Place::new();
    let mut turn = place.turn("one");
    place.call(&mut turn, "write_file", "a", "new");
    turn.call_begins("patch");
    // From now on no look can be saved: a folder is in its place.
    fs::create_dir(place.record(TURN).with_extension("tmp")).unwrap();
    place.write("b", "patched");
    turn.call_ended();
    place.call(&mut turn, "mcp__files__move", "c", "moved");
    place.call(&mut turn, "patch", "d", "patched");
    turn.call_begins("execute_command");
    kill(turn);

    let entry = &place.entries()[0];
    let files: Vec<&str> = entry.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(files, ["a"]);
    assert_eq!(during(entry), Some("execute_command"));
    let text = cut_off_text(entry.cut_off.as_slice()).unwrap();
    let calls =
        "What its last calls (`execute_command`, `mcp__files__move`, `patch`) changed was not";
    assert!(text.contains(calls), "{text}");
    assert!(!text.contains("note"), "{text}");
    place.write("a", "my own work");
    let refusal = undo_with_base(&place.project, &place.undo, None).unwrap_err();
    assert!(refusal.contains("`mcp__files__move`"), "{refusal}");
}

/// A power cut can leave a file with its name and nothing in it.
#[test]
fn a_look_that_is_gone_is_said_to_be_gone() {
    let empty = |seen: &Path| fs::write(seen, "").unwrap();
    let delete = |seen: &Path| fs::remove_file(seen).unwrap();
    let ways: [&dyn Fn(&Path); 2] = [&empty, &delete];
    for lose in ways {
        let place = Place::new();
        let mut turn = place.turn("one");
        place.call(&mut turn, "write_file", "a", "new");
        place.call(&mut turn, "patch", "b", "new");
        kill(turn);
        lose(&place.record(SEEN));
        let entry = &place.entries()[0];
        assert!(entry.files.is_empty());
        let text = cut_off_text(entry.cut_off.as_slice()).unwrap();
        let said = "What its calls (`patch`, `write_file`) changed was not recorded";
        assert!(text.contains(said) && text.contains("note"), "{text}");
        let error = undo_with_base(&place.project, &place.undo, None).unwrap_err();
        assert!(error.contains("Nothing was put back"), "{error}");
        assert!(
            error.contains("`write_file`") && error.contains("note"),
            "{error}"
        );
        assert_eq!(place.read("a"), "new");
    }
}
