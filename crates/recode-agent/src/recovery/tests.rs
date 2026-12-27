use super::*;
use crate::turn_undo::{TurnUndoEntry, TurnUndoGuard};
use recode_core::{Gain, ModelRef, RunId};
use recode_store::NewTake;
use std::fs;

struct Place {
    top: tempfile::TempDir,
    here: Recovery,
}

impl Place {
    /// A project in which one turn wrote `new` to the file `a`, which held `old`.
    fn after_a_turn() -> Self {
        let top = tempfile::tempdir().unwrap();
        let root = top.path().canonicalize().unwrap().join("project");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a"), "old").unwrap();
        fs::write(root.join("mine"), "untouched").unwrap();
        let copies = top.path().join("undo");
        let turn = TurnUndoGuard::capture(&root, &copies, "change a");
        fs::write(root.join("a"), "new").unwrap();
        drop(turn);
        let store = Some(Arc::new(Store::open_in_memory().unwrap()));
        let here = Recovery {
            root,
            copies,
            store,
        };
        Self { top, here }
    }

    fn a(&self) -> String {
        fs::read_to_string(self.here.root.join("a")).unwrap()
    }

    fn start_turn(&self, root: &str) {
        let store = self.here.store.as_ref().unwrap();
        let new = NewTake::new(root, root, Gain::Hot, ModelRef::new("mock", "m"));
        let take = store.create_take(&new).unwrap().id;
        store.start_run(&take, &RunId::new()).unwrap();
    }
}

fn code<T>(result: Result<T, RecoveryError>) -> &'static str {
    result.err().unwrap().code()
}

#[tokio::test]
async fn a_chat_says_what_it_undid_and_redid_and_when_there_is_nothing_left() {
    let place = Place::after_a_turn();
    let here = || place.here.clone();
    let listed = here().undo_command(Some(" list ")).await.unwrap();
    assert!(
        listed.starts_with("Undo stack (1) · Redo stack (0):"),
        "{listed}"
    );
    assert!(listed.ends_with(" — change a (1 file(s))"), "{listed}");

    let undone = here().undo_command(None).await.unwrap();
    assert!(undone.starts_with("↩ Undid "), "{undone}");
    assert!(
        undone.ends_with(" (1 file(s) restored: a). Run `/redo` to re-apply."),
        "{undone}"
    );
    assert_eq!(place.a(), "old");
    let refused = here().undo_command(None).await.unwrap_err();
    assert_eq!(refused.code(), "nothing_to_undo");
    assert_eq!(refused.to_string(), "Nothing to undo in this project yet.");

    let redone = here().redo_command().await.unwrap();
    assert!(redone.ends_with(" (1 file(s) re-applied)."), "{redone}");
    assert_eq!(place.a(), "new");
    assert_eq!(code(here().redo_command().await), "nothing_to_redo");
    let mine = fs::read_to_string(place.here.root.join("mine")).unwrap();
    assert_eq!(mine, "untouched");
}

#[test]
fn a_refusal_has_the_code_of_its_reason_and_changes_nothing() {
    let place = Place::after_a_turn();
    for id in ["never-was", " "] {
        assert_eq!(code(place.here.undo(Some(id))), "undo_not_found");
    }
    fs::write(place.here.root.join("a"), "new, and mine").unwrap();
    let known = place.here.recorded().unwrap().undo_entries[0].id.clone();
    assert_eq!(code(place.here.undo(None)), "undo_refused");
    assert_eq!(code(place.here.undo(Some(&known))), "undo_refused");
    assert_eq!(place.a(), "new, and mine");
    // It can still be undone once the file is as the turn left it.
    fs::write(place.here.root.join("a"), "new").unwrap();
    place.here.undo(Some(&known)).unwrap();
    fs::write(place.here.root.join("a"), "old, and mine").unwrap();
    assert_eq!(code(place.here.redo()), "redo_refused");
    assert_eq!(place.a(), "old, and mine");
}

