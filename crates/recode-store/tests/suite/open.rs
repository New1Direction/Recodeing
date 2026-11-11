//! Opening a database: migrations, the version check, reopening, several processes at once.

use crate::common::*;
use recode_core::Coded;
use recode_store::{APPLICATION_ID, SCHEMA_VERSION, Store, StoreError};
use rusqlite::Connection;
use std::sync::Barrier;

fn pragma<T: rusqlite::types::FromSql>(path: &std::path::Path, name: &str) -> T {
    Connection::open(path)
        .unwrap()
        .query_row(&format!("PRAGMA {name}"), [], |row| row.get(0))
        .unwrap()
}

#[test]
fn a_new_file_is_created_and_migrated_from_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deep").join("er").join("recode.db");
    let store = Store::open(&path).unwrap();

    assert!(path.is_file());
    assert_eq!(store.path(), Some(path.as_path()));
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    let applied = store.applied_migrations().unwrap();
    assert_eq!(applied.len() as i64, SCHEMA_VERSION);
    assert_eq!(
        applied.iter().map(|m| m.version).collect::<Vec<_>>(),
        (1..=SCHEMA_VERSION).collect::<Vec<_>>()
    );

    assert_eq!(pragma::<i32>(&path, "application_id"), APPLICATION_ID);
    assert_eq!(pragma::<i64>(&path, "user_version"), SCHEMA_VERSION);
    assert_eq!(pragma::<String>(&path, "journal_mode"), "wal");
}

#[cfg(unix)]
#[test]
fn a_new_file_is_private_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = Store::open(&path).unwrap();
    new_take(&store);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "{mode:o}");
}

#[test]
fn an_open_store_holds_an_owner_lock_and_lets_go_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let owners = dir.path().join("recode.db.owners");

    let first = Store::open(&path).unwrap();
    let second = Store::open(&path).unwrap();
    assert_ne!(first.owner(), second.owner());
    let first_lock = owners.join(format!("{}.lock", first.owner()));
    let second_lock = owners.join(format!("{}.lock", second.owner()));
    assert!(first_lock.is_file());
    assert!(second_lock.is_file());

    drop(first);
    assert!(!first_lock.exists());
    assert!(second_lock.is_file());
    drop(second);
    assert!(!second_lock.exists());
}

#[test]
fn reopening_a_database_written_by_this_build_finds_everything() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");

    let (take, messages, migrations) = {
        let store = Store::open(&path).unwrap().with_clock(ticking());
        let take = store
            .create_take(
                &plain_take()
                    .with_title("Fix the retry loop")
                    .with_tags(["bug"]),
            )
            .unwrap();
        store
            .append_message(&take.id, &user("it never backs off"))
            .unwrap();
        store
            .append_message(&take.id, &assistant("added exponential backoff"))
            .unwrap();
        store.set_pinned(&take.id, true).unwrap();
        store.kv_set("tui.last_gain", "hot").unwrap();
        (
            store.take(&take.id).unwrap(),
            store.messages(&take.id).unwrap(),
            store.applied_migrations().unwrap(),
        )
    };

    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    // Nothing was applied a second time: same rows, same times.
    assert_eq!(store.applied_migrations().unwrap(), migrations);
    assert_eq!(store.take(&take.id).unwrap(), take);
    assert_eq!(store.messages(&take.id).unwrap(), messages);
    assert_eq!(
        store.kv_get("tui.last_gain").unwrap().as_deref(),
        Some("hot")
    );
    let found = store.search("backoff", 10).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].take.id, take.id);

    // And it is still writable.
    let next = store.append_message(&take.id, &user("thanks")).unwrap();
    assert_eq!(next.seq, 3);
}

#[test]
fn a_database_from_a_newer_build_is_refused_with_a_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    drop(Store::open(&path).unwrap());
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();

    let error = Store::open(&path).unwrap_err();
    assert_eq!(error.code(), "store_too_new");
    assert!(!error.retryable());
    match &error {
        StoreError::NewerSchema { found, supported } => {
            assert_eq!(*found, SCHEMA_VERSION + 1);
            assert_eq!(*supported, SCHEMA_VERSION);
        }
        other => panic!("expected NewerSchema, got {other:?}"),
    }
    let text = error.to_string();
    assert!(text.contains("newer build"), "{text}");
    assert!(text.contains("Upgrade"), "{text}");
    // Refusing changed nothing.
    assert_eq!(pragma::<i64>(&path, "user_version"), SCHEMA_VERSION + 1);
}

