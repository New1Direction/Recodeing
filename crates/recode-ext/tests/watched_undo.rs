//! Somebody who watches the looks that undo takes, such as the recording of a conversation.

use recode_ext::turn_undo::{Changes, Look, TurnUndoGuard, View, Watch};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct Place {
    _top: tempfile::TempDir,
    project: PathBuf,
    undo: PathBuf,
}

impl Place {
    fn new(files: &[(&str, &str)]) -> Self {
        let top = tempfile::tempdir().unwrap();
        let (project, undo) = (top.path().join("project"), top.path().join("undo"));
        let place = Self {
            _top: top,
            project,
            undo,
        };
        fs::create_dir(&place.project).unwrap();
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

    fn remove(&self, name: &str) {
        fs::remove_file(self.project.join(name)).unwrap();
    }

    fn watched(&self, by: &Arc<Watcher>) -> TurnUndoGuard {
        let guard = TurnUndoGuard::capture(&self.project, &self.undo, "a turn");
        guard.watched_by(Arc::clone(by) as Arc<dyn Watch>)
    }
}

/// Writes down what it hears.
#[derive(Default)]
struct Watcher {
    heard: Mutex<Vec<String>>,
    /// Whether it has no time as the turn begins.
    is_late: bool,
}

impl Watcher {
    fn say(&self, text: String) {
        self.heard.lock().unwrap().push(text);
    }

    fn heard(&self) -> Vec<String> {
        std::mem::take(&mut self.heard.lock().unwrap())
    }
}

fn text(content: Option<&[u8]>) -> String {
    content.map_or("-".to_owned(), |bytes| {
        String::from_utf8_lossy(bytes).into_owned()
    })
}

impl Watch for Watcher {
    fn begins(&self, project: &View<'_>, is_last: bool) -> bool {
        if self.is_late && !is_last {
            self.say("later".to_owned());
            return false;
        }
        let files = project.files().map(|file| {
            assert_eq!(file.content, project.content(file.path));
            assert!(file.modified.is_some() && file.mode.is_some());
            format!("{}={}", file.path, text(file.content))
        });
        let files: Vec<String> = files.collect();
        self.say(format!("begins: {}", files.join(" ")));
        true
    }

    fn looked(&self, call: Option<&str>, changes: &Changes<'_>) {
        let files = changes.files.iter().map(|file| {
            let (before, now) = (&changes.before, &changes.now);
            let sides = [before, now].map(|side| text(side.content(&file.path)));
            format!("{}: {} > {}", file.path, sides[0], sides[1])
        });
        let missed = changes.missed.iter().map(|name| format!("{name}: ?"));
        let all: Vec<String> = files.chain(missed).collect();
        self.say(format!("{}: {}", call.unwrap_or("end"), all.join(", ")));
    }
}

#[test]
fn a_watcher_hears_how_the_turn_begins_and_what_each_call_changed_since() {
    let place = Place::new(&[("a", "one"), ("src/b", "two")]);
    let watcher = Arc::new(Watcher::default());
    let mut guard = place.watched(&watcher);
    guard.call_begins("patch");
    place.write("a", "ONE");
    guard.look_after(Some("call-1"));
    guard.call_begins("execute_command");
    place.write("new", "three");
    place.remove("src/b");
    guard.look_after(Some("call-2"));
    guard.call_begins("execute_command");
    guard.look_after(Some("call-3"));
    // Nobody looks after a call that broke off. The end of the turn does.
    guard.call_begins("patch");
    place.write("a", "one");
    drop(guard);
    assert_eq!(
        watcher.heard(),
        [
            "begins: a=one src/b=two",
            "call-1: a: one > ONE",
            "call-2: a: one > ONE, new: - > three, src/b: two > -",
            "call-3: a: one > ONE, new: - > three, src/b: two > -",
            "end: new: - > three, src/b: two > -",
        ]
    );
}

#[test]
fn a_turn_without_a_call_begins_and_ends() {
    let place = Place::new(&[("a", "one")]);
    let watcher = Arc::new(Watcher::default());
    drop(place.watched(&watcher));
    assert_eq!(watcher.heard(), ["begins: a=one", "end: "]);
}

#[test]
fn a_watcher_without_time_is_asked_again_before_the_first_call_changes_anything() {
    let place = Place::new(&[("a", "one")]);
    let watcher = Arc::new(Watcher {
        is_late: true,
        ..Watcher::default()
    });
    let mut guard = place.watched(&watcher);
    guard.call_begins("patch");
    place.write("a", "two");
    guard.look_after(Some("call-1"));
    guard.call_begins("patch");
    guard.look_after(Some("call-2"));
    drop(guard);
    assert_eq!(
        watcher.heard(),
        [
            "later",
            "begins: a=one",
            "call-1: a: one > two",
            "call-2: a: one > two",
            "end: a: one > two",
        ]
    );
    // Without a call it never is, and nothing was changed that would need it.
    drop(place.watched(&watcher));
    assert_eq!(watcher.heard(), ["later", "end: "]);
}

#[test]
fn a_file_that_a_call_names_is_known_from_before_it_although_no_look_saw_it() {
    let place = Place::new(&[("a", "one")]);
    let watcher = Arc::new(Watcher::default());
    let guard = TurnUndoGuard::capture_by(&place.project, &place.undo, "", Look::NamedFiles);
    let mut guard = guard.watched_by(Arc::clone(&watcher) as Arc<dyn Watch>);
    guard.capture_before_edit("a");
    guard.call_begins("patch");
    place.write("a", "two");
    guard.look_after(Some("call-1"));
    drop(guard);
    assert_eq!(
        watcher.heard(),
        [
            "begins: ",
            "call-1: a: one > two, ./: ?",
            "end: a: one > two"
        ]
    );
}

/// What a look says beside the files themselves.
struct Asks(Mutex<Vec<(String, bool, bool)>>, PathBuf);

impl Watch for Asks {
    fn begins(&self, project: &View<'_>, _: bool) -> bool {
        assert_eq!(project.unseen(), Vec::<String>::new());
        let names = ["a", "gone", "log/x.log", "log/keep", "target/out", "x.log"];
        let mut said = self.0.lock().unwrap();
        for name in names {
            let is_ignored = project.is_ignored(&self.1, name);
            said.push((name.to_owned(), project.lacks(name), is_ignored));
        }
        true
    }

    fn looked(&self, _: Option<&str>, _: &Changes<'_>) {}
}

#[test]
fn a_look_tells_what_is_certainly_not_there_and_what_git_ignores() {
    let place = Place::new(&[
        ("a", "one"),
        (".git/HEAD", "ref: refs/heads/main"),
        (".gitignore", "*.log\n/target\n"),
        ("log/.gitignore", "!keep\n"),
        ("log/x.log", "x"),
        ("log/keep", "x"),
        ("target/out", "x"),
    ]);
    let asks = Arc::new(Asks(Mutex::default(), place.project.clone()));
    let guard = TurnUndoGuard::capture(&place.project, &place.undo, "");
    drop(guard.watched_by(Arc::clone(&asks) as Arc<dyn Watch>));
    let said = asks.0.lock().unwrap().clone();
    let expected = [
        ("a", false, false),
        ("gone", true, false),
        ("log/x.log", false, true),
        ("log/keep", false, false),
        // Its folder was passed over, so nobody knows what is in it.
        ("target/out", false, true),
        ("x.log", true, true),
    ];
    let expected = expected.map(|(name, lacks, ignored)| (name.to_owned(), lacks, ignored));
    assert_eq!(said, expected);
}