#[tokio::test]
async fn a_damaged_list_of_turns_is_not_an_empty_one() {
    let place = Place::after_a_turn();
    let bucket = fs::read_dir(&place.here.copies).unwrap().next().unwrap();
    let journal = bucket.unwrap().path().join("journal.json");
    fs::write(&journal, "{\"undo_stack\": [").unwrap();
    for refused in [
        place.here.clone().undo_command(Some("list")).await,
        place.here.clone().undo_command(None).await,
        place.here.clone().redo_command().await,
    ] {
        let refused = refused.unwrap_err();
        assert_eq!(refused.code(), "state_file_damaged");
        assert!(refused.to_string().contains("journal.json"), "{refused}");
    }
    assert_eq!(place.a(), "new");
    let left = fs::read_to_string(&journal).unwrap();
    assert_eq!(left, "{\"undo_stack\": [");
}

#[test]
fn a_turn_at_work_in_this_project_is_waited_for_and_one_elsewhere_is_not() {
    let place = Place::after_a_turn();
    place.start_turn("/somewhere/else");
    place.here.undo(None).unwrap();
    place.here.redo().unwrap();

    place.start_turn(&place.here.root.to_string_lossy());
    let refused = place.here.undo(None).unwrap_err();
    assert_eq!(refused.code(), "turn_running");
    assert_eq!(
        refused.to_string(),
        "Wait for the active turn to finish before undoing changes."
    );
    assert_eq!(code(place.here.redo()), "turn_running");
    assert_eq!(place.a(), "new");
}

/// A chat with `--no-save` has no database of its own, and `recode undo` has no chat at all.
#[test]
fn a_turn_at_work_is_waited_for_without_a_saved_chat_too() {
    let mut place = Place::after_a_turn();
    let database = place.top.path().join("recode.db");
    place.here.store = Some(Arc::new(Store::open(database).unwrap()));
    place.start_turn(&place.here.root.to_string_lossy());
    let unsaved = Recovery {
        store: None,
        ..place.here.clone()
    };
    assert_eq!(code(unsaved.undo(None)), "turn_running");
    assert_eq!(code(unsaved.redo()), "turn_running");
    assert_eq!(place.a(), "new");
}

/// The turn of another process, which its record shows, whatever the database knows.
#[test]
fn a_turn_that_is_not_in_the_database_is_waited_for() {
    let place = Place::after_a_turn();
    let turn = TurnUndoGuard::capture(&place.here.root, &place.here.copies, "still at work");
    assert_eq!(code(place.here.undo(None)), "turn_running");
    assert_eq!(place.a(), "new");
    drop(turn);
    place.here.undo(None).unwrap();
    assert_eq!(place.a(), "old");
}

#[test]
fn a_folder_without_saved_conversations_has_nothing_running_and_a_missing_one_is_an_error() {
    let place = Place::after_a_turn();
    let dirs = Dirs {
        home: place.top.path().into(),
        config: place.top.path().join("config"),
        data: place.top.path().into(),
        cache: place.top.path().join("cache"),
    };
    let here = Recovery::in_folder(&place.here.root, &dirs).unwrap();
    assert!(here.store.is_none());
    assert!(!dirs.db_file().exists(), "looking must not make a database");
    here.undo(None).unwrap();
    assert_eq!(place.a(), "old");
    let missing = Recovery::in_folder(&place.top.path().join("gone"), &dirs);
    assert_eq!(code(missing), "project_error");
}

#[test]
fn the_newest_turns_come_first_and_a_long_list_is_cut() {
    let entry = |n: u64, touches_app_db| TurnUndoEntry {
        id: format!("t{n}"),
        created_ms: n,
        order: n,
        label: format!("turn {n}"),
        files: Vec::new(),
        touches_app_db,
        message: None,
        turns: Vec::new(),
        cut_off: None,
    };
    let mut recorded = TurnUndoStatus {
        can_undo: true,
        can_redo: false,
        undo_entries: vec![entry(1, false), entry(2, false), entry(3, true)],
        redo_entries: Vec::new(),
        missed: Vec::new(),
    };
    assert_eq!(
        recorded_text(&recorded, 2),
        "Undo stack (3) · Redo stack (0):\n  t3 — turn 3 (0 file(s) + App DB)\n  t2 — turn 2 (0 file(s))"
    );
    recorded.missed = vec!["big".into()];
    let listed = recorded_text(&recorded, 2);
    let last = listed.lines().last().unwrap();
    assert!(
        last.contains("no copy of them") && last.contains("`big`"),
        "{listed}"
    );
    recorded.missed.clear();
    recorded.undo_entries.clear();
    assert_eq!(
        recorded_text(&recorded, 2),
        "No per-turn undo snapshots recorded in this project yet."
    );
}
