//! Supervision of loop processes and runs.

use super::lease::{acquire_lease, check_lease};
use super::model::lose_model_call;
use super::socket::handle;
use super::state::set_state;
use super::verify::spawn_verification;
use super::{Ctx, LOOP_TS, emit, engine, hconn, load, pilot, run_dir, write_receipt};
use crate::host::Host;
use crate::procs;
use crate::util::{atomic_write, now_ms};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(test)]
mod tests;

fn loop_lock(home: &Path, run: &str) -> PathBuf {
    run_dir(home, run).join("loop.lock")
}

type LoopSlot = Arc<Mutex<Option<Child>>>;

/// Starting a loop and publishing its terminal state are mutually exclusive for one run.
/// Other runs can still start or finish while this one waits for its child.
#[derive(Default)]
pub(super) struct Loops {
    runs: Mutex<HashMap<String, LoopSlot>>,
}

impl Loops {
    fn slot(&self, run: &str) -> Result<LoopSlot> {
        let mut runs = self
            .runs
            .lock()
            .map_err(|_| anyhow::anyhow!("loop registry poisoned"))?;
        Ok(runs.entry(run.to_owned()).or_default().clone())
    }

    // Collect natural exits without waitpid(-1), which would race Docker commands.
    fn reap_exited(&self) -> Result<()> {
        let mut runs = self
            .runs
            .lock()
            .map_err(|_| anyhow::anyhow!("loop registry poisoned"))?;
        runs.retain(|_, slot| {
            // A concurrent start or shutdown owns another reference to the slot.
            let Some(slot) = Arc::get_mut(slot) else {
                return true;
            };
            match slot.get_mut() {
                Ok(Some(child)) => match child.try_wait() {
                    Ok(exit) => exit.is_none(),
                    Err(e) => {
                        eprintln!("agentd: wait for loop {}: {e}", child.id());
                        true
                    }
                },
                Ok(None) => false,
                Err(_) => true,
            }
        });
        Ok(())
    }
}

/// Wait for this session, including loops adopted after an agentd restart. Keep the
/// run's slot until publication so a racing reconciliation cannot replace the loop.
pub(super) fn with_stopped_loop<T>(
    ctx: &Ctx,
    run: &str,
    publish: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let slot = ctx.loops.slot(run)?;
    let mut child = slot
        .lock()
        .map_err(|_| anyhow::anyhow!("loop slot poisoned"))?;
    let lock = loop_lock(&ctx.home, run);
    // An unreaped child still owns its PID. After a restart only trust a PID
    // file while the loop holds the inherited lock, as the file survives exit.
    let pid = if let Some(owned) = child.as_ref() {
        owned.id() as i32
    } else if lock.try_exists()? && procs::try_flock(&lock)?.is_none() {
        std::fs::read_to_string(run_dir(&ctx.home, run).join("loop.pid"))
            .with_context(|| format!("cannot identify live loop for run {run}"))?
            .trim()
            .parse()
            .context("invalid loop pid")?
    } else {
        return publish();
    };
    if pid <= 1 {
        bail!("invalid loop pid for run {run}");
    }
    if !procs::terminate_session(pid, 2000).is_empty() {
        bail!("loop for run {run} has surviving processes");
    }
    if let Some(owned) = child.as_mut() {
        owned.wait().context("wait for agent loop")?;
        *child = None;
    }
    if procs::try_flock(&lock)?.is_none() {
        bail!("loop for run {run} still holds its lock");
    }
    publish()
}

fn ensure_loop(ctx: &Ctx, run: &str) -> Result<()> {
    let home = &ctx.home;
    let h = Host::open(home)?;
    let record = load(&h.conn, run)?;
    if record.engine != "orbd" || record.network != "restricted" {
        with_stopped_loop(ctx, run, || Ok(()))?;
        bail!("run is incompatible with the hardened first-party profile");
    }
    crate::host::ensure_orb_isolation(&h.must(&record.orb)?)?;
    let slot = ctx.loops.slot(run)?;
    let mut owned = slot
        .lock()
        .map_err(|_| anyhow::anyhow!("loop slot poisoned"))?;
    if owned.is_some() || load(&h.conn, run)?.state != "Running" {
        return Ok(());
    }
    std::fs::create_dir_all(run_dir(home, run))?;
    let Some(lock) = procs::try_flock(&loop_lock(home, run))? else {
        return Ok(());
    }; // alive: adopt
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(run_dir(home, run).join("loop.log"))?;
    let mut cmd = Command::new("bun");
    cmd.arg(home.join("runtime").join("agent-loop.ts"))
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", run_dir(home, run))
        .env("ORBD_AGENTD_SOCK", home.join("agentd.sock"))
        .env("ORBD_RUN", run);
    cmd.stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    let fd = lock.as_raw_fd();
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd
        .spawn()
        .context("spawn agent loop / engine driver (bun)")?;
    let pid = child.id();
    *owned = Some(child);
    atomic_write(
        &run_dir(home, run).join("loop.pid"),
        pid.to_string().as_bytes(),
    )?;
    Ok(())
}

