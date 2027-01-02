#![cfg(unix)]

use recode_ffi::fastdb::{FastDb, FastDbEventInput, FastDbOptions, FastDbStatus, FastDbSync};

#[test]
fn store_put_append_batch_replay_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bots.fastdb");
    let opts = FastDbOptions {
        sync: FastDbSync::Normal,
        map_size: 32 << 20,
        checkpoint_bytes: 1 << 20,
        memory_limit: 0,
        check_on_open: true,
    };

    {
        let db = FastDb::open(&path, opts).unwrap();
        let store = db.open_store("bots").unwrap();

        let mut w = db.write().unwrap();
        let rev = store
            .put(
                &mut w,
                b"bot_runs",
                b"bot_1/run_1",
                b"{\"state\":\"running\"}",
                100,
            )
            .unwrap();
        assert_eq!(rev, 1);
        let rev2 = store
            .put(
                &mut w,
                b"bot_runs",
                b"bot_1/run_2",
                b"{\"state\":\"exited\"}",
                101,
            )
            .unwrap();
        assert_eq!(rev2, 2);

        let batch = [
            FastDbEventInput {
                scope: b"bot_events",
                run: b"bot_1",
                sequence: 0,
                time: 101,
                kind: b"user_message",
                payload: br#"{"sqlite_seq":1,"text":"hello"}"#,
            },
            FastDbEventInput {
                scope: b"bot_events",
                run: b"bot_1",
                sequence: 0,
                time: 102,
                kind: b"worker_result",
                payload: br#"{"sqlite_seq":4,"text":"done"}"#,
            },
        ];
        let res = store.append_batch(&mut w, &batch).unwrap();
        assert_eq!(res.first, 1);
        assert_eq!(res.last, 2);
        assert_eq!(res.inserted, 2);
        w.commit().unwrap();

        let r = db.read().unwrap();
        store.verify(&r).unwrap();
        let rec = store.get(&r, b"bot_runs", b"bot_1/run_1", 105).unwrap();
        assert_eq!(rec.value, b"{\"state\":\"running\"}");

        let events = store.replay(&r, b"bot_events", b"bot_1", 0, 10).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].sequence, 1);
        assert_eq!(events[1].sequence, 2);
        assert_eq!(events[1].kind, b"worker_result");
        drop(r);

        // Second open in same process fails with LOCKED.
        let locked = FastDb::open(&path, opts).err().unwrap();
        assert_eq!(locked.status(), Some(FastDbStatus::Locked));

        // Checkpoint allows lock-free read-only snapshot from another handle.
        db.checkpoint().unwrap();
        let ro = FastDb::open_readonly_checkpoint(&path, opts).unwrap();
        let ro_store = ro.open_store_readonly("bots").unwrap();
        let ro_r = ro.read().unwrap();
        ro_store.verify(&ro_r).unwrap();
        let ro_events = ro_store
            .replay(&ro_r, b"bot_events", b"bot_1", 0, 10)
            .unwrap();
        assert_eq!(ro_events.len(), 2);
    }

    // Reopen cleanly after close and verify persistence.
    let db = FastDb::open(&path, opts).unwrap();
    let store = db.open_store("bots").unwrap();
    db.verify().unwrap();
    let r = db.read().unwrap();
    store.verify(&r).unwrap();
    let runs = store
        .prefix(&r, b"bot_runs", b"bot_1/", 200, 10, b"")
        .unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].key, b"bot_1/run_1");
    assert_eq!(runs[1].key, b"bot_1/run_2");
    let info = store.run_info(&r, b"bot_events", b"bot_1").unwrap();
    assert_eq!(info.last, 2);
}

#[test]
fn uncommitted_write_txn_aborts_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("abort.fastdb");
    let db = FastDb::open(&path, FastDbOptions::default()).unwrap();
    let store = db.open_store("bots").unwrap();

    {
        let mut w = db.write().unwrap();
        store
            .put(&mut w, b"bot_runs", b"b/r", b"phantom", 1)
            .unwrap();
        // Dropped without commit.
    }

    let r = db.read().unwrap();
    assert!(store.get(&r, b"bot_runs", b"b/r", 1).is_none());
}

/// The static Linux program is linked without the compiler's own library, and that is where the answers of
/// `__builtin_cpu_supports` come from. Only a release builds that program, so 1.39.0 was found out after its tag.
#[test]
fn the_native_code_asks_for_nothing_from_the_compilers_library() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut folders = vec![root.join("native"), root.join("engine")];
    let (mut read, mut asks) = (0, Vec::new());
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let ending = path.extension().and_then(|it| it.to_str());
            if !matches!(ending, Some("c" | "cc" | "cpp" | "h" | "hpp")) {
                continue;
            }
            read += 1;
            if std::fs::read_to_string(&path)
                .unwrap()
                .contains("__builtin_cpu_")
            {
                asks.push(path);
            }
        }
    }
    assert!(read > 20, "only {read} files read");
    assert!(asks.is_empty(), "use cpuid.h instead: {asks:?}");
}
