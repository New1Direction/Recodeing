//! Undo, redo and going back while other programs are at work in the same project. Each of them is a
//! process of its own: this test program, started again as [`another_program`].
#![cfg(unix)]

use recode_ext::turn_undo::{
    Since, TurnUndoGuard, files_since, redo_with_base, rewind_files, status_with_base,
    undo_with_base,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);
/// What the other program is to do, and where.
const JOB: &str = "UNDO_TEST_JOB";
const PLACE: &str = "UNDO_TEST_PLACE";

struct Place {
    top: PathBuf,
    _folder: Option<tempfile::TempDir>,
}

impl Place {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let place = Self {
            top: folder.path().canonicalize().unwrap(),
            _folder: Some(folder),
        };
        fs::create_dir(place.project()).unwrap();
        place.write("a", "old");
        place.write("b", "old");
        place
    }

    fn project(&self) -> PathBuf {
        self.top.join("project")
    }

    fn undo(&self) -> PathBuf {
        self.top.join("undo")
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.project().join(file), text).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.project().join(file)).unwrap()
    }

    fn guard(&self, message: &str) -> TurnUndoGuard {
        TurnUndoGuard::capture(&self.project(), &self.undo(), message).for_message(message)
    }

    /// A turn of this process that writes `text` to `file` and ends.
    fn turn(&self, message: &str, file: &str, text: &str) {
        let mut guard = self.guard(message);
        guard.call_begins("write_file");
        self.write(file, text);
        guard.call_ended();
    }

    fn labels(&self) -> Vec<String> {
        let recorded = status_with_base(&self.project(), &self.undo()).unwrap();
        let labels = recorded.undo_entries.into_iter().map(|turn| turn.label);
        labels.collect()
    }

    fn program(&self, job: &str) -> Child {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "another_program", "--nocapture"])
            .env(JOB, job)
            .env(PLACE, &self.top)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// Another program in the middle of a turn that has made the file `name`. It ends when `go` is there.
    fn turn_at_work(&self, name: &str) -> Child {
        self.at_work(&format!("turn {name}"), name)
    }

    /// Another program that is as far with its `job` as it gets before `go` is there.
    fn at_work(&self, job: &str, name: &str) -> Child {
        let program = self.program(job);
        wait_for(&self.top.join(format!("{name}.ready")));
        program
    }

    fn let_go(&self) {
        fs::write(self.top.join("go"), "").unwrap();
    }
}

