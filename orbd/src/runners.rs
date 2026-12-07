//! Remote runners (Spike 003): the control-host side.
//!
//! `orbd host runnerd` serves the runner protocol (see runner/src/proto.rs)
//! on a private address (loopback by default; reach it over an SSH tunnel or
//! a private network, never the public internet). Everything durable lives in
//! host.db: enrollments, machine identities, nonces, jobs, events, blobs.
//!
//! Exactly-once execution: a job is leased to one runner with a fresh fencing
//! token; it is never re-leased while that runner might still be running it
//! (Stalled), only after the runner itself reports it interrupted (or never
//! journaled it), or after the operator revokes the runner. Results and
//! artifacts are accepted only for the current token, idempotently.
use crate::host::Host;
use crate::util::{atomic_write, now_ms, sha256_hex};
use anyhow::{Context, Result, anyhow, bail};
use ed25519_dalek::SigningKey;
use orbd_runner::http::{read_request, write_response};
use orbd_runner::proto::{self, Capabilities, JobResult, JobSpec, Limits, LocalJob, SourceRef};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

fn job_wake() -> &'static (Mutex<u64>, Condvar) {
    static WAKE: OnceLock<(Mutex<u64>, Condvar)> = OnceLock::new();
    WAKE.get_or_init(|| (Mutex::new(0), Condvar::new()))
}

fn notify_job_wake() {
    let (lock, cvar) = job_wake();
    if let Ok(mut seq) = lock.lock() {
        *seq = seq.wrapping_add(1);
        cvar.notify_all();
    }
}

pub const LEASE_MS: i64 = 30_000;

