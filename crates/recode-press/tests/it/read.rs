//! Reading, listing and restoring.

use crate::edit::{edit, request};
use crate::publish::{PAGE, again, file, first};
use recode_press::read::ListFilter;
use recode_press::{Press, PressError, PressingId};
use tempfile::TempDir;

fn store() -> (TempDir, Press) {
    let data = TempDir::new().unwrap();
    let press = Press::open(data.path()).unwrap();
    (data, press)
}

fn bytes_of(press: &Press, id: &PressingId, version: u32, path: &str) -> Vec<u8> {
    std::fs::read(press.open_file(id, version, path).unwrap().blob).unwrap()
}

#[test]
fn a_non_text_file_is_refused() {
    let (_data, press) = store();
    let png = vec![0x89, 0x50, 0xff, 0xfe];
    let id = press
        .publish(first(
            "Logo",
            vec![file("index.html", PAGE), file("logo.png", png)],
        ))
        .unwrap()
        .id;
    assert!(matches!(
        press.edit(request(&id, 1, "logo.png", vec![edit("P", "Q")])),
        Err(PressError::NotText { path }) if path == "logo.png"
    ));
    assert!(matches!(
        press.read_text(&id, None, "logo.png", 1, 10),
        Err(PressError::NotText { path }) if path == "logo.png"
    ));
    assert_eq!(press.get(&id).unwrap().summary.version, 1);
}

#[test]
fn read_text_pages_by_line() {
    let (_data, press) = store();
    let lines: String = (1..=10).map(|n| format!("line {n}\n")).collect();
    let id = press
        .publish(first(
            "Lines",
            vec![file("index.html", PAGE), file("notes.txt", lines)],
        ))
        .unwrap()
        .id;
    let part = press.read_text(&id, Some(1), "notes.txt", 4, 3).unwrap();
    assert_eq!(part.text, "line 4\nline 5\nline 6\n");
    assert_eq!(part.total_lines, 10);
    assert_eq!(part.next_offset, Some(7));
    assert_eq!(part.version, 1);
    let last = press.read_text(&id, None, "notes.txt", 9, 5).unwrap();
    assert_eq!(last.text, "line 9\nline 10\n");
    assert_eq!(last.next_offset, None);
}

#[test]
fn a_restore_is_a_new_version_equal_to_the_old_one() {
    let (_data, press) = store();
    let id = press
        .publish(first(
            "Report",
            vec![file("index.html", PAGE), file("data.json", "[1]")],
        ))
        .unwrap()
        .id;
    press
        .publish(again(
            &id,
            Some(1),
            vec![file("data.json", "[2]"), file("extra.css", "p{}")],
        ))
        .unwrap();
    let restored = press.restore(&id, 1, "you").unwrap();
    assert_eq!(restored.version, 3);
    assert_eq!(bytes_of(&press, &id, 3, "data.json"), b"[1]");
    assert!(matches!(
        press.open_file(&id, 3, "extra.css"),
        Err(PressError::NotFound)
    ));
    let detail = press.get(&id).unwrap();
    assert_eq!(detail.versions[0].number, 3);
    assert_eq!(detail.versions[0].label, "restored from v1");
    assert_eq!(detail.versions[0].author, "you");
}

#[test]
fn list_filters_by_words_in_the_title() {
    let (_data, press) = store();
    for title in ["Quarterly sales report", "Sales map", "Team photo"] {
        press
            .publish(first(title, vec![file("index.html", PAGE)]))
            .unwrap();
    }
    let titles = |query: Option<&str>| -> Vec<String> {
        let filter = ListFilter {
            query: query.map(str::to_owned),
            limit: 50,
            ..ListFilter::default()
        };
        let mut found: Vec<String> = press
            .list(&filter)
            .unwrap()
            .into_iter()
            .map(|s| s.title)
            .collect();
        found.sort();
        found
    };
    assert_eq!(
        titles(Some("sales")),
        ["Quarterly sales report", "Sales map"]
    );
    assert_eq!(titles(Some("SALES report")), ["Quarterly sales report"]);
    assert_eq!(titles(None).len(), 3);
}

#[test]
fn a_deleted_pressing_is_not_listed_and_its_files_are_not_found() {
    let (_data, press) = store();
    let id = press
        .publish(first("Gone", vec![file("index.html", PAGE)]))
        .unwrap()
        .id;
    press.confirm_delete(&id, crate::delete::now()).unwrap();
    assert!(press.list(&ListFilter::default()).unwrap().is_empty());
    assert!(matches!(
        press.open_file(&id, 1, "index.html"),
        Err(PressError::NotFound)
    ));
    assert!(matches!(
        press.read_text(&id, None, "index.html", 1, 5),
        Err(PressError::NotFound)
    ));
}