fn wait_for(file: &Path) {
    let deadline = Instant::now() + PATIENCE;
    while !file.exists() {
        assert!(Instant::now() < deadline, "{} never came", file.display());
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn kill(mut program: Child) {
    program.kill().unwrap();
    program.wait().unwrap();
}

/// What the program answered.
fn answer(output: &Output) -> String {
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let answer = text.lines().find_map(|line| line.split_once("answer: "));
    answer.unwrap_or_else(|| panic!("{output:?}")).1.to_owned()
}

/// No test of its own: the other program, when one of the tests here started it.
#[test]
fn another_program() {
    let Ok(job) = std::env::var(JOB) else {
        return;
    };
    let place = Place {
        top: std::env::var_os(PLACE).unwrap().into(),
        _folder: None,
    };
    let (project, undo) = (place.project(), place.undo());
    let said = match job.split_once(' ').unwrap_or((&job, "")) {
        ("turn", name) => {
            let mut guard = place.guard(name);
            guard.call_begins("write_file");
            place.write(name, "made");
            guard.call_ended();
            guard.call_begins("execute_command");
            fs::write(place.top.join(format!("{name}.ready")), "").unwrap();
            wait_for(&place.top.join("go"));
            guard.call_ended();
            "ended".into()
        }
        ("talk", _) => {
            let _guard = place.guard("talk");
            fs::write(place.top.join("talk.ready"), "").unwrap();
            wait_for(&place.top.join("go"));
            "ended".into()
        }
        ("both", _) => {
            let mut guard = place.guard("both");
            guard.call_begins("execute_command");
            place.write("a", "new");
            place.write("b", "new too");
            guard.call_ended();
            guard.call_begins("execute_command");
            fs::write(place.top.join("both.ready"), "").unwrap();
            wait_for(&place.top.join("go"));
            "ended".into()
        }
        ("list", _) => place.labels().join(","),
        ("undo", id) => {
            let id = (!id.is_empty()).then_some(id);
            let done = undo_with_base(&project, &undo, id);
            done.map_or_else(|why| why, |done| format!("undid {}", done.label))
        }
        other => panic!("{other:?}"),
    };
    println!("\nanswer: {said}");
}

#[test]
fn every_program_that_looks_after_a_crash_sees_every_killed_turn() {
    const TURNS: usize = 6;
    for round in 0..10 {
        let place = Place::new();
        let names: Vec<String> = (0..TURNS).map(|n| format!("t{n}")).collect();
        let turns: Vec<Child> = names.iter().map(|name| place.turn_at_work(name)).collect();
        turns.into_iter().for_each(kill);

        let looks: Vec<Child> = (0..4).map(|_| place.program("list")).collect();
        for look in looks {
            let seen = answer(&look.wait_with_output().unwrap());
            assert_eq!(seen, names.join(","), "round {round}");
        }
        assert_eq!(place.labels(), names);
    }
}

#[test]
fn an_undo_next_to_another_look_takes_back_the_killed_turn_and_not_the_one_before() {
    for round in 0..15 {
        let place = Place::new();
        place.turn("before", "a", "new");
        kill(place.turn_at_work("killed"));
        let looks: Vec<Child> = (0..3).map(|_| place.program("list")).collect();
        let undo = place.program("undo");
        let undone = answer(&undo.wait_with_output().unwrap());
        assert_eq!(undone, "undid killed", "round {round}");
        for look in looks {
            look.wait_with_output().unwrap();
        }
        assert_eq!(place.read("a"), "new", "round {round}");
    }
}

#[test]
fn two_undos_at_once_are_both_in_the_journal() {
    for round in 0..10 {
        let place = Place::new();
        place.turn("one", "a", "new");
        place.turn("two", "b", "new");
        let recorded = status_with_base(&place.project(), &place.undo()).unwrap();
        let ids = recorded.undo_entries.iter().map(|turn| &turn.id);
        let undos: Vec<Child> = ids.map(|id| place.program(&format!("undo {id}"))).collect();
        for undo in undos {
            let said = answer(&undo.wait_with_output().unwrap());
            assert!(said.starts_with("undid "), "round {round}: {said}");
        }
        let recorded = status_with_base(&place.project(), &place.undo()).unwrap();
        let left = (recorded.undo_entries.len(), recorded.redo_entries.len());
        assert_eq!(left, (0, 2), "round {round}");
        assert_eq!(
            (place.read("a"), place.read("b")),
            ("old".into(), "old".into())
        );
    }
}

#[test]
fn no_file_moves_while_a_turn_of_another_program_is_at_work() {
    let place = Place::new();
    place.turn("one", "a", "new");
    place.turn("two", "b", "new");
    undo_with_base(&place.project(), &place.undo(), None).unwrap();
    let other = place.turn_at_work("other");

    let (project, undo) = (place.project(), place.undo());
    let messages = ["one".to_owned()];
    let since = Since {
        messages: &messages,
        from_ms: 1,
    };
    let refusals = [
        undo_with_base(&project, &undo, None).unwrap_err(),
        redo_with_base(&project, &undo).unwrap_err(),
        rewind_files(&project, &undo, since, "back").unwrap_err(),
    ];
    for refusal in refusals {
        assert!(refusal.contains("Wait for the active turn"), "{refusal}");
    }
    // Looking is no moving.
    assert_eq!(files_since(&project, &undo, since).unwrap().files, ["a"]);
    assert_eq!(place.labels(), ["one"]);
    assert_eq!(
        (place.read("a"), place.read("b")),
        ("new".into(), "old".into())
    );

    place.let_go();
    assert_eq!(answer(&other.wait_with_output().unwrap()), "ended");
    // The turn has its own file and nothing else.
    let recorded = status_with_base(&project, &undo).unwrap();
    let last = recorded.undo_entries.last().unwrap();
    let files: Vec<&str> = last.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(files, ["other"]);
    rewind_files(&project, &undo, since, "back").unwrap();
    assert_eq!(place.read("a"), "old");
}

#[test]
fn a_turn_that_only_talks_so_far_counts_as_at_work() {
    let place = Place::new();
    place.turn("one", "a", "new");
    let thinking = place.guard("two");
    let refusal = undo_with_base(&place.project(), &place.undo(), None).unwrap_err();
    assert!(refusal.contains("Wait for the active turn"), "{refusal}");
    drop(thinking);
    undo_with_base(&place.project(), &place.undo(), None).unwrap();
    assert_eq!(place.read("a"), "old");
}

#[test]
fn a_turn_that_was_killed_before_it_did_anything_leaves_nothing_and_holds_up_nobody() {
    let place = Place::new();
    place.turn("one", "a", "new");
    kill(place.at_work("talk", "talk"));
    assert_eq!(place.labels(), ["one"]);
    undo_with_base(&place.project(), &place.undo(), None).unwrap();
    assert_eq!(place.read("a"), "old");
    let bucket = fs::read_dir(place.undo()).unwrap().next().unwrap();
    let records = bucket.unwrap().path().join("running");
    assert_eq!(fs::read_dir(records).unwrap().count(), 0);
}

#[test]
fn a_killed_turn_goes_forward_again_when_a_file_was_put_back_by_hand() {
    let place = Place::new();
    kill(place.at_work("both", "both"));
    // The person looks at the files and puts one back before anybody asks for undo.
    place.write("b", "old");
    undo_with_base(&place.project(), &place.undo(), None).unwrap();
    assert_eq!(
        (place.read("a"), place.read("b")),
        ("old".into(), "old".into())
    );
    redo_with_base(&place.project(), &place.undo()).unwrap();
    assert_eq!(
        (place.read("a"), place.read("b")),
        ("new".into(), "new too".into())
    );
}
