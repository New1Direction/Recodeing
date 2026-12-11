//! The store: its database file, ids and blobs.

use recode_press::{Press, PressError, PressingId, blobs};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// `RPRS`.
const APPLICATION_ID: i32 = 0x5250_5253;

fn db_path(data: &Path) -> PathBuf {
    data.join("pressings").join("pressings.db")
}

fn files_under(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() { files_under(&path) } else { 1 }
        })
        .sum()
}

#[test]
fn opening_twice_keeps_one_schema() {
    let data = TempDir::new().unwrap();
    Press::open(data.path()).unwrap();
    Press::open(data.path()).unwrap();
    let conn = Connection::open(db_path(data.path())).unwrap();
    let app: i32 = conn
        .query_row("PRAGMA application_id", [], |r| r.get(0))
        .unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(app, APPLICATION_ID);
    assert_eq!(version, 1);
}

#[test]
fn a_file_from_a_newer_build_is_refused() {
    let data = TempDir::new().unwrap();
    drop(Press::open(data.path()).unwrap());
    Connection::open(db_path(data.path()))
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    assert!(matches!(
        Press::open(data.path()),
        Err(PressError::Newer { found: 99 })
    ));
}

#[test]
fn a_foreign_database_is_refused() {
    let data = TempDir::new().unwrap();
    std::fs::create_dir_all(data.path().join("pressings")).unwrap();
    let conn = Connection::open(db_path(data.path())).unwrap();
    conn.pragma_update(None, "application_id", 0x1234).unwrap();
    conn.execute_batch("CREATE TABLE other (x)").unwrap();
    drop(conn);
    assert!(matches!(
        Press::open(data.path()),
        Err(PressError::NotPressings)
    ));
}

#[test]
fn ids_are_26_lowercase_base32_and_round_trip() {
    let ids: Vec<PressingId> = (0..1000).map(|_| PressingId::new().unwrap()).collect();
    let distinct: std::collections::HashSet<&str> = ids.iter().map(PressingId::as_str).collect();
    assert_eq!(distinct.len(), 1000);
    for id in &ids {
        let text = id.as_str();
        assert_eq!(text.len(), 26, "{text}");
        assert!(
            text.bytes()
                .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)),
            "{text}"
        );
        assert_eq!(PressingId::parse(text).unwrap(), *id);
        assert_eq!(id.to_string(), text);
    }
}

#[test]
fn parse_rejects_anything_else() {
    let good = PressingId::new().unwrap().to_string();
    for bad in [
        "",
        "../x",
        &good[..25],
        &format!("{good}a"),
        &good.to_uppercase(),
    ] {
        assert!(
            matches!(PressingId::parse(bad), Err(PressError::Invalid(_))),
            "{bad:?} was accepted"
        );
    }
}

#[test]
fn a_blob_is_stored_once_under_its_hash() {
    let data = TempDir::new().unwrap();
    let press = Press::open(data.path()).unwrap();
    let first = blobs::put(press.dir(), b"hello").unwrap();
    let second = blobs::put(press.dir(), b"hello").unwrap();
    assert_eq!(first, second);
    assert_eq!(
        first,
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
    assert_eq!(files_under(&press.dir().join("blobs")), 1);
    assert_eq!(
        std::fs::read(blobs::path(press.dir(), &first)).unwrap(),
        b"hello"
    );
}