/// Lease length (overridable for tests via ORBD_RUNNER_LEASE_MS).
pub fn lease_ms() -> i64 {
    std::env::var("ORBD_RUNNER_LEASE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(LEASE_MS)
}
pub const ONLINE_MS: i64 = 20_000;
/// An offered lease the runner has not accepted within this time goes back to
/// the queue (the runner never started it: runners execute only accepted jobs).
pub fn offer_ms() -> i64 {
    std::env::var("ORBD_RUNNER_OFFER_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000)
}
pub const DEADLINE_GRACE_MS: i64 = 30_000;

fn hconn(home: &Path) -> Result<Connection> {
    crate::coder::hconn(home)
}

// ---------------------------------------------------------------------------
// Host key and blobs

pub fn host_key(home: &Path) -> Result<SigningKey> {
    let p = home.join("runner-host.key");
    if let Ok(h) = std::fs::read_to_string(&p) {
        return proto::signing_key_from_hex(h.trim());
    }
    let k = proto::new_signing_key();
    atomic_write(&p, hex::encode(k.to_bytes()).as_bytes())?;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
    Ok(k)
}

pub fn blob_path(home: &Path, sha: &str) -> PathBuf {
    home.join("blobs").join(&sha[..2]).join(sha)
}

/// Store bytes content-addressed; the name is the digest of the bytes.
pub fn put_blob(conn: &Connection, home: &Path, bytes: &[u8], origin: &str) -> Result<String> {
    let sha = sha256_hex(bytes);
    let p = blob_path(home, &sha);
    if !p.exists() {
        std::fs::create_dir_all(p.parent().unwrap())?;
        atomic_write(&p, bytes)?;
    }
    conn.execute(
        "INSERT INTO blobs (sha256, size, origin, created_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING",
        params![sha, bytes.len() as i64, origin, now_ms()],
    )?;
    Ok(sha)
}

pub fn read_blob(home: &Path, sha: &str) -> Result<Vec<u8>> {
    if !proto::sha_ok(sha) {
        bail!("bad digest");
    }
    let b = std::fs::read(blob_path(home, sha)).with_context(|| format!("no blob {sha}"))?;
    if sha256_hex(&b) != sha {
        bail!("blob {sha} is corrupt on disk");
    }
    Ok(b)
}

// ---------------------------------------------------------------------------
// Enrollment and identities (operator side)

pub fn create_enrollment(h: &Host, name: &str, ttl_secs: i64) -> Result<String> {
    if !proto::identity_ok(name) {
        bail!("runner names are [A-Za-z0-9._-]");
    }
    let secret = hex::encode(proto::random_bytes::<32>());
    let key = host_key(&h.home)?;
    h.conn.execute(
        "INSERT INTO runner_enrollments (token_hash, name, created_at, expires_at) VALUES (?1, ?2, ?3, ?4)",
        params![sha256_hex(secret.as_bytes()), name, now_ms(), now_ms() + ttl_secs * 1000],
    )?;
    Ok(proto::EnrollToken::render(
        &secret,
        &proto::fingerprint(&proto::public_hex(&key)),
    ))
}

pub fn revoke(h: &Host, runner: &str) -> Result<usize> {
    let tx =
        rusqlite::Transaction::new_unchecked(&h.conn, rusqlite::TransactionBehavior::Immediate)?;
    let id: String = tx
        .query_row(
            "SELECT id FROM runners WHERE id = ?1 OR name = ?1",
            [runner],
            |r| r.get(0),
        )
        .optional()?
        .with_context(|| format!("no runner {runner}"))?;
    tx.execute(
        "UPDATE runners SET state = 'Revoked', revoked_at = ?1 WHERE id = ?2",
        params![now_ms(), id],
    )?;
    // Its leases can never be completed now (requests are refused): requeue or end them.
    let mut st = tx.prepare(
        "SELECT id FROM runner_jobs WHERE runner_id = ?1 AND state IN ('Leased','Stalled')",
    )?;
    let jobs: Vec<String> = st
        .query_map([&id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    drop(st);
    for j in &jobs {
        interrupt(&tx, j, "runner revoked by operator")?;
    }
    tx.commit()?;
    Ok(jobs.len())
}

// ---------------------------------------------------------------------------
// Jobs

pub fn event(
    conn: &Connection,
    job: &str,
    ty: &str,
    fence: Option<i64>,
    runner: Option<&str>,
    data: Value,
) -> Result<()> {
    // Sequence allocated inside the INSERT: safe against concurrent writers.
    conn.execute(
        "INSERT INTO runner_job_events (job_id, seq, at, fence_token, runner_id, type, data)
         SELECT ?1, coalesce(max(seq), 0) + 1, ?2, ?3, ?4, ?5, ?6 FROM runner_job_events WHERE job_id = ?1",
        params![job, now_ms(), fence, runner, ty, data.to_string()],
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct JobRequest {
    pub client_key: Option<String>,
    pub root_goal_id: String,
    pub run_id: Option<String>,
    pub orb: Option<String>,
    pub operation: String,
    pub args: Value,
    pub note: Option<String>,
    /// {"runner": id-or-name, "os": "macos", "arch": "aarch64"} (all optional)
    pub requirements: Value,
    pub source: SourceRef,
    pub timeout_secs: i64,
    pub deadline_at: Option<i64>,
    pub max_attempts: i64,
    pub limits: Limits,
}

/// Idempotent by client_key: resubmitting returns the existing job.
pub fn submit(conn: &Connection, r: &JobRequest) -> Result<String> {
    orbd_runner::ops::plan(&r.operation, &r.args, Path::new("/v"), Path::new("/o"))
        .map_err(|e| anyhow!("{e}"))?;
    if let Some(k) = &r.client_key
        && let Some(id) = conn
            .query_row(
                "SELECT id FROM runner_jobs WHERE client_key = ?1",
                [k],
                |x| x.get::<_, String>(0),
            )
            .optional()?
    {
        return Ok(id);
    }
    let id = format!("job-{}", hex::encode(proto::random_bytes::<5>()));
    let now = now_ms();
    let deadline = r
        .deadline_at
        .unwrap_or(now + r.timeout_secs * 1000 + 600_000);
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO runner_jobs (id, client_key, root_goal_id, run_id, orb, requirements, operation, args, note, source_sha256,
           source_size, source_identity, state, max_attempts, deadline_at, timeout_secs, limits, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'Queued', ?13, ?14, ?15, ?16, ?17, ?17)",
        params![id, r.client_key, r.root_goal_id, r.run_id, r.orb, r.requirements.to_string(), r.operation, r.args.to_string(), r.note,
                r.source.sha256, r.source.size as i64, r.source.identity.to_string(), r.max_attempts, deadline, r.timeout_secs,
                serde_json::to_string(&r.limits)?, now],
    )?;
    event(
        &tx,
        &id,
        "queued",
        None,
        None,
        json!({ "operation": r.operation, "args": r.args, "requirements": r.requirements,
        "source": r.source, "root_goal_id": r.root_goal_id, "note": r.note }),
    )?;
    tx.commit()?;
    notify_job_wake();
    Ok(id)
}

/// Back to the queue with the token retired, or terminal when out of attempts.
fn interrupt(conn: &Connection, job: &str, why: &str) -> Result<()> {
    let (attempt, max, fence, runner): (i64, i64, Option<i64>, Option<String>) = conn.query_row(
        "SELECT attempt, max_attempts, fence_token, runner_id FROM runner_jobs WHERE id = ?1",
        [job],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    if attempt < max {
        conn.execute(
            "UPDATE runner_jobs SET state = 'Queued', runner_id = NULL, fence_token = NULL, lease_expires_at = NULL, updated_at = ?1 WHERE id = ?2",
            params![now_ms(), job],
        )?;
        event(
            conn,
            job,
            "retry",
            fence,
            runner.as_deref(),
            json!({ "reason": why, "next_attempt": attempt + 1 }),
        )?;
    } else {
        conn.execute(
            "UPDATE runner_jobs SET state = 'Interrupted', finished_at = ?1, updated_at = ?1 WHERE id = ?2",
            params![now_ms(), job],
        )?;
        event(
            conn,
            job,
            "interrupted",
            fence,
            runner.as_deref(),
            json!({ "reason": why, "attempts": attempt }),
        )?;
    }
    Ok(())
}

pub fn cancel(conn: &Connection, job: &str, why: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE runner_jobs SET state = 'Cancelled', finished_at = ?1, updated_at = ?1 WHERE id = ?2 AND state IN ('Queued','Leased','Stalled')",
        params![now_ms(), job],
    )?;
    if n == 1 {
        event(conn, job, "cancelled", None, None, json!({ "reason": why }))?;
    }
    Ok(n == 1)
}

pub fn job_json(conn: &Connection, job: &str) -> Result<Value> {
    let mut st = conn.prepare("SELECT * FROM runner_jobs WHERE id = ?1")?;
    let cols: Vec<String> = st.column_names().map(str::to_string).collect();
    let v = st
        .query_row([job], |r| {
            let mut m = serde_json::Map::new();
            for (i, c) in cols.iter().enumerate() {
                let v: rusqlite::types::Value = r.get(i)?;
                m.insert(
                    c.clone(),
                    match v {
                        rusqlite::types::Value::Null => Value::Null,
                        rusqlite::types::Value::Integer(i) => i.into(),
                        rusqlite::types::Value::Real(f) => f.into(),
                        rusqlite::types::Value::Text(t) => serde_json::from_str::<Value>(&t)
                            .ok()
                            .filter(|v| v.is_object() || v.is_array())
                            .unwrap_or(Value::String(t)),
                        rusqlite::types::Value::Blob(_) => "<blob>".into(),
                    },
                );
            }
            Ok(Value::Object(m))
        })
        .optional()?
        .with_context(|| format!("no job {job}"))?;
    Ok(v)
}

pub fn events_since(
    conn: &Connection,
    job: &str,
    after: i64,
    include_log: bool,
) -> Result<Vec<Value>> {
    let mut st = conn.prepare(
        "SELECT seq, at, fence_token, runner_id, type, data FROM runner_job_events WHERE job_id = ?1 AND seq > ?2 AND (?3 OR type <> 'log') ORDER BY seq",
    )?;
    let v = st
        .query_map(params![job, after, include_log], |r| {
            Ok(json!({ "seq": r.get::<_, i64>(0)?, "at": r.get::<_, i64>(1)?, "fence_token": r.get::<_, Option<i64>>(2)?,
                       "runner_id": r.get::<_, Option<String>>(3)?, "type": r.get::<_, String>(4)?,
                       "data": serde_json::from_str::<Value>(&r.get::<_, String>(5)?).unwrap_or(Value::Null) }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(v)
}

pub fn runners_json(conn: &Connection) -> Result<Vec<Value>> {
    let mut st = conn.prepare("SELECT id, name, state, capabilities, last_seen_at, enrolled_at FROM runners ORDER BY enrolled_at")?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<i64>>(4)?,
            r.get::<_, i64>(5)?,
        ))
    })?;
    let mut out = vec![];
    for row in rows {
        let (id, name, state, caps, seen, enrolled) = row?;
        let busy: i64 = conn.query_row("SELECT count(*) FROM runner_jobs WHERE runner_id = ?1 AND state IN ('Leased','Stalled')", [&id], |r| r.get(0))?;
        let caps: Value = serde_json::from_str(&caps).unwrap_or(Value::Null);
        out.push(json!({
            "id": id, "name": name, "state": state,
            "online": state == "Active" && seen.is_some_and(|s| now_ms() - s < ONLINE_MS),
            "last_seen_at": seen, "enrolled_at": enrolled, "busy": busy,
            "os": caps["os"], "arch": caps["arch"], "os_version": caps["os_version"], "cpus": caps["cpus"],
            "max_concurrent": caps["max_concurrent"], "toolchains": caps["toolchains"], "operations": caps["operations"],
        }));
    }
    Ok(out)
}

/// Lease expiry and deadlines. Never re-leases a job a runner may still run.
pub fn maintain(conn: &Connection) -> Result<()> {
    let now = now_ms();
    let mut st = conn.prepare("SELECT id, fence_token, runner_id FROM runner_jobs WHERE state = 'Leased' AND accepted_at IS NULL AND leased_at < ?1")?;
    let unaccepted: Vec<(String, Option<i64>, Option<String>)> = st
        .query_map([now - offer_ms()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (id, fence, runner) in unaccepted {
        conn.execute(
            "UPDATE runner_jobs SET state = 'Queued', runner_id = NULL, fence_token = NULL, lease_expires_at = NULL, attempt = attempt - 1,
               updated_at = ?1 WHERE id = ?2 AND state = 'Leased' AND accepted_at IS NULL",
            params![now, id],
        )?;
        event(
            conn,
            &id,
            "offer_expired",
            fence,
            runner.as_deref(),
            json!({ "note": "the runner never accepted the lease, so it never ran; requeued (attempt not consumed, fence retired)" }),
        )?;
    }
    let mut st = conn.prepare("SELECT id, fence_token, runner_id FROM runner_jobs WHERE state = 'Leased' AND accepted_at IS NOT NULL AND lease_expires_at < ?1")?;
    let stalled: Vec<(String, Option<i64>, Option<String>)> = st
        .query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, fence, runner) in stalled {
        conn.execute("UPDATE runner_jobs SET state = 'Stalled', updated_at = ?1 WHERE id = ?2 AND state = 'Leased'", params![now, id])?;
        event(
            conn,
            &id,
            "runner_unreachable",
            fence,
            runner.as_deref(),
            json!({ "note": "lease expired without a heartbeat; the runner may still be executing, so the job is held, not re-leased" }),
        )?;
    }
    let mut st = conn.prepare("SELECT id, fence_token, runner_id FROM runner_jobs WHERE state IN ('Queued','Leased','Stalled') AND deadline_at + ?1 < ?2")?;
    let late: Vec<(String, Option<i64>, Option<String>)> = st
        .query_map(params![DEADLINE_GRACE_MS, now], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (id, fence, runner) in late {
        conn.execute("UPDATE runner_jobs SET state = 'TimedOut', finished_at = ?1, updated_at = ?1 WHERE id = ?2", params![now, id])?;
        event(
            conn,
            &id,
            "timed_out",
            fence,
            runner.as_deref(),
            json!({ "note": "deadline passed without a result" }),
        )?;
    }
    conn.execute(
        "DELETE FROM runner_nonces WHERE seen_at < ?1",
        [now - 4 * proto::MAX_CLOCK_SKEW_MS],
    )?;
    Ok(())
}

fn matches(req: &Value, runner_id: &str, name: &str, caps: &Capabilities, op: &str) -> bool {
    let s = |k: &str| req.get(k).and_then(|v| v.as_str());
    caps.operations.iter().any(|o| o == op)
        && s("runner").is_none_or(|r| r == runner_id || r == name)
        && s("os").is_none_or(|o| o == caps.os)
        && s("arch").is_none_or(|a| a == caps.arch)
}

fn lease_one(
    conn: &Connection,
    runner_id: &str,
    name: &str,
    caps: &Capabilities,
    slots: i64,
) -> Result<Option<JobSpec>> {
    let busy: i64 = conn.query_row(
        "SELECT count(*) FROM runner_jobs WHERE runner_id = ?1 AND state IN ('Leased','Stalled')",
        [runner_id],
        |r| r.get(0),
    )?;
    if busy >= caps.max_concurrent.max(1) as i64 || slots <= 0 {
        return Ok(None);
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let mut st = tx.prepare("SELECT id, requirements, operation FROM runner_jobs WHERE state = 'Queued' ORDER BY created_at")?;
    let queued: Vec<(String, String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(st);
    let Some((id, _, _)) = queued.into_iter().find(|(_, req, op)| {
        matches(
            &serde_json::from_str(req).unwrap_or(Value::Null),
            runner_id,
            name,
            caps,
            op,
        )
    }) else {
        return Ok(None);
    };
    let fence: i64 = tx.query_row(
        "UPDATE runner_fence SET value = value + 1 WHERE id = 1 RETURNING value",
        [],
        |r| r.get(0),
    )?;
    let now = now_ms();
    let n = tx.execute(
        "UPDATE runner_jobs SET state = 'Leased', runner_id = ?1, fence_token = ?2, attempt = attempt + 1, leased_at = ?3,
           lease_expires_at = ?4, updated_at = ?3 WHERE id = ?5 AND state = 'Queued'",
        params![runner_id, fence, now, now + lease_ms(), id],
    )?;
    if n != 1 {
        return Ok(None);
    }
    let j = job_json(&tx, &id)?;
    event(
        &tx,
        &id,
        "leased",
        Some(fence),
        Some(runner_id),
        json!({ "attempt": j["attempt"], "runner": name }),
    )?;
    tx.commit()?;
    let spec = JobSpec {
        job_id: id,
        attempt: j["attempt"].as_i64().unwrap_or(1),
        fence_token: fence,
        root_goal_id: j["root_goal_id"].as_str().unwrap_or("").into(),
        operation: j["operation"].as_str().unwrap_or("").into(),
        args: j["args"].clone(),
        source: SourceRef {
            sha256: j["source_sha256"].as_str().unwrap_or("").into(),
            size: j["source_size"].as_u64().unwrap_or(0),
            identity: j["source_identity"].clone(),
        },
        deadline_at: j["deadline_at"].as_i64().unwrap_or(0),
        timeout_secs: j["timeout_secs"].as_u64().unwrap_or(600),
        limits: serde_json::from_value(j["limits"].clone()).unwrap_or_default(),
    };
    Ok(Some(spec))
}

// ---------------------------------------------------------------------------
// The server

struct Server {
    home: PathBuf,
    key: SigningKey,
    max_body: usize,
}

struct Reply {
    status: u16,
    body: Vec<u8>,
}

fn reply(status: u16, v: Value) -> Reply {
    Reply {
        status,
        body: v.to_string().into_bytes(),
    }
}

fn err(status: u16, msg: &str) -> Reply {
    reply(status, json!({ "error": msg }))
}

fn header<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn query(path: &str, key: &str) -> Option<String> {
    path.split_once('?')?
        .1
        .split('&')
        .find_map(|kv| kv.strip_prefix(&format!("{key}=")).map(str::to_string))
}

#[derive(Debug)]
struct Caller {
    id: String,
    name: String,
    receipt: Value,
}

impl Server {
    /// Verify a signed runner request; returns the caller or an error reply.
    fn authenticate(
        &self,
        conn: &Connection,
        method: &str,
        path: &str,
        h: &[(String, String)],
        body: &[u8],
    ) -> Result<Caller, Reply> {
        let (Some(id), Some(ts), Some(nonce), Some(sig)) = (
            header(h, "X-Orbd-Runner"),
            header(h, "X-Orbd-Timestamp"),
            header(h, "X-Orbd-Nonce"),
            header(h, "X-Orbd-Signature"),
        ) else {
            return Err(err(401, "unsigned request"));
        };
        let ts: i64 = ts.parse().map_err(|_| err(401, "bad timestamp"))?;
        if (now_ms() - ts).abs() > proto::MAX_CLOCK_SKEW_MS {
            return Err(err(401, "timestamp outside the allowed clock skew"));
        }
        let row: Option<(String, String, String)> = conn
            .query_row(
                "SELECT name, public_key, state FROM runners WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| err(500, &e.to_string()))?;
        let Some((name, pk, state)) = row else {
            return Err(err(401, "unknown runner"));
        };
        if !proto::verify_hex(
            &pk,
            &proto::request_message(method, path, ts, nonce, body),
            sig,
        ) {
            return Err(err(401, "bad signature"));
        }
        if state != "Active" {
            return Err(err(403, "runner revoked"));
        }
        let fresh = conn
            .execute("INSERT INTO runner_nonces (runner_id, nonce, seen_at) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING", params![id, nonce, now_ms()])
            .map_err(|e| err(500, &e.to_string()))?;
        if fresh == 0 {
            return Err(err(401, "replayed request"));
        }
        let receipt = json!({ "runner_id": id, "timestamp": ts, "nonce": nonce, "signature": sig, "body_sha256": sha256_hex(body), "path": path });
        Ok(Caller {
            id: id.into(),
            name,
            receipt,
        })
    }

    fn enroll(&self, conn: &Connection, h: &[(String, String)], body: &[u8]) -> Reply {
        let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let (Some(secret), Some(pk), Some(name)) = (
            v["token_secret"].as_str(),
            v["public_key"].as_str(),
            v["name"].as_str(),
        ) else {
            return err(400, "token_secret, public_key and name are required");
        };
        let (ts, nonce, sig) = (
            header(h, "X-Orbd-Timestamp")
                .and_then(|t| t.parse::<i64>().ok())
                .unwrap_or(0),
            header(h, "X-Orbd-Nonce").unwrap_or(""),
            header(h, "X-Orbd-Signature").unwrap_or(""),
        );
        if (now_ms() - ts).abs() > proto::MAX_CLOCK_SKEW_MS
            || !proto::verify_hex(
                pk,
                &proto::request_message("POST", "/v1/enroll", ts, nonce, body),
                sig,
            )
        {
            return err(401, "enrollment must be signed by the new machine key");
        }
        if !proto::identity_ok(name) {
            return err(400, "bad runner name");
        }
        let res = (|| -> Result<Reply> {
            let tx = rusqlite::Transaction::new_unchecked(
                conn,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            let row: Option<(String, i64, Option<i64>)> = tx
                .query_row("SELECT name, expires_at, used_at FROM runner_enrollments WHERE token_hash = ?1", [sha256_hex(secret.as_bytes())], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()?;
            let Some((tname, exp, used)) = row else {
                return Ok(err(403, "unknown enrollment token"));
            };
            if used.is_some() {
                return Ok(err(403, "enrollment token already used"));
            }
            if now_ms() > exp {
                return Ok(err(403, "enrollment token expired"));
            }
            let id = format!("rn-{}", hex::encode(proto::random_bytes::<5>()));
            let caps: Capabilities =
                serde_json::from_value(v["capabilities"].clone()).unwrap_or_default();
            tx.execute(
                "INSERT INTO runners (id, name, public_key, state, capabilities, enrolled_at, last_seen_at) VALUES (?1, ?2, ?3, 'Active', ?4, ?5, ?5)",
                params![id, tname, pk, serde_json::to_string(&caps)?, now_ms()],
            )?;
            tx.execute(
                "UPDATE runner_enrollments SET used_at = ?1, runner_id = ?2 WHERE token_hash = ?3",
                params![now_ms(), id, sha256_hex(secret.as_bytes())],
            )?;
            tx.commit()?;
            Ok(reply(
                200,
                json!({ "runner_id": id, "name": tname, "host_public_key": proto::public_hex(&self.key) }),
            ))
        })();
        res.unwrap_or_else(|e| err(500, &format!("{e:#}")))
    }

    fn heartbeat(&self, conn: &Connection, c: &Caller, body: &[u8]) -> Result<Reply> {
        let v: Value = serde_json::from_slice(body)?;
        let caps: Capabilities =
            serde_json::from_value(v["capabilities"].clone()).unwrap_or_default();
        let locals: Vec<LocalJob> =
            serde_json::from_value(v["local_jobs"].clone()).unwrap_or_default();
        let now = now_ms();
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE runners SET capabilities = ?1, last_seen_at = ?2 WHERE id = ?3",
            params![serde_json::to_string(&caps)?, now, c.id],
        )?;
        let (mut cancel, mut forget) = (vec![], vec![]);
        for l in &locals {
            let row: Option<(String, Option<i64>, Option<String>)> = tx
                .query_row(
                    "SELECT state, fence_token, runner_id FROM runner_jobs WHERE id = ?1",
                    [&l.job_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((state, fence, holder)) = row else {
                forget.push(json!({ "job_id": l.job_id, "fence_token": l.fence_token }));
                continue;
            };
            let current = fence == Some(l.fence_token) && holder.as_deref() == Some(c.id.as_str());
            if !current {
                if l.status == "running" {
                    cancel.push(json!({ "job_id": l.job_id, "fence_token": l.fence_token }));
                }
                if l.status == "interrupted" {
                    forget.push(json!({ "job_id": l.job_id, "fence_token": l.fence_token }));
                }
                continue;
            }
            match (state.as_str(), l.status.as_str()) {
                ("Leased" | "Stalled", "running" | "finished") => {
                    tx.execute("UPDATE runner_jobs SET state = 'Leased', lease_expires_at = ?1, updated_at = ?2 WHERE id = ?3", params![now + lease_ms(), now, l.job_id])?;
                    if state == "Stalled" {
                        event(
                            &tx,
                            &l.job_id,
                            "runner_reconnected",
                            fence,
                            Some(&c.id),
                            json!({ "runner_status": l.status }),
                        )?;
                    }
                }
                ("Leased" | "Stalled", "interrupted") => {
                    interrupt(
                        &tx,
                        &l.job_id,
                        "the runner restarted and did not finish the job (it does not re-run jobs itself)",
                    )?;
                    forget.push(json!({ "job_id": l.job_id, "fence_token": l.fence_token }));
                }
                ("Cancelled" | "TimedOut", "running") => {
                    cancel.push(json!({ "job_id": l.job_id, "fence_token": l.fence_token }))
                }
                (_, "interrupted") => {
                    forget.push(json!({ "job_id": l.job_id, "fence_token": l.fence_token }))
                }
                _ => {}
            }
        }
        tx.commit()?;
        Ok(reply(
            200,
            json!({ "cancel": cancel, "forget": forget, "server_time": now }),
        ))
    }

    fn poll(&self, c: &Caller, body: &[u8]) -> Result<Reply> {
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let slots = v["slots"].as_i64().unwrap_or(1);
        let until = now_ms() + v["wait_ms"].as_i64().unwrap_or(15_000).clamp(0, 20_000);
        let (lock, cvar) = job_wake();
        loop {
            let seq = *lock.lock().unwrap_or_else(|e| e.into_inner());
            let conn = hconn(&self.home)?;
            conn.execute(
                "UPDATE runners SET last_seen_at = ?1 WHERE id = ?2",
                params![now_ms(), c.id],
            )?;
            let caps: Capabilities = serde_json::from_str(&conn.query_row(
                "SELECT capabilities FROM runners WHERE id = ?1",
                [&c.id],
                |r| r.get::<_, String>(0),
            )?)
            .unwrap_or_default();
            if let Some(spec) = lease_one(&conn, &c.id, &c.name, &caps, slots)? {
                return Ok(reply(200, json!({ "job": spec })));
            }
            let remaining = until - now_ms();
            if remaining <= 0 {
                return Ok(reply(200, json!({ "job": null })));
            }
            let wait_for = Duration::from_millis((remaining as u64).min(5_000));
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if *guard == seq {
                let _ = cvar.wait_timeout(guard, wait_for);
            }
        }
    }

    /// The caller must hold the current lease of `job` at `fence`.
    fn current_lease(
        &self,
        conn: &Connection,
        c: &Caller,
        job: &str,
        fence: i64,
    ) -> Result<Option<Value>> {
        let j = job_json(conn, job)?;
        let ok = j["fence_token"].as_i64() == Some(fence)
            && j["runner_id"] == c.id.as_str()
            && matches!(j["state"].as_str(), Some("Leased" | "Stalled"));
        Ok(ok.then_some(j))
    }

    /// The runner has journaled the offered job and will execute it.
    fn accept(&self, conn: &Connection, c: &Caller, job: &str, body: &[u8]) -> Result<Reply> {
        let v: Value = serde_json::from_slice(body)?;
        let fence = v["fence_token"].as_i64().unwrap_or(-1);
        if self.current_lease(conn, c, job, fence)?.is_none() {
            return Ok(err(409, "offer expired or not yours: do not run"));
        }
        let first: bool = conn.query_row(
            "SELECT accepted_at IS NULL FROM runner_jobs WHERE id = ?1",
            [job],
            |r| r.get(0),
        )?;
        conn.execute(
            "UPDATE runner_jobs SET accepted_at = coalesce(accepted_at, ?1), lease_expires_at = ?2, updated_at = ?1 WHERE id = ?3 AND fence_token = ?4",
            params![now_ms(), now_ms() + lease_ms(), job, fence],
        )?;
        if first {
            event(conn, job, "accepted", Some(fence), Some(&c.id), json!({}))?;
        }
        Ok(reply(200, json!({ "run": true })))
    }

    fn get_blob(&self, conn: &Connection, c: &Caller, path: &str) -> Result<Reply> {
        let sha = path
            .trim_start_matches("/v1/blobs/")
            .split('?')
            .next()
            .unwrap_or("");
        let (Some(job), Some(fence)) = (
            query(path, "job"),
            query(path, "fence").and_then(|f| f.parse().ok()),
        ) else {
            return Ok(err(400, "job and fence required"));
        };
        let Some(j) = self.current_lease(conn, c, &job, fence)? else {
            return Ok(err(409, "not the current lease holder"));
        };
        if j["source_sha256"] != sha {
            return Ok(err(403, "blob is not this job's source"));
        }
        Ok(Reply {
            status: 200,
            body: read_blob(&self.home, sha)?,
        })
    }

    fn put_blob(&self, conn: &Connection, c: &Caller, path: &str, body: &[u8]) -> Result<Reply> {
        let sha = path
            .trim_start_matches("/v1/blobs/")
            .split('?')
            .next()
            .unwrap_or("")
            .to_string();
        let (Some(job), Some(fence)) = (
            query(path, "job"),
            query(path, "fence").and_then(|f| f.parse::<i64>().ok()),
        ) else {
            return Ok(err(400, "job and fence required"));
        };
        let Some(j) = self.current_lease(conn, c, &job, fence)? else {
            return Ok(err(409, "stale fence: artifacts are not accepted"));
        };
        let limits: Limits = serde_json::from_value(j["limits"].clone()).unwrap_or_default();
        if body.len() as u64 > limits.max_artifact_bytes.max(limits.max_log_bytes) {
            return Ok(err(413, "artifact exceeds the size limit"));
        }
        if sha256_hex(body) != sha {
            return Ok(err(400, "artifact bytes do not match their sha256"));
        }
        put_blob(
            conn,
            &self.home,
            body,
            &format!("runner {} job {job} fence {fence}", c.id),
        )?;
        Ok(reply(200, json!({ "stored": sha })))
    }

    fn job_events(&self, conn: &Connection, c: &Caller, job: &str, body: &[u8]) -> Result<Reply> {
        let v: Value = serde_json::from_slice(body)?;
        let fence = v["fence_token"].as_i64().unwrap_or(-1);
        if self.current_lease(conn, c, job, fence)?.is_none() {
            return Ok(err(409, "stale fence"));
        }
        let from = v["from_seq"].as_i64().unwrap_or(0);
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        for (i, e) in v["events"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .take(5000)
            .enumerate()
        {
            let line = e["line"].as_str().unwrap_or("");
            // seq is allocated inside the INSERT (never collides); the only
            // conflict left is a re-sent line (same fence + line_seq): skipped.
            tx.execute(
                "INSERT INTO runner_job_events (job_id, seq, at, fence_token, runner_id, type, line_seq, data)
                 SELECT ?1, coalesce(max(seq), 0) + 1, ?2, ?3, ?4, 'log', ?5, ?6 FROM runner_job_events WHERE job_id = ?1
                 ON CONFLICT DO NOTHING",
                params![job, now_ms(), fence, c.id, from + i as i64, json!({ "line": &line[..line.len().min(2000)] }).to_string()],
            )?;
        }
        tx.commit()?;
        Ok(reply(200, json!({ "ok": true })))
    }

    fn result(&self, conn: &Connection, c: &Caller, job: &str, body: &[u8]) -> Result<Reply> {
        let r: JobResult = serde_json::from_slice(body)?;
        let j = job_json(conn, job)?;
        if r.job_id != job {
            return Ok(err(400, "result names another job"));
        }
        // Idempotent repeat of an accepted result.
        if j["state"] == "Completed"
            && j["fence_token"].as_i64() == Some(r.fence_token)
            && j["result_sha256"] == sha256_hex(body).as_str()
        {
            return Ok(reply(200, json!({ "accepted": true, "repeat": true })));
        }
        if self.current_lease(conn, c, job, r.fence_token)?.is_none() {
            event(
                conn,
                job,
                "stale_result_rejected",
                Some(r.fence_token),
                Some(&c.id),
                json!({ "current_fence": j["fence_token"], "state": j["state"] }),
            )?;
            return Ok(err(
                409,
                "stale fence or job no longer leased; result rejected",
            ));
        }
        // Every artifact must already be stored with exactly this digest and size.
        for a in &r.artifacts {
            let ok = proto::sha_ok(&a.sha256)
                && read_blob(&self.home, &a.sha256)
                    .map(|b| b.len() as u64 == a.size)
                    .unwrap_or(false);
            if !ok {
                return Ok(err(
                    400,
                    &format!(
                        "artifact {} is missing or does not match its digest",
                        a.name
                    ),
                ));
            }
        }
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        if j["state"] == "Stalled" {
            // The result can arrive before the next heartbeat: the runner is back either way.
            event(
                &tx,
                job,
                "runner_reconnected",
                Some(r.fence_token),
                Some(&c.id),
                json!({ "runner_status": "delivered result" }),
            )?;
        }
        tx.execute(
            "UPDATE runner_jobs SET state = 'Completed', result = ?1, result_sha256 = ?2, result_receipt = ?3, finished_at = ?4, updated_at = ?4
             WHERE id = ?5 AND fence_token = ?6 AND state IN ('Leased','Stalled')",
            params![String::from_utf8_lossy(body), sha256_hex(body), c.receipt.to_string(), now_ms(), job, r.fence_token],
        )?;
        event(
            &tx,
            job,
            "result",
            Some(r.fence_token),
            Some(&c.id),
            json!({
                "status": r.status, "exit_code": r.exit_code, "duration_ms": r.duration_ms, "tests": r.tests,
                "diagnostics": r.diagnostics.len(), "artifacts": r.artifacts, "result_sha256": sha256_hex(body), "receipt": c.receipt,
            }),
        )?;
        tx.commit()?;
        Ok(reply(200, json!({ "accepted": true })))
    }

    fn handle(&self, method: &str, path: &str, h: &[(String, String)], body: &[u8]) -> Reply {
        let conn = match hconn(&self.home) {
            Ok(c) => c,
            Err(e) => return err(500, &format!("{e:#}")),
        };
        if method == "POST" && path == "/v1/enroll" {
            return self.enroll(&conn, h, body);
        }
        let c = match self.authenticate(&conn, method, path, h, body) {
            Ok(c) => c,
            Err(r) => return r,
        };
        let route = path.split('?').next().unwrap_or("");
        let res = match (method, route) {
            ("POST", "/v1/heartbeat") => self.heartbeat(&conn, &c, body),
            ("POST", "/v1/poll") => self.poll(&c, body),
            ("GET", p) if p.starts_with("/v1/blobs/") => self.get_blob(&conn, &c, path),
            ("PUT", p) if p.starts_with("/v1/blobs/") => self.put_blob(&conn, &c, path, body),
            ("POST", p) if p.starts_with("/v1/jobs/") && p.ends_with("/events") => self.job_events(
                &conn,
                &c,
                p.trim_start_matches("/v1/jobs/")
                    .trim_end_matches("/events"),
                body,
            ),
            ("POST", p) if p.starts_with("/v1/jobs/") && p.ends_with("/accept") => self.accept(
                &conn,
                &c,
                p.trim_start_matches("/v1/jobs/")
                    .trim_end_matches("/accept"),
                body,
            ),
            ("POST", p) if p.starts_with("/v1/jobs/") && p.ends_with("/result") => self.result(
                &conn,
                &c,
                p.trim_start_matches("/v1/jobs/")
                    .trim_end_matches("/result"),
                body,
            ),
            _ => Ok(err(404, "no route")),
        };
        res.unwrap_or_else(|e| err(500, &format!("{e:#}")))
    }

    fn serve_conn(&self, mut s: TcpStream) {
        let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
        let Ok((method, path, h, body)) = read_request(&mut s, self.max_body) else {
            let _ = write_response(
                &mut s,
                413,
                &[],
                b"{\"error\":\"bad or oversized request\"}",
            );
            return;
        };
        let r = self.handle(&method, &path, &h, &body);
        let nonce = header(&h, "X-Orbd-Nonce").unwrap_or("");
        let sig = proto::sign_hex(
            &self.key,
            &proto::response_message(nonce, r.status, &r.body),
        );
        let _ = write_response(
            &mut s,
            r.status,
            &[
                ("Content-Type".into(), "application/json".into()),
                ("X-Orbd-Host-Signature".into(), sig),
            ],
            &r.body,
        );
    }
}

/// Run the runner service. `bind` must be a private address.
pub fn runnerd(home: &Path, bind: &str) -> Result<()> {
    let addr: std::net::SocketAddr = bind.parse().context("bind must be IP:PORT")?;
    if !(addr.ip().is_loopback() || is_private(&addr.ip()))
        && std::env::var("ORBD_ALLOW_PUBLIC_BIND").as_deref() != Ok("1")
    {
        bail!(
            "refusing to bind the runner service to a public address ({bind}); use loopback or a private network"
        );
    }
    let key = host_key(home)?;
    let listener = TcpListener::bind(addr)?;
    eprintln!(
        "orbd runnerd listening on http://{} (host key fingerprint {})",
        listener.local_addr()?,
        proto::fingerprint(&proto::public_hex(&key))
    );
    let srv = Arc::new(Server {
        home: home.to_path_buf(),
        key,
        max_body: (Limits::default().max_source_bytes as usize)
            .max(Limits::default().max_artifact_bytes as usize)
            + (1 << 20),
    });
    let m = srv.clone();
    std::thread::spawn(move || {
        loop {
            if let Err(e) = hconn(&m.home).and_then(|c| maintain(&c)) {
                eprintln!("runnerd: maintain: {e:#}");
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    for s in listener.incoming() {
        let Ok(s) = s else { continue };
        let srv = srv.clone();
        std::thread::spawn(move || srv.serve_conn(s));
    }
    Ok(())
}

pub fn is_private_ip(ip: &std::net::IpAddr) -> bool {
    is_private(ip)
}

fn is_private(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v) => {
            v.is_private() || v.octets()[0] == 100 && (64..128).contains(&v.octets()[1])
        } // RFC1918 + CGNAT (Tailscale)
        std::net::IpAddr::V6(v) => (v.segments()[0] & 0xfe00) == 0xfc00, // ULA
    }
}

// ---------------------------------------------------------------------------
// Source bundles from orbs

/// Export an orb's working tree as a content-addressed bundle in the blob
/// store. Runs as a fenced orb task; the bytes are checked against the task's
/// receipt digest before they are stored. Idempotent by `key`.
pub fn export_orb_source(h: &Host, orb: &str, key: &str, max_bytes: u64) -> Result<SourceRef> {
    let mut rec = h.must(orb)?;
    if rec.state != "Running" {
        h.start(orb)?;
        rec = h.must(orb)?;
    }
    let oc = h.orb_db(&rec)?;
    let payload = json!({ "agent_tool": { "op": "export_source", "root": "/workspace/project", "max_bytes": max_bytes } });
    let tid = crate::tasks::submit_keyed(&oc, key, &payload.to_string(), 300_000)?;
    let until = now_ms() + 330_000;
    loop {
        let t = crate::tasks::get(&oc, tid)?.context("export task vanished")?;
        match t.state.as_str() {
            "Completed" if t.artifacts_promoted == 1 => {
                let arts: Vec<crate::spool::ArtifactRef> =
                    serde_json::from_str(t.artifacts.as_deref().unwrap_or("[]"))?;
                let dir = h.orb_paths(&rec).artifacts().join(tid.to_string());
                let digest = |n: &str| arts.iter().find(|a| a.name == n).map(|a| a.sha256.clone());
                let result: Value =
                    serde_json::from_slice(&std::fs::read(dir.join("result.json"))?)?;
                if digest("result.json")
                    != Some(sha256_hex(&std::fs::read(dir.join("result.json"))?))
                {
                    bail!("export result does not match its receipt");
                }
                if result["is_error"].as_bool().unwrap_or(true) {
                    bail!("source export failed: {}", result["output"]);
                }
                let tar = std::fs::read(dir.join("source.tar"))?;
                let sha = sha256_hex(&tar);
                if Some(sha.clone()) != digest("source.tar")
                    || result["data"]["sha256"] != sha.as_str()
                {
                    bail!("source bundle does not match its receipt digest");
                }
                put_blob(&h.conn, &h.home, &tar, &format!("orb {orb} task {tid}"))?;
                return Ok(SourceRef {
                    sha256: sha,
                    size: tar.len() as u64,
                    identity: result["data"]["identity"].clone(),
                });
            }
            "Completed" | "Pending" | "Claimed" | "Dispatched" | "Running" => {}
            other => bail!(
                "source export ended {other}: {}",
                t.result.unwrap_or_default()
            ),
        }
        if now_ms() > until {
            bail!("source export timed out");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

// ---------------------------------------------------------------------------
// Relay: expose runnerd on a private interface; pausable for partition tests.

/// Forward `listen` -> `to`. While `pause_file` exists, live connections are
/// cut and new ones refused (a controllable network partition).
pub fn relay(listen: &str, to: &str, pause_file: Option<&Path>) -> Result<()> {
    let addr: std::net::SocketAddr = listen.parse().context("listen must be IP:PORT")?;
    if !(addr.ip().is_loopback() || is_private(&addr.ip()))
        && std::env::var("ORBD_ALLOW_PUBLIC_BIND").as_deref() != Ok("1")
    {
        bail!(
            "refusing to relay on a public address ({listen}); use loopback or a private network"
        );
    }
    let listener = TcpListener::bind(addr)?;
    eprintln!(
        "orbd relay {} -> {to}{}",
        listener.local_addr()?,
        pause_file
            .map(|p| format!(" (paused while {} exists)", p.display()))
            .unwrap_or_default()
    );
    let conns: Arc<Mutex<std::collections::HashMap<u64, (TcpStream, TcpStream)>>> = Arc::default();
    let next_id = std::sync::atomic::AtomicU64::new(1);
    let paused = |p: Option<&Path>| p.is_some_and(|p| p.exists());
    if let Some(pf) = pause_file.map(Path::to_path_buf) {
        let conns = conns.clone();
        std::thread::spawn(move || {
            let mut was = false;
            loop {
                let now = pf.exists();
                if now && !was {
                    eprintln!("orbd relay: paused (partition)");
                    for (_, (c, u)) in conns.lock().unwrap().drain() {
                        let _ = c.shutdown(std::net::Shutdown::Both);
                        let _ = u.shutdown(std::net::Shutdown::Both);
                    }
                }
                if !now && was {
                    eprintln!("orbd relay: resumed");
                }
                was = now;
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }
    for c in listener.incoming().flatten() {
        if paused(pause_file) {
            let _ = c.shutdown(std::net::Shutdown::Both);
            continue;
        }
        let Ok(u) = TcpStream::connect(to) else {
            continue;
        };
        let conn_id = next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        conns
            .lock()
            .unwrap()
            .insert(conn_id, (c.try_clone()?, u.try_clone()?));
        let remaining = Arc::new(std::sync::atomic::AtomicU8::new(2));
        let (mut c1, mut u1) = (c.try_clone()?, u.try_clone()?);
        let conns1 = conns.clone();
        let rem1 = remaining.clone();
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut c1, &mut u1);
            let _ = u1.shutdown(std::net::Shutdown::Write);
            let _ = c1.shutdown(std::net::Shutdown::Read);
            if rem1.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) == 1 {
                conns1.lock().unwrap().remove(&conn_id);
            }
        });
        let (mut u2, mut c2) = (u, c);
        let conns2 = conns.clone();
        let rem2 = remaining;
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut u2, &mut c2);
            let _ = c2.shutdown(std::net::Shutdown::Write);
            let _ = u2.shutdown(std::net::Shutdown::Read);
            if rem2.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) == 1 {
                conns2.lock().unwrap().remove(&conn_id);
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_public_binds() {
        for (a, ok) in [
            ("127.0.0.1", true),
            ("10.1.2.3", true),
            ("192.168.1.5", true),
            ("100.101.1.2", true),
            ("8.8.8.8", false),
            ("0.0.0.0", false),
        ] {
            let ip: std::net::IpAddr = a.parse().unwrap();
            assert_eq!(ip.is_loopback() || is_private(&ip), ok, "{a}");
        }
    }
}