#[test]
fn a_file_that_is_not_a_database_is_refused_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    let content = "These are my notes, not a database. ".repeat(40);
    std::fs::write(&path, &content).unwrap();

    let error = Store::open(&path).unwrap_err();
    assert_eq!(error.code(), "not_a_store");
    assert!(error.to_string().contains("is not a Recodeing database"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
}

#[test]
fn another_programs_database_is_refused_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("other.db");
    Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('keep me');")
        .unwrap();

    let error = Store::open(&path).unwrap_err();
    assert!(matches!(error, StoreError::NotAStore { .. }), "{error:?}");

    let conn = Connection::open(&path).unwrap();
    let kept: String = conn
        .query_row("SELECT body FROM notes", [], |row| row.get(0))
        .unwrap();
    assert_eq!(kept, "keep me");
    let tables: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))
        .unwrap();
    assert_eq!(tables, 1);
    // It was not switched to WAL either.
    assert_ne!(pragma::<String>(&path, "journal_mode"), "wal");
}

#[test]
fn several_stores_can_open_a_fresh_file_at_the_same_moment() {
    const OPENERS: usize = 8;
    // The race is in the first few milliseconds of a file's life, so run it on many fresh files.
    // (This once failed most rounds: an opener that looked at the file while another was
    // committing the first migration took the half-seen state for a foreign database.)
    const ROUNDS: usize = 12;
    let dir = tempfile::tempdir().unwrap();

    for round in 0..ROUNDS {
        let path = dir.path().join(format!("recode-{round}.db"));
        let barrier = Barrier::new(OPENERS);
        let stores: Vec<Store> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..OPENERS)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        Store::open(&path)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap()
                        .unwrap_or_else(|error| panic!("round {round}: {error:?}"))
                })
                .collect()
        });

        for store in &stores {
            assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        }
        // Each migration ran exactly once, whoever won the race.
        assert_eq!(
            stores[0].applied_migrations().unwrap().len() as i64,
            SCHEMA_VERSION
        );
        // And they all see each other's writes.
        let take = new_take(&stores[0]);
        assert_eq!(stores[OPENERS - 1].take(&take.id).unwrap().id, take.id);
    }
}

#[test]
fn opening_an_up_to_date_database_does_not_wait_for_a_writer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    drop(Store::open(&path).unwrap());

    // Another process is in the middle of a write.
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "BEGIN IMMEDIATE; INSERT INTO kv (key, value, updated_ms) VALUES ('k', 'v', 1);",
        )
        .unwrap();

    // Opening has nothing to write, so it does not queue behind that (the wait would be up to
    // the ten-second busy timeout).
    let started = std::time::Instant::now();
    let store = Store::open(&path).unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    // A reader sees the last committed state, then the new one once it is committed.
    assert_eq!(store.kv_get("k").unwrap(), None);
    writer.execute_batch("COMMIT").unwrap();
    assert_eq!(store.kv_get("k").unwrap().as_deref(), Some("v"));
}

#[test]
fn a_write_waits_for_another_writer_instead_of_failing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = Store::open(&path).unwrap();
    let take = new_take(&store);

    let other = Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let hold = std::time::Duration::from_millis(300);
    let release = std::thread::spawn(move || {
        std::thread::sleep(hold);
        other.execute_batch("COMMIT").unwrap();
    });

    let started = std::time::Instant::now();
    let stored = store
        .append_message(&take.id, &user("after the wait"))
        .unwrap();
    assert!(started.elapsed() >= hold / 2, "{:?}", started.elapsed());
    assert_eq!(stored.seq, 1);
    release.join().unwrap();
}

#[test]
fn an_in_memory_store_is_complete_and_private() {
    let one = Store::open_in_memory().unwrap();
    let two = Store::open_in_memory().unwrap();
    assert_eq!(one.schema_version().unwrap(), SCHEMA_VERSION);
    let take = new_take(&one);
    assert!(one.find_take(&take.id).unwrap().is_some());
    assert!(two.find_take(&take.id).unwrap().is_none());
}