fn reconcile_once(ctx: &Arc<Ctx>, conn: &Connection, periodic_gc: bool) -> Result<bool> {
    let n = conn.execute(
        "UPDATE agent_lease SET heartbeat_at = ?1 WHERE id = 1 AND epoch = ?2",
        params![now_ms(), ctx.epoch],
    )?;
    if n != 1 {
        eprintln!("agentd: lease lost; exiting");
        std::process::exit(3);
    }
    ctx.loops.reap_exited()?;
    let mut st = conn.prepare(
        "SELECT id FROM agent_runs WHERE state IN ('Running','AwaitingApproval','Verifying')",
    )?;
    let ids: Vec<String> = st
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let has_active = !ids.is_empty();
    for id in ids {
        let run = load(conn, &id)?;
        if run.engine != "orbd" || run.network != "restricted" {
            set_state(
                conn,
                ctx,
                &run,
                "Paused",
                Some(
                    "incompatible with hardened first-party isolation; explicit operator action required",
                ),
            )?;
            continue;
        }
        if run.cancel_requested {
            set_state(conn, ctx, &run, "Cancelled", Some("cancelled by operator"))?;
            continue;
        }
        if run.pause_requested {
            set_state(conn, ctx, &run, "Paused", Some("paused by operator"))?;
            continue;
        }
        if now_ms() > run.deadline_at {
            set_state(
                conn,
                ctx,
                &run,
                "Failed",
                Some("wall-clock deadline exceeded"),
            )?;
            continue;
        }
        match run.state.as_str() {
            "Running" => ensure_loop(ctx, &id)?,
            "Verifying" => spawn_verification(ctx, &id),
            _ => {}
        }
    }
    let mut st = conn.prepare(
        "SELECT id, orb FROM agent_runs WHERE network = 'restricted' AND network_restored = 0 AND state IN ('Completed','Failed','Cancelled')",
    )?;
    let finished: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, orb) in finished {
        let others: i64 = conn.query_row(
            "SELECT count(*) FROM agent_runs WHERE orb = ?1 AND network = 'restricted' AND id <> ?2
               AND state IN ('Running','AwaitingApproval','Verifying','Paused')",
            params![orb, id],
            |r| r.get(0),
        )?;
        if others == 0
            && let Ok(rec) = Host::open(&ctx.home).and_then(|h| h.must(&orb))
        {
            crate::host::ensure_orb_isolation(&rec)?;
        }
        conn.execute(
            "UPDATE egress_grants SET state = 'Revoked' WHERE run_id = ?1 AND state = 'Active'",
            [&id],
        )?;
        conn.execute(
            "UPDATE agent_runs SET network_restored = 1 WHERE id = ?1",
            [&id],
        )?;
        let root: String = conn.query_row(
            "SELECT root_goal_id FROM agent_runs WHERE id = ?1",
            [&id],
            |r| r.get(0),
        )?;
        emit(
            conn,
            &id,
            &root,
            "network_restored",
            json!({ "orb": orb, "egress": false, "profile": "default-deny" }),
        )?;
    }
    let mut st = conn
        .prepare("SELECT id FROM agent_runs WHERE state = 'Completed' AND receipt_path IS NULL")?;
    let ids: Vec<String> = st
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids {
        write_receipt(&ctx.home, ctx.epoch, &id)?;
    }
    // Keep the searchable thread index current only for runs with unindexed events or messages.
    let mut st = conn.prepare(
        "SELECT r.id FROM agent_runs r
         LEFT JOIN threads t ON t.id = r.id
         WHERE t.id IS NULL
            OR EXISTS(SELECT 1 FROM agent_events e WHERE e.run_id = r.id AND e.seq > t.indexed_event)
            OR EXISTS(SELECT 1 FROM agent_messages m WHERE m.run_id = r.id AND m.seq > t.indexed_msg)",
    )?;
    let dirty: Vec<String> = st
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    drop(st);
    for id in dirty {
        let _ = crate::threads::reindex(conn, &id);
    }
    for id in conn
        .prepare(
            "SELECT id FROM agent_runs WHERE state IN ('Completed','Failed','Cancelled','Paused')",
        )?
        .query_map([], |r| r.get::<_, String>(0))?
        .flatten()
    {
        if procs::flock_held(&loop_lock(&ctx.home, &id)).unwrap_or(false) {
            with_stopped_loop(ctx, &id, || Ok(()))?;
        }
        // An engine's capability token dies with its run.
        engine::revoke_token(conn, &id)?;
    }
    if let Err(e) = pilot::tick(ctx) {
        eprintln!("agentd: pilot: {e:#}");
    }
    if let Ok(h) = Host::open(&ctx.home) {
        crate::goals::tick(&h)?;
        if periodic_gc {
            let _ = h.gc_snapshots();
            if let Some(idle_secs) = crate::host::idle_stop_secs_from_env() {
                let _ = h.stop_idle_orbs(idle_secs);
            }
        }
    }
    Ok(has_active)
}

