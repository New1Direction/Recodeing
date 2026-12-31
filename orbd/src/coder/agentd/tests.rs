//! A loop that observes its own shutdown, without a model or Docker.

use super::*;
use std::io::{BufRead, BufReader};

fn running(cancel: bool) -> (tempfile::TempDir, Arc<Ctx>, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = hconn(dir.path()).unwrap();
    let ctx = Arc::new(Ctx {
        home: dir.path().to_owned(),
        epoch: 0,
        loops: Default::default(),
        verifying: Mutex::default(),
        pilots: Mutex::default(),
    });
    conn.execute(
        "INSERT INTO agent_runs (id, root_goal_id, orb, goal, model, state, permissions,
         base_commit, verify_command, max_turns, max_tool_calls, max_tokens, max_usd,
         max_verifications, deadline_at, tool_timeout_secs, created_at, updated_at,
         cancel_requested, network_restored)
         VALUES ('r','g','o','goal','model','Running','standard','base','true',
         15,30,100000,0.5,2,0,60,0,0,?1,1)",
        [cancel],
    )
    .unwrap();
    std::fs::create_dir_all(run_dir(dir.path(), "r")).unwrap();
    (dir, ctx, conn)
}

fn check_shutdown(cancel: bool, expected: &str) {
    let (_dir, ctx, conn) = running(cancel);
    // Block TERM before signalling readiness so its delivery cannot race the observer.
    let mut child = Command::new("python3")
        .args([
            "-IB",
            "-c",
            r#"
import fcntl, os, pathlib, signal, sqlite3
os.setsid()
signal.alarm(10)
signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGTERM})
lock = open("agent/r/loop.lock", "w")
fcntl.flock(lock, fcntl.LOCK_EX)
pathlib.Path("agent/r/loop.pid").write_text(str(os.getpid()))
db = sqlite3.connect("host.db")
print("ready", flush=True)
signal.sigwait({signal.SIGTERM})
print(*db.execute("""SELECT state, finished_at IS NULL,
    (SELECT count(*) FROM agent_events WHERE type IN ('run_failed','run_cancelled'))
    FROM agent_runs WHERE id='r'""").fetchone())
"#,
        ])
        .current_dir(&ctx.home)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id() as i32;
    let mut observer = BufReader::new(child.stdout.take().unwrap()).lines();
    assert_eq!(observer.next().unwrap().unwrap(), "ready");
    let mut child = Some(child);
    // Deadline tests the supervisor's own child. Cancellation exercises adoption
    // after a restart, when only the PID file and lock are available to agentd.
    if !cancel {
        *ctx.loops.slot("r").unwrap().lock().unwrap() = child.take();
    }
    reconcile_once(&ctx, &conn, false).unwrap();
    assert!(procs::start_time(pid).is_none(), "loop still alive");
    assert!(ctx.loops.slot("r").unwrap().lock().unwrap().is_none());
    if let Some(mut adopted) = child {
        assert!(adopted.wait().unwrap().success());
    }
    assert_eq!(observer.next().unwrap().unwrap(), "Running 1 0");
    assert_eq!(load(&conn, "r").unwrap().state, expected);
    let event = format!("run_{}", expected.to_lowercase());
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM agent_events WHERE type=?1",
            [event],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn deadline_stops_the_loop_before_publishing_failure() {
    check_shutdown(false, "Failed");
}

#[test]
fn cancellation_stops_the_loop_before_publishing_cancellation() {
    check_shutdown(true, "Cancelled");
}

#[test]
fn late_budget_failure_cannot_replace_a_published_cancellation() {
    let (_dir, ctx, conn) = running(true);
    let stale = load(&conn, "r").unwrap();
    reconcile_once(&ctx, &conn, false).unwrap();
    set_state(&conn, &ctx, &stale, "Failed", Some("budget exceeded")).unwrap();
    let row: (String, String, bool, i64) = conn
        .query_row(
            "SELECT state, state_reason, finished_at IS NOT NULL,
         (SELECT count(*) FROM agent_events WHERE type IN ('run_cancelled','run_failed'))
         FROM agent_runs WHERE id='r'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        row,
        ("Cancelled".into(), "cancelled by operator".into(), true, 1)
    );
}

#[test]
fn unidentified_live_loop_prevents_failure_publication() {
    let (_dir, ctx, conn) = running(false);
    let _held = procs::try_flock(&loop_lock(&ctx.home, "r"))
        .unwrap()
        .unwrap();
    let err = reconcile_once(&ctx, &conn, false).unwrap_err();
    assert_eq!(
        err.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::NotFound
    );
    assert_eq!(load(&conn, "r").unwrap().state, "Running");
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM agent_events WHERE type='run_failed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}
