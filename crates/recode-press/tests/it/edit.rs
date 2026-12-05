//! Edits: text replacements that apply exactly or not at all.

use crate::publish::{PAGE, file, first};
use recode_press::edit::{Edit, EditError, EditRequest, apply_edits};
use recode_press::{Press, PressError, PressingId};
use tempfile::TempDir;

pub(crate) fn edit(old: &str, new: &str) -> Edit {
    Edit {
        old_text: old.to_owned(),
        new_text: new.to_owned(),
    }
}

pub(crate) fn request(id: &PressingId, base: u32, path: &str, edits: Vec<Edit>) -> EditRequest {
    EditRequest {
        id: id.clone(),
        base_version: base,
        path: path.to_owned(),
        edits,
        label: String::new(),
        author: "test".to_owned(),
    }
}

fn store_with_page() -> (TempDir, Press, PressingId) {
    let data = TempDir::new().unwrap();
    let press = Press::open(data.path()).unwrap();
    let id = press
        .publish(first("Page", vec![file("index.html", PAGE)]))
        .unwrap()
        .id;
    (data, press, id)
}

#[test]
fn apply_edits_replaces_each_old_text_found_once() {
    let out = apply_edits("one two three", &[edit("one", "1"), edit("three", "3")]).unwrap();
    assert_eq!(out, "1 two 3");
}

#[test]
fn an_old_text_found_twice_is_ambiguous_and_changes_nothing() {
    assert_eq!(
        apply_edits("a b a", &[edit("a", "x")]),
        Err(EditError::Ambiguous { index: 0, count: 2 })
    );
    // Overlapping occurrences count too: "aa" occurs twice in "aaa".
    assert_eq!(
        apply_edits("aaa", &[edit("aa", "b")]),
        Err(EditError::Ambiguous { index: 0, count: 2 })
    );
}

#[test]
fn a_missing_old_text_changes_nothing() {
    assert_eq!(
        apply_edits("one two", &[edit("one", "1"), edit("nine", "9")]),
        Err(EditError::NotFound { index: 1 })
    );
    let (_data, press, id) = store_with_page();
    let result = press.edit(request(
        &id,
        1,
        "index.html",
        vec![edit("hello", "hi"), edit("nine", "9")],
    ));
    assert!(matches!(
        result,
        Err(PressError::Edit(EditError::NotFound { index: 1 }))
    ));
    assert_eq!(press.get(&id).unwrap().summary.version, 1);
}

#[test]
fn edits_apply_to_the_text_as_it_stands() {
    let out = apply_edits("cat", &[edit("cat", "dog"), edit("dog", "bird")]).unwrap();
    assert_eq!(out, "bird");
}

#[test]
fn an_empty_old_text_is_refused() {
    assert_eq!(
        apply_edits("text", &[edit("", "x")]),
        Err(EditError::Empty { index: 0 })
    );
}

#[test]
fn editing_a_stale_version_is_a_conflict() {
    let (_data, press, id) = store_with_page();
    let second = press
        .edit(request(&id, 1, "index.html", vec![edit("hello", "hi")]))
        .unwrap();
    assert_eq!(second.version, 2);
    assert!(matches!(
        press.edit(request(&id, 1, "index.html", vec![edit("hi", "hey")])),
        Err(PressError::Conflict { live: 2 })
    ));
    let text = press
        .read_text(&id, None, "index.html", 1, 100)
        .unwrap()
        .text;
    assert!(text.contains("<p>hi</p>"), "{text}");
}