pub fn agentd(home: &Path) -> Result<()> {
    let conn = hconn(home)?;
    let lease = acquire_lease(home, &conn)?;
    eprintln!("agentd: epoch {} pid {}", lease.epoch, std::process::id());
    std::fs::create_dir_all(home.join("runtime"))?;
    atomic_write(
        &home.join("runtime").join("agent-loop.ts"),
        LOOP_TS.as_bytes(),
    )?;
    atomic_write(
        &home.join("runtime").join("engine-broker.ts"),
        engine::BROKER_TS.as_bytes(),
    )?;
    atomic_write(
        &home.join("runtime").join("engine-driver.ts"),
        engine::DRIVER_TS.as_bytes(),
    )?;
    // Uncertain execution is never permission for another paid request.
    let mut st = conn.prepare(
        "SELECT run_id, turn, attempt, state FROM model_calls WHERE state IN ('Sent','Failed')",
    )?;
    let lost: Vec<(String, i64, i64, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (run, turn, attempt, state) in lost {
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
        check_lease(&tx, lease.epoch)?;
        lose_model_call(
            &tx,
            &run,
            turn,
            attempt,
            if state == "Sent" {
                "supervisor died with request outstanding; actual provider charge unknown"
            } else {
                "legacy failed request retained conservatively; actual provider charge unknown"
            },
        )?;
        tx.commit()?;
    }
    for id in conn.prepare("SELECT id, root_goal_id FROM agent_runs WHERE state IN ('Running','AwaitingApproval','Verifying')")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.flatten()
    {
        emit(&conn, &id.0, &id.1, "supervisor_attached", json!({ "epoch": lease.epoch, "pid": std::process::id() }))?;
    }
    let sock = home.join("agentd.sock");
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;
    std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;
    let ctx = Arc::new(Ctx {
        home: home.to_path_buf(),
        epoch: lease.epoch,
        loops: Loops::default(),
        verifying: Mutex::new(HashSet::new()),
        pilots: Mutex::new(HashSet::new()),
    });
    let port = engine::serve(ctx.clone())?;
    eprintln!("agentd: engine gateway on 127.0.0.1:{port}");
    let rctx = ctx.clone();
    std::thread::spawn(move || {
        let mut persist_conn: Option<Connection> = None;
        let mut last_gc = std::time::Instant::now();
        loop {
            if persist_conn.is_none() {
                match hconn(&rctx.home) {
                    Ok(c) => persist_conn = Some(c),
                    Err(e) => {
                        eprintln!("agentd: db open: {e:#}");
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                }
            }
            let do_gc = last_gc.elapsed() >= Duration::from_secs(60);
            let active = if let Some(c) = persist_conn.as_ref() {
                match reconcile_once(&rctx, c, do_gc) {
                    Ok(active) => {
                        if do_gc {
                            last_gc = std::time::Instant::now();
                        }
                        active
                    }
                    Err(e) => {
                        eprintln!("agentd: reconcile: {e:#}");
                        persist_conn = None;
                        false
                    }
                }
            } else {
                false
            };
            std::thread::sleep(Duration::from_millis(if active { 500 } else { 2000 }));
        }
    });
    for s in listener.incoming() {
        let Ok(s) = s else { continue };
        let c = ctx.clone();
        std::thread::spawn(move || handle(c, s));
    }
    drop(lease);
    Ok(())
}
