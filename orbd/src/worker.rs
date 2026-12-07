//! Docker worker identity: one persistent container per orb, adopted across
//! supervisor restarts and orb deactivation/reactivation.
use crate::crash;
use crate::docker::{self, docker};
use crate::paths::OrbPaths;
use crate::procs;
use crate::spool::read_heartbeat;
use crate::util::{atomic_write, now_ms, sha256_hex};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

pub const WORKER_TS: &str = include_str!("../worker/worker.ts");
pub const JOB_TS: &str = include_str!("../worker/job.ts");
pub const AGENT_TOOLS_TS: &str = include_str!("../worker/agent_tools.ts");
pub const DEFAULT_IMAGE: &str = "oven/bun:1-alpine";

pub fn worker_digest() -> String {
    sha256_hex(format!("{WORKER_TS}\0{JOB_TS}\0{AGENT_TOOLS_TS}").as_bytes())
}

pub fn install_code(p: &OrbPaths) -> Result<()> {
    atomic_write(&p.worker_code().join("worker.ts"), WORKER_TS.as_bytes())?;
    atomic_write(&p.worker_code().join("job.ts"), JOB_TS.as_bytes())?;
    atomic_write(
        &p.worker_code().join("agent_tools.ts"),
        AGENT_TOOLS_TS.as_bytes(),
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct WorkerRow {
    pub generation: i64,
    pub state: String,
    pub container_name: Option<String>,
    pub container_id: Option<String>,
    pub image: Option<String>,
    pub docker_started_at: Option<String>,
}

pub fn row(conn: &Connection) -> Result<WorkerRow> {
    Ok(conn.query_row(
        "SELECT generation, state, container_name, container_id, image, docker_started_at FROM worker WHERE id = 1",
        [],
        |r| {
            Ok(WorkerRow {
                generation: r.get(0)?,
                state: r.get(1)?,
                container_name: r.get(2)?,
                container_id: r.get(3)?,
                image: r.get(4)?,
                docker_started_at: r.get(5)?,
            })
        },
    )?)
}

fn name_for(orb_id: &str, generation: i64) -> String {
    format!("orbd-{orb_id}-w{generation}")
}

fn create(p: &OrbPaths, orb_id: &str, generation: i64, name: &str, image: &str) -> Result<String> {
    let uid = unsafe { libc::getuid() };
    let gid = unsafe { libc::getgid() };
    let spool = format!("{}:/spool", p.spool().canonicalize()?.display());
    let code = format!(
        "{}:/opt/worker:ro",
        p.worker_code().canonicalize()?.display()
    );
    let generation_s = generation.to_string();
    let lbl_orb = format!("orbd.orb={orb_id}");
    let lbl_gen = format!("orbd.generation={generation_s}");
    let lbl_dig = format!("orbd.worker_digest={}", worker_digest());
    let user = format!("{uid}:{gid}");
    let mut args = vec!["create"];
    args.extend(crate::isolation::container_args());
    args.extend([
        "--name",
        name,
        "--label",
        &lbl_orb,
        "--label",
        &lbl_gen,
        "--label",
        &lbl_dig,
        "--init",
        "--user",
        &user,
        "--network",
        "none",
        "--memory",
        "512m",
        "--pids-limit",
        "512",
        "--restart",
        "no",
        "-v",
        &spool,
        "-v",
        &code,
        "-e",
        "SPOOL=/spool",
        image,
        "bun",
        "/opt/worker/worker.ts",
    ]);
    let id = docker(&args)?;
    Ok(id)
}

fn verify_identity(c: &docker::Container, orb_id: &str, generation: i64) -> Result<()> {
    let lo = c.labels.get("orbd.orb").map(String::as_str);
    let lg = c.labels.get("orbd.generation").map(String::as_str);
    if lo != Some(orb_id) || lg != Some(&generation.to_string()) {
        bail!(
            "container {} identity mismatch: labels orb={lo:?} gen={lg:?}, expected orb={orb_id} gen={generation}",
            c.id
        );
    }
    Ok(())
}

/// Ensure the orb's single worker container exists, has the recorded identity,
/// and is running. Returns the container id.
///
/// Crash safety: the generation and deterministic name are committed *before*
/// `docker create`; Docker's name uniqueness then makes a retried create
/// impossible to duplicate, and a crash after create is repaired by adopting
/// the container by name.
pub fn ensure(conn: &Connection, p: &OrbPaths, orb_id: &str) -> Result<String> {
    install_code(p)?;
    if local_mode() {
        return ensure_local(conn, p);
    }
    let w = row(conn)?;
    let image = match &w.image {
        Some(i) => i.clone(),
        None => {
            let wanted =
                std::env::var("ORBD_WORKER_IMAGE").unwrap_or_else(|_| DEFAULT_IMAGE.into());
            docker::resolve_image(&wanted)?.0
        }
    };
    let mut id: Option<String> = None;
    let mut generation = w.generation;
    match w.state.as_str() {
        "Created" | "Stopped" => {
            let cid = w
                .container_id
                .clone()
                .context("worker row missing container id")?;
            match docker::inspect(&cid)? {
                Some(c) => {
                    verify_identity(&c, orb_id, generation)?;
                    id = Some(c.id);
                }
                None => {
                    eprintln!("orbd: worker container {cid} vanished; creating a new generation");
                }
            }
        }
        "Creating" => {
            let name = w
                .container_name
                .clone()
                .context("creating row missing name")?;
            if let Some(c) = docker::inspect(&name)? {
                verify_identity(&c, orb_id, generation)?;
                eprintln!(
                    "orbd: adopting container {} created before a crash",
                    &c.id[..12]
                );
                record_created(conn, generation, &c.id)?;
                id = Some(c.id);
            } else {
                let cid = create(p, orb_id, generation, &name, &image)?;
                crash::point("docker.after_create");
                record_created(conn, generation, &cid)?;
                id = Some(cid);
            }
        }
        _ => {}
    }
    let id = match id {
        Some(id) => id,
        None => {
            generation += 1;
            let name = name_for(orb_id, generation);
            conn.execute(
                "UPDATE worker SET generation = ?1, state = 'Creating', container_name = ?2,
                   container_id = NULL, image = ?3, worker_digest = ?4, updated_at = ?5 WHERE id = 1",
                params![generation, name, image, worker_digest(), now_ms()],
            )?;
            crash::point("docker.before_create");
            let cid = create(p, orb_id, generation, &name, &image)?;
            crash::point("docker.after_create");
            record_created(conn, generation, &cid)?;
            cid
        }
    };
    // Exactly one container may carry this orb's label.
    let all = docker::list_by_label("orbd.orb", orb_id)?;
    if all.len() != 1 || all[0] != id {
        bail!(
            "orb {orb_id} has {} labelled containers {:?}; expected only {id}",
            all.len(),
            all
        );
    }
    let c = docker::inspect(&id)?.context("container disappeared")?;
    crate::isolation::verify_container(&id, "none")?;
    if !c.running {
        docker(&["start", &id])?;
        crash::point("docker.after_start");
        let c = docker::inspect(&id)?.context("container disappeared after start")?;
        conn.execute(
            "UPDATE worker SET state = 'Created', docker_started_at = ?1, updated_at = ?2 WHERE id = 1",
            params![c.started_at, now_ms()],
        )?;
        wait_boot(p, c.started_at_ms())?;
    }
    Ok(id)
}

fn record_created(conn: &Connection, generation: i64, id: &str) -> Result<()> {
    let n = conn.execute(
        "UPDATE worker SET state = 'Created', container_id = ?1, updated_at = ?2 WHERE id = 1 AND generation = ?3",
        params![id, now_ms(), generation],
    )?;
    if n != 1 {
        bail!("worker generation changed under us");
    }
    Ok(())
}

impl docker::Container {
    pub fn started_at_ms(&self) -> i64 {
        parse_rfc3339_utc_ms(&self.started_at).unwrap_or(0)
    }
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = m as i64;
    let d = d as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn parse_ascii_digits<T: std::str::FromStr>(slice: &str) -> Option<T> {
    if !slice.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    slice.parse().ok()
}

fn parse_rfc3339_utc_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if !s.is_ascii() || s.len() < 20 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = parse_ascii_digits(&s[0..4])?;
    let month: u32 = parse_ascii_digits(&s[5..7])?;
    let day: u32 = parse_ascii_digits(&s[8..10])?;
    let hour: i64 = parse_ascii_digits(&s[11..13])?;
    let min: i64 = parse_ascii_digits(&s[14..16])?;
    let sec: i64 = parse_ascii_digits(&s[17..19])?;
    if !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let mut rest = &s[19..];
    let mut millis: i64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if frac_len == 0 {
            return None;
        }
        let frac = &after_dot[..frac_len];
        let padded: String = frac.chars().chain(std::iter::repeat('0')).take(3).collect();
        millis = padded.parse().ok()?;
        rest = &after_dot[frac_len..];
    }
    let offset_secs: i64 = if rest.eq_ignore_ascii_case("Z") {
        0
    } else if (rest.starts_with('+') || rest.starts_with('-'))
        && rest.len() == 6
        && rest.as_bytes()[3] == b':'
    {
        let sign = if rest.starts_with('+') { 1 } else { -1 };
        let oh: i64 = parse_ascii_digits(&rest[1..3])?;
        let om: i64 = parse_ascii_digits(&rest[4..6])?;
        if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + min * 60 + sec)?
        .checked_sub(offset_secs)?;
    secs.checked_mul(1000)?.checked_add(millis)
}

/// Wait until a worker boot newer than `since_ms` is heartbeating.
pub fn wait_boot(p: &OrbPaths, since_ms: i64) -> Result<String> {
    let deadline = now_ms() + 30_000;
    while now_ms() < deadline {
        if let Some(hb) = read_heartbeat(p)
            && hb.at >= since_ms
            && now_ms() - hb.at < 2_000
        {
            return Ok(hb.boot_id);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    bail!("worker did not heartbeat within 30s")
}

pub fn stop(conn: &Connection, p: &OrbPaths) -> Result<()> {
    let w = row(conn)?;
    if let Some(id) = w
        .container_id
        .as_deref()
        .filter(|i| i.starts_with("local:"))
    {
        if let Some(pid) = local_pid(id) {
            procs::terminate_session(pid, 5000);
        }
        if procs::flock_held(&lock_path(p))? {
            bail!("local worker still holds its lock after stop");
        }
        conn.execute(
            "UPDATE worker SET state = 'Stopped', updated_at = ?1 WHERE id = 1",
            [now_ms()],
        )?;
        return Ok(());
    }
    if let Some(id) = w.container_id {
        if docker::inspect(&id)?.is_some_and(|c| c.running) {
            docker(&["stop", "-t", "5", &id])?;
        }
        conn.execute(
            "UPDATE worker SET state = 'Stopped', updated_at = ?1 WHERE id = 1",
            [now_ms()],
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Local mode (`ORBD_WORKER_MODE=local`): the worker is a process inside the
// orb sandbox instead of a nested container. Identity is the worker flock
// (held by the worker process for its whole life) plus (pid, start time).

pub fn local_mode() -> bool {
    std::env::var("ORBD_WORKER_MODE").as_deref() == Ok("local")
}

fn lock_path(p: &OrbPaths) -> std::path::PathBuf {
    p.worker_state().join("worker.lock")
}

fn local_pid(id: &str) -> Option<i32> {
    id.strip_prefix("local:")?.split(':').next()?.parse().ok()
}

fn ensure_local(conn: &Connection, p: &OrbPaths) -> Result<String> {
    let Some(lock) = procs::try_flock(&lock_path(p))? else {
        // Alive: reconnect to the same worker process.
        return Ok(row(conn)?
            .container_id
            .unwrap_or_else(|| "local:unknown".into()));
    };
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p.worker_state().join("worker.out"))?;
    let mut cmd = Command::new("bun");
    cmd.arg(p.worker_code().join("worker.ts"))
        .env_clear()
        .env("SPOOL", p.spool())
        .env("ORBD_EGRESS_FILE", p.runtime().join("egress.json"))
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    for k in crate::hooks::ENV_ALLOWLIST {
        if let Ok(v) = std::env::var(k) {
            cmd.env(k, v);
        }
    }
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
    let since = now_ms();
    let child = cmd.spawn().context("spawn local worker (bun)")?;
    drop(lock);
    let pid = child.id() as i32;
    let id = format!("local:{pid}:{}", procs::start_time(pid).unwrap_or(0));
    conn.execute(
        "UPDATE worker SET generation = generation + 1, state = 'Created', container_name = 'local',
           container_id = ?1, image = 'local', docker_started_at = ?2, updated_at = ?2 WHERE id = 1",
        params![id, since],
    )?;
    std::mem::forget(child); // reaped by reap_any (or by PID 1 if we die)
    wait_boot(p, since)?;
    Ok(id)
}

/// Is the worker identified by `id` alive?
pub fn is_running(p: &OrbPaths, id: &str) -> Result<bool> {
    if id.starts_with("local:") {
        return procs::flock_held(&lock_path(p));
    }
    Ok(docker::inspect(id)?.is_some_and(|c| c.running))
}

/// Forcefully kill a hung worker.
pub fn kill(p: &OrbPaths, id: &str) {
    if let Some(pid) = local_pid(id) {
        procs::terminate_session(pid, 0);
        let _ = p;
    } else {
        let _ = docker(&["kill", id]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn container_with_started_at(started_at: &str) -> docker::Container {
        docker::Container {
            id: "cid".into(),
            name: "name".into(),
            running: true,
            paused: false,
            started_at: started_at.into(),
            exit_code: 0,
            labels: HashMap::new(),
            image: "img".into(),
        }
    }

    #[test]
    fn started_at_ms_parses_rfc3339_timestamps_without_date_binary() {
        assert_eq!(
            container_with_started_at("1970-01-01T00:00:00Z").started_at_ms(),
            0
        );
        assert_eq!(
            container_with_started_at("2026-11-29T07:47:16.123456789Z").started_at_ms(),
            1_795_938_436_123
        );
        assert_eq!(
            container_with_started_at("2024-02-29T23:59:59.5Z").started_at_ms(),
            1_709_251_199_500
        );
        assert_eq!(
            container_with_started_at("2026-11-29T09:47:16+02:00").started_at_ms(),
            1_795_938_436_000
        );
        assert_eq!(container_with_started_at("invalid").started_at_ms(), 0);
        assert_eq!(parse_rfc3339_utc_ms("2024-01-01T00:00:0éZ"), None);
        assert_eq!(parse_rfc3339_utc_ms("+202-01-01T00:00:00Z"), None);
        assert_eq!(parse_rfc3339_utc_ms("2024-+1-01T00:00:00Z"), None);
        assert_eq!(parse_rfc3339_utc_ms("2024-01-01T00:00:00++1:00"), None);
    }
}
