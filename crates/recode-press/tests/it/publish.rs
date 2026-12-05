//! Publishing: file rules, the first publish, and republishing against a base version.

use recode_press::files::{self, MAX_FILE_BYTES, MAX_FILES, MAX_PAGE_BYTES};
use recode_press::{Kind, NewFile, Press, PressError, PressingId, PublishRequest};
use rusqlite::Connection;
use tempfile::TempDir;

pub(crate) const PAGE: &str = "<!DOCTYPE html><title>t</title><p>hello</p>";

pub(crate) fn file(path: &str, bytes: impl Into<Vec<u8>>) -> NewFile {
    NewFile {
        path: path.to_owned(),
        bytes: bytes.into(),
    }
}

pub(crate) fn first(title: &str, files: Vec<NewFile>) -> PublishRequest {
    PublishRequest {
        id: None,
        base_version: None,
        title: Some(title.to_owned()),
        icon: None,
        kind: Kind::Page,
        label: String::new(),
        author: "test".to_owned(),
        files,
        remove: Vec::new(),
    }
}

pub(crate) fn again(id: &PressingId, base: Option<u32>, files: Vec<NewFile>) -> PublishRequest {
    PublishRequest {
        id: Some(id.clone()),
        base_version: base,
        title: None,
        ..first("unused", files)
    }
}

