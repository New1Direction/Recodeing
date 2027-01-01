#![cfg(unix)]

use recode_bots::BotsError;
use recode_bots::db;
use recode_bots::mirror::{FastDbMirror, MirrorConfig, MirrorSync};
use recode_bots::model::NewBot;
use recode_bots::store::bots;
use recode_bots::store::events::{self, NewEvent, actor};
use recode_bots::store::runs::{self, NewRun, RunEnd};
use recode_ffi::fastdb::{FastDb, FastDbOptions, FastDbSync};

fn sample_bot(name: &str, project: &std::path::Path) -> NewBot {
    NewBot {
        name: name.to_owned(),
        responsibility: "Keep tests green".to_owned(),
        project_path: project.display().to_string(),
        repos: vec!["acme/app".to_owned()],
        ..NewBot::default()
    }
}

#[test]
fn dual_write_mirrors_interleaved_events_runs_redaction_and_survives_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("bots.db");
    let fdb_path = dir.path().join("bots.fastdb");
    let mut conn = db::open(&db_path).unwrap();

    let bot_a = bots::create(&conn, &sample_bot("Alpha", dir.path())).unwrap();
    let bot_b = bots::create(&conn, &sample_bot("Beta", dir.path())).unwrap();

    let mirror = FastDbMirror::open(fdb_path.clone(), MirrorSync::Normal).unwrap();

    // Interleave events across two bots so each bot's SQLite seq has gaps (1, 3 vs 2, 4),
    // and include an API-key-shaped secret to verify redaction carries into fastDB.
    let secret = "sk-ant-api03-BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    events::append(
        &conn,
        &NewEvent {
            bot_id: &bot_a.id,
            kind: "user_message",
            actor: actor::USER,
            text: &format!("hello with {secret}"),
            data: Some(serde_json::json!({"token": secret, "ok": true})),
            ..NewEvent::default()
        },
    )
    .unwrap();
    events::append(
        &conn,
        &NewEvent {
            bot_id: &bot_b.id,
            kind: "user_message",
            actor: actor::USER,
            text: "beta msg 1",
            ..NewEvent::default()
        },
    )
    .unwrap();
    events::append(
        &conn,
        &NewEvent {
            bot_id: &bot_a.id,
            kind: "worker_result",
            actor: actor::BOT,
            text: "alpha msg 2",
            ..NewEvent::default()
        },
    )
    .unwrap();

    // A rolled-back SQLite transaction must NOT leave phantom events or runs in fastDB.
    let rollback_err: recode_bots::Result<()> = db::immediate(&mut conn, |tx| {
        events::append(
            tx,
            &NewEvent {
                bot_id: &bot_b.id,
                kind: "user_message",
                actor: actor::USER,
                text: "phantom rolled back event",
                ..NewEvent::default()
            },
        )?;
        Err(BotsError::Invalid("forced rollback".to_owned()))
    });
    assert!(rollback_err.is_err());

    // Run lifecycle: create -> mark_running -> heartbeat -> end.
    let run = runs::create(
        &conn,
        &NewRun {
            bot_id: &bot_a.id,
            task_id: None,
            kind: "lead",
            attempt: 1,
            dir: "/tmp/run-1",
            epoch: 1,
            cursor: 1,
            reserved_requests: 5,
            spend_cap_micro_usd: Some(1_000),
            deadline_at_ms: db::now_ms() + 60_000,
        },
        None,
    )
    .unwrap();
    mirror.sync_from_sqlite(&conn);

    runs::mark_running(&conn, &run.id, 4242).unwrap();
    runs::heartbeat(&conn, &run.id).unwrap();
    mirror.sync_from_sqlite(&conn);

    let ended = runs::end(
        &conn,
        &run.id,
        &RunEnd {
            state: "exited",
            exit_code: Some(0),
            used_requests: Some(2),
            usage: Some(serde_json::json!({"input_tokens": 120})),
            cost_micro_usd: Some(500),
            note: Some(&format!("done {secret}")),
        },
    )
    .unwrap();
    assert!(ended);
    mirror.sync_from_sqlite(&conn);

    let report = mirror.verify_parity(&conn).unwrap();
    assert!(report.ok, "mismatches: {:?}", report.mismatches);
    assert_eq!(report.bots_checked, 2);
    assert_eq!(report.events_checked, 3);
    assert_eq!(report.runs_checked, 1);

    // Ensure the raw secret bytes never appear anywhere in fastDB's stored values.
    drop(mirror);
    let raw_bytes = std::fs::read(&fdb_path).unwrap();
    let log_bytes = std::fs::read(fdb_path.with_extension("fastdb.log")).unwrap_or_default();
    assert!(
        !raw_bytes
            .windows(secret.len())
            .any(|w| w == secret.as_bytes()),
        "unredacted secret found in bots.fastdb"
    );
    assert!(
        !log_bytes
            .windows(secret.len())
            .any(|w| w == secret.as_bytes()),
        "unredacted secret found in bots.fastdb.log"
    );

    // Simulate mirror being turned off while SQLite keeps accepting writes, then turned back on.
    events::append(
        &conn,
        &NewEvent {
            bot_id: &bot_b.id,
            kind: "worker_result",
            actor: actor::BOT,
            text: "written while mirror was off",
            ..NewEvent::default()
        },
    )
    .unwrap();

    let reopened = FastDbMirror::open(fdb_path, MirrorSync::Full).unwrap();
    reopened.sync_from_sqlite(&conn);
    let report2 = reopened.verify_parity(&conn).unwrap();
    assert!(report2.ok, "reopen mismatches: {:?}", report2.mismatches);
    assert_eq!(report2.events_checked, 4);
    assert_eq!(report2.runs_checked, 1);

    let m = reopened.metrics(Some(&conn));
    assert_eq!(m.lag_events, 0);
    assert_eq!(m.writes_err, 0);
    assert_eq!(m.events_mirrored, 1); // only the delta event after reopen
}

#[test]
fn locked_fastdb_returns_error_without_affecting_sqlite_and_default_config_is_off() {
    assert!(!MirrorConfig::from_env_values(None, None).enabled);

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("bots.db");
    let fdb_path = dir.path().join("bots.fastdb");
    let conn = db::open(&db_path).unwrap();
    let bot = bots::create(&conn, &sample_bot("Solo", dir.path())).unwrap();

    // Hold the fastDB exclusive lock outside the mirror.
    let _holder = FastDb::open(
        &fdb_path,
        FastDbOptions {
            sync: FastDbSync::Normal,
            ..FastDbOptions::default()
        },
    )
    .unwrap();

    // Opening the mirror fails cleanly (LOCKED), while SQLite continues working normally.
    assert!(FastDbMirror::open(fdb_path, MirrorSync::Normal).is_err());
    let seq = events::append(
        &conn,
        &NewEvent {
            bot_id: &bot.id,
            kind: "user_message",
            actor: actor::USER,
            text: "sqlite primary still works",
            ..NewEvent::default()
        },
    )
    .unwrap();
    assert_eq!(seq, 1);
}
