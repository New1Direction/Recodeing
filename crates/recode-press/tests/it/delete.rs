//! Deletes: agents request, the person confirms, and cleanup comes 30 days later.

use crate::publish::{PAGE, file, first};
use recode_press::read::ListFilter;
use recode_press::{Press, PressError, PressingId, blobs};
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::TempDir;

const DAY_MS: i64 = 86_400_000;

pub(crate) fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

fn store_with(titles: &[&str]) -> (TempDir, Press, Vec<PressingId>) {
    let data = TempDir::new().unwrap();
    let press = Press::open(data.path()).unwrap();
    let ids = titles
        .iter()
        .map(|t| {
            press
                .publish(first(t, vec![file("index.html", PAGE)]))
                .unwrap()
                .id
        })
        .collect();
    (data, press, ids)
}

fn listed(press: &Press, deleted: bool) -> usize {
    let filter = ListFilter {
        deleted,
        ..ListFilter::default()
    };
    press.list(&filter).unwrap().len()
}

#[test]
fn a_request_hides_nothing() {
    let (_data, press, ids) = store_with(&["One"]);
    press.request_delete(&ids[0], "Claude Code").unwrap();
    assert_eq!(listed(&press, false), 1);
    let summary = press.get(&ids[0]).unwrap().summary;
    assert_eq!(summary.delete_requested_by.as_deref(), Some("Claude Code"));
    press.open_file(&ids[0], 1, "index.html").unwrap();
}

#[test]
fn keep_clears_a_request() {
    let (_data, press, ids) = store_with(&["One"]);
    press.request_delete(&ids[0], "Codex").unwrap();
    press.keep(&ids[0]).unwrap();
    assert_eq!(
        press.get(&ids[0]).unwrap().summary.delete_requested_by,
        None
    );
}

#[test]
fn a_confirmed_delete_hides_the_pressing_and_undelete_brings_it_back() {
    let (_data, press, ids) = store_with(&["One", "Two"]);
    press.request_delete(&ids[0], "Codex").unwrap();
    press.confirm_delete(&ids[0], now()).unwrap();
    assert_eq!(listed(&press, false), 1);
    assert_eq!(listed(&press, true), 1);
    assert!(matches!(press.get(&ids[0]), Err(PressError::NotFound)));
    assert!(matches!(
        press.request_delete(&ids[0], "Codex"),
        Err(PressError::NotFound)
    ));
    press.undelete(&ids[0]).unwrap();
    assert_eq!(listed(&press, false), 2);
    assert_eq!(listed(&press, true), 0);
    let summary = press.get(&ids[0]).unwrap().summary;
    assert_eq!(summary.delete_requested_by, None);
    assert!(matches!(press.undelete(&ids[0]), Err(PressError::NotFound)));
}

#[test]
fn purge_waits_30_days() {
    let (_data, press, ids) = store_with(&["One"]);
    let blob = press.open_file(&ids[0], 1, "index.html").unwrap().blob;
    let deleted_at = now();
    press.confirm_delete(&ids[0], deleted_at).unwrap();

    let early = press.purge(deleted_at + 29 * DAY_MS).unwrap();
    assert_eq!((early.pressings, early.blobs), (0, 0));
    assert_eq!(listed(&press, true), 1);
    assert!(blob.exists());

    let late = press.purge(deleted_at + 31 * DAY_MS).unwrap();
    assert_eq!((late.pressings, late.blobs), (1, 1));
    assert_eq!(listed(&press, true), 0);
    assert!(!blob.exists());
    assert!(matches!(press.undelete(&ids[0]), Err(PressError::NotFound)));
}

#[test]
fn purge_keeps_a_blob_another_pressing_uses() {
    let (_data, press, ids) = store_with(&["One", "Two"]);
    let deleted_at = now();
    press.confirm_delete(&ids[0], deleted_at).unwrap();
    let report = press.purge(deleted_at + 31 * DAY_MS).unwrap();
    assert_eq!((report.pressings, report.blobs), (1, 0));
    let blob = press.open_file(&ids[1], 1, "index.html").unwrap().blob;
    assert_eq!(std::fs::read(blob).unwrap(), PAGE.as_bytes());
}

/// A publish stores its blobs before it commits the version that names them, so a purge running
/// between the two must not take them.
#[test]
fn purge_spares_a_blob_written_moments_ago() {
    let (_data, press, _ids) = store_with(&[]);
    let hash = blobs::put(press.dir(), b"about to be named").unwrap();
    let path = blobs::path(press.dir(), &hash);
    assert_eq!(press.purge(now()).unwrap().blobs, 0);
    assert!(path.exists());
    assert_eq!(press.purge(now() + 2 * 3_600_000).unwrap().blobs, 1);
    assert!(!path.exists());
}

/// Storing bytes that are already there counts as writing them now, so an old unnamed blob that
/// a publish is about to name again is spared too.
#[test]
fn storing_an_old_blob_again_makes_it_fresh() {
    let (_data, press, _ids) = store_with(&[]);
    let hash = blobs::put(press.dir(), b"old bytes").unwrap();
    let path = blobs::path(press.dir(), &hash);
    let long_ago = SystemTime::now() - std::time::Duration::from_secs(90 * 86_400);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    blobs::put(press.dir(), b"old bytes").unwrap();
    assert_eq!(press.purge(now()).unwrap().blobs, 0);
    assert!(path.exists());
}