/// The paths of one version's files, read straight from the database.
fn paths_of(press: &Press, id: &PressingId, version: u32) -> Vec<String> {
    let conn = Connection::open(press.dir().join("pressings.db")).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT path FROM version_files WHERE pressing_id = ?1 AND number = ?2 ORDER BY path",
        )
        .unwrap();
    stmt.query_map((id.as_str(), version), |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn store() -> (TempDir, Press) {
    let data = TempDir::new().unwrap();
    let press = Press::open(data.path()).unwrap();
    (data, press)
}

#[test]
fn a_first_publish_is_version_1_and_private() {
    let (_data, press) = store();
    let published = press
        .publish(first("Report", vec![file("index.html", PAGE)]))
        .unwrap();
    assert_eq!(published.version, 1);
    assert_eq!(published.title, "Report");
    assert_eq!(published.files, 1);
    assert_eq!(paths_of(&press, &published.id, 1), ["index.html"]);
}

#[test]
fn republishing_needs_the_live_version() {
    let (_data, press) = store();
    let id = press
        .publish(first("Report", vec![file("index.html", PAGE)]))
        .unwrap()
        .id;
    press
        .publish(again(&id, Some(1), vec![file("index.html", PAGE)]))
        .unwrap();
    assert!(matches!(
        press.publish(again(&id, Some(1), vec![file("index.html", PAGE)])),
        Err(PressError::Conflict { live: 2 })
    ));
    assert!(matches!(
        press.publish(again(&id, None, vec![file("index.html", PAGE)])),
        Err(PressError::MissingBase { live: 2 })
    ));
    let third = press
        .publish(again(&id, Some(2), vec![file("index.html", PAGE)]))
        .unwrap();
    assert_eq!(third.version, 3);
    assert_eq!(third.title, "Report");
}

#[test]
fn a_republish_keeps_files_it_does_not_name() {
    let (_data, press) = store();
    let files = vec![file("index.html", PAGE), file("data.json", "[1]")];
    let id = press.publish(first("Report", files)).unwrap().id;
    press
        .publish(again(&id, Some(1), vec![file("index.html", PAGE)]))
        .unwrap();
    assert_eq!(paths_of(&press, &id, 2), ["data.json", "index.html"]);
}

#[test]
fn remove_drops_a_file() {
    let (_data, press) = store();
    let files = vec![file("index.html", PAGE), file("data.json", "[1]")];
    let id = press.publish(first("Report", files)).unwrap().id;
    let mut request = again(&id, Some(1), Vec::new());
    request.remove = vec!["data.json".to_owned(), "never-there.css".to_owned()];
    press.publish(request).unwrap();
    assert_eq!(paths_of(&press, &id, 2), ["index.html"]);
}

#[test]
fn index_html_is_missing_at_the_top_of_the_files() {
    let (_data, press) = store();
    match press.publish(first("Site", vec![file("site/index.html", PAGE)])) {
        Err(PressError::Invalid(message)) => {
            assert_eq!(message, "index.html is missing at the top of the files");
        }
        other => panic!("expected Invalid, got {:?}", other.map(|p| p.version)),
    }
}

#[test]
fn index_html_must_read_as_html() {
    let (_data, press) = store();
    assert!(matches!(
        press.publish(first("Plain", vec![file("index.html", "hello")])),
        Err(PressError::NotHtml)
    ));
    press
        .publish(first(
            "Bom",
            vec![file("index.html", "\u{feff}  <!doctype HTML><p>x")],
        ))
        .unwrap();
}

#[test]
fn the_doctype_must_end_after_html() {
    let (_data, press) = store();
    for wrong in [
        "<!doctype htmlx><p>x",
        "<!DOCTYPE html5><p>x",
        "<!doctype html",
    ] {
        assert!(
            matches!(
                press.publish(first("Wrong", vec![file("index.html", wrong)])),
                Err(PressError::NotHtml)
            ),
            "{wrong:?} was accepted"
        );
    }
    for right in [
        "<!DOCTYPE html>",
        "<!doctype html ><p>x",
        "<!DOCTYPE html\n><p>x",
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"x\"><p>x",
    ] {
        press
            .publish(first("Right", vec![file("index.html", right)]))
            .unwrap_or_else(|e| panic!("{right:?} was refused: {e}"));
    }
}

#[test]
fn limits_are_enforced() {
    let (_data, press) = store();
    let mut many = vec![file("index.html", PAGE)];
    many.extend((0..256).map(|n| file(&format!("f{n}.txt"), "x")));
    match press.publish(first("Many", many)) {
        Err(PressError::TooLarge(message)) => {
            assert!(message.contains("257 files; the limit is 256"), "{message}");
        }
        other => panic!("expected TooLarge, got {:?}", other.map(|p| p.version)),
    }
    assert_eq!(MAX_FILES, 256);

    let big_file = vec![b'x'; MAX_FILE_BYTES + 1];
    assert!(matches!(
        press.publish(first(
            "Big",
            vec![file("index.html", PAGE), file("big.bin", big_file)]
        )),
        Err(PressError::TooLarge(_))
    ));

    let mut big_page = PAGE.as_bytes().to_vec();
    big_page.resize(MAX_PAGE_BYTES + 1, b' ');
    assert!(matches!(
        press.publish(first("Big page", vec![file("index.html", big_page)])),
        Err(PressError::TooLarge(_))
    ));
}

#[test]
fn bad_paths_are_refused() {
    for bad in ["/a", "a/../b", "a\\b", ".env", "a//b", "", "a/./b", "a\0b"] {
        assert!(
            matches!(files::validate_path(bad), Err(PressError::Invalid(_))),
            "{bad:?} was accepted"
        );
    }
    assert!(matches!(
        files::validate_path(&"a".repeat(256)),
        Err(PressError::Invalid(_))
    ));
    files::validate_path("css/site.css").unwrap();
    files::validate_path("index.html").unwrap();
}

#[test]
fn media_types_follow_the_extension() {
    assert_eq!(files::media_type("x.JS"), "text/javascript");
    assert_eq!(files::media_type("index.html"), "text/html; charset=utf-8");
    assert_eq!(files::media_type("data.json"), "application/json");
    assert_eq!(files::media_type("x.woff2"), "font/woff2");
    assert_eq!(files::media_type("x.bin"), "application/octet-stream");
    assert_eq!(files::media_type("Makefile"), "application/octet-stream");
}
