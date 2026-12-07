//! Dynamic (agent-created) services and live portals (Spike 002C.2).
//!
//! An agent or operator registers a dev server for an orb; the host runs it
//! *inside* the orb via `docker exec` (never on the host), health-checks it
//! over the orb's network, keeps bounded logs, and the portal routes to it.
//! Service lifecycle is tied to the orb: the processes die with the container,
//! and registered services with desired=Running are restarted on orb start/wake.
use crate::docker::{self, docker};
use crate::host::Host;
use crate::util::now_ms;
use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

fn event(h: &Host, orb: &str, name: &str, ev: &str, detail: &str) {
    let _ = h.conn.execute(
        "INSERT INTO orb_service_events (orb, name, at, event, detail) VALUES (?1,?2,?3,?4,?5)",
        params![orb, name, now_ms(), ev, detail],
    );
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[derive(Debug, Clone)]
pub struct Spec {
    pub command: String,
    pub cwd: String,
    pub port: u16,
    pub health: Option<String>,
    pub env: BTreeMap<String, String>,
    pub restart: String,
}

pub fn register(
    h: &Host,
    orb: &str,
    name: &str,
    spec: &Spec,
    by: &str,
    run_id: Option<&str>,
) -> Result<()> {
    h.must(orb)?;
    if !valid_name(name) {
        bail!("service name must be lowercase alphanumeric/hyphen, start alphanumeric, max 32");
    }
    if spec.command.trim().is_empty() {
        bail!("command required");
    }
    if spec.cwd.starts_with('/') || spec.cwd.split('/').any(|c| c == "..") {
        bail!("cwd must be relative to the project root");
    }
    for k in spec.env.keys() {
        if ["PORT", "PATH", "HOME"].contains(&k.as_str()) {
            bail!("env {k} is managed by orbd");
        }
    }
    let reserved: Vec<String> = all(h, orb)?
        .into_iter()
        .filter(|s| s["name"] != name)
        .filter_map(|s| s["port"].as_u64())
        .map(|p| p.to_string())
        .collect();
    if reserved.contains(&spec.port.to_string()) {
        bail!(
            "port {} is already used by another service in this orb",
            spec.port
        );
    }
    h.conn.execute(
        "INSERT INTO orb_services (orb, name, command, cwd, port, health, env, restart, desired, created_by, run_id, created_at, updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'Running',?9,?10,?11,?11)
         ON CONFLICT(orb, name) DO UPDATE SET command=?3, cwd=?4, port=?5, health=?6, env=?7, restart=?8, desired='Running', updated_at=?11",
        params![orb, name, spec.command, spec.cwd, spec.port as i64, spec.health, serde_json::to_string(&spec.env)?, spec.restart, by, run_id, now_ms()],
    )?;
    event(
        h,
        orb,
        name,
        "registered",
        &format!("port={} by={by}", spec.port),
    );
    Ok(())
}

fn row(h: &Host, orb: &str, name: &str) -> Result<Option<Spec>> {
    Ok(h.conn.query_row(
        "SELECT command, cwd, port, health, env, restart FROM orb_services WHERE orb = ?1 AND name = ?2",
        params![orb, name],
        |r| Ok(Spec {
            command: r.get(0)?, cwd: r.get(1)?, port: r.get::<_, i64>(2)? as u16, health: r.get(3)?,
            env: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(), restart: r.get(5)?,
        }),
    ).optional()?)
}

/// Port a service listens on (for the portal), if registered.
pub fn port_of(h: &Host, orb: &str, name: &str) -> Result<Option<u16>> {
    Ok(h.conn
        .query_row(
            "SELECT port FROM orb_services WHERE orb = ?1 AND name = ?2",
            params![orb, name],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .map(|p| p as u16))
}

fn set_state(h: &Host, orb: &str, name: &str, state: &str) -> Result<()> {
    h.conn.execute(
        "UPDATE orb_services SET state = ?1, updated_at = ?2 WHERE orb = ?3 AND name = ?4",
        params![state, now_ms(), orb, name],
    )?;
    Ok(())
}

/// Start (or restart) the service inside the orb. Idempotent if already healthy.
pub fn start(h: &Host, orb: &str, name: &str) -> Result<()> {
    let rec = h.must(orb)?;
    if rec.state != "Running" {
        h.start(orb)?;
    }
    let rec = h.must(orb)?;
    crate::host::ensure_orb_isolation(&rec)?;
    let cid = rec
        .container_id
        .as_deref()
        .context("orb has no container")?;
    let spec = row(h, orb, name)?.with_context(|| format!("service {name} not registered"))?;
    if alive(cid, name)? {
        set_state(h, orb, name, "Running")?;
        return Ok(());
    }
    set_state(h, orb, name, "Starting")?;
    let mut envs = String::new();
    for (k, v) in &spec.env {
        envs.push_str(&format!(
            "export {}={}; ",
            shell_name(k)?,
            crate::coder::shell_quote(v)
        ));
    }
    // setsid: the process becomes a session leader (pgid == pid) so we can stop
    // the whole group later; pid recorded; output to a bounded log.
    let script = format!(
        "mkdir -p /orb/state/services; cd /workspace/project/{cwd}; {envs} export PORT={port}; \
         setsid bash -c 'echo $$ > /orb/state/services/{name}.pid; exec {cmd}' >> /orb/state/services/{name}.log 2>&1 &",
        cwd = spec.cwd,
        port = spec.port,
        cmd = spec.command,
    );
    let out = std::process::Command::new("docker")
        .args(["exec", "-d", cid, "bash", "-lc", &script])
        .output()?;
    if !out.status.success() {
        set_state(h, orb, name, "Failed")?;
        bail!("docker exec: {}", String::from_utf8_lossy(&out.stderr));
    }
    h.conn.execute("UPDATE orb_services SET starts = starts + 1, desired = 'Running', updated_at = ?1 WHERE orb = ?2 AND name = ?3", params![now_ms(), orb, name])?;
    event(h, orb, name, "started", &format!("port={}", spec.port));
    Ok(())
}

fn pid(cid: &str, name: &str) -> Option<i64> {
    let out = docker::docker(&[
        "exec",
        cid,
        "cat",
        &format!("/orb/state/services/{name}.pid"),
    ])
    .ok()?;
    out.trim().parse().ok()
}

fn alive(cid: &str, name: &str) -> Result<bool> {
    let Some(p) = pid(cid, name) else {
        return Ok(false);
    };
    Ok(docker::docker(&["exec", cid, "kill", "-0", &p.to_string()]).is_ok())
}

/// Health: connect to the orb's address and, if a path is set, GET it.
pub fn probe(h: &Host, orb: &str, name: &str) -> Result<bool> {
    let rec = h.must(orb)?;
    let ip = h.orb_ip(&rec)?;
    let Some(spec) = row(h, orb, name)? else {
        return Ok(false);
    };
    let addr = format!("{ip}:{}", spec.port);
    let Ok(mut s) =
        std::net::TcpStream::connect_timeout(&addr.parse()?, Duration::from_millis(800))
    else {
        return Ok(false);
    };
    let Some(path) = spec.health else {
        return Ok(true);
    };
    use std::io::{Read, Write};
    let _ = s.set_read_timeout(Some(Duration::from_millis(1500)));
    if s.write_all(
        format!("GET {path} HTTP/1.0\r\nHost: {ip}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .is_err()
    {
        return Ok(false);
    }
    let mut buf = [0u8; 64];
    let n = s.read(&mut buf).unwrap_or(0);
    let line = String::from_utf8_lossy(&buf[..n]);
    let code: u16 = line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    Ok((200..400).contains(&code))
}

pub fn wait_healthy(h: &Host, orb: &str, name: &str, secs: u64) -> Result<bool> {
    let rec = h.must(orb)?;
    let cid = rec.container_id.clone().unwrap_or_default();
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if probe(h, orb, name)? {
            set_state(h, orb, name, "Running")?;
            event(h, orb, name, "healthy", "");
            return Ok(true);
        }
        if !alive(&cid, name)? {
            set_state(h, orb, name, "Failed")?;
            event(
                h,
                orb,
                name,
                "exited",
                &logs(h, orb, name, 2000).unwrap_or_default(),
            );
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    set_state(h, orb, name, "Unhealthy")?;
    Ok(false)
}

pub fn stop(h: &Host, orb: &str, name: &str) -> Result<()> {
    let rec = h.must(orb)?;
    crate::host::ensure_orb_isolation(&rec)?;
    if let Some(cid) = &rec.container_id
        && let Some(p) = pid(cid, name)
    {
        let _ = docker(&[
            "exec",
            cid,
            "bash",
            "-c",
            &format!("kill -TERM -{p} 2>/dev/null; sleep 0.3; kill -KILL -{p} 2>/dev/null; true"),
        ]);
    }
    h.conn.execute("UPDATE orb_services SET desired = 'Stopped', state = 'Stopped', updated_at = ?1 WHERE orb = ?2 AND name = ?3", params![now_ms(), orb, name])?;
    event(h, orb, name, "stopped", "");
    Ok(())
}

pub fn logs(h: &Host, orb: &str, name: &str, max: usize) -> Result<String> {
    let rec = h.must(orb)?;
    crate::host::ensure_orb_isolation(&rec)?;
    let cid = rec.container_id.as_deref().context("no container")?;
    Ok(docker::docker(&[
        "exec",
        cid,
        "bash",
        "-c",
        &format!("tail -c {max} /orb/state/services/{name}.log 2>/dev/null || true"),
    ])
    .unwrap_or_default())
}

pub fn all(h: &Host, orb: &str) -> Result<Vec<Value>> {
    let mut st = h.conn.prepare("SELECT name, command, port, health, state, desired, restart, starts, run_id FROM orb_services WHERE orb = ?1 ORDER BY name")?;
    let v = st.query_map([orb], |r| Ok(json!({
        "name": r.get::<_, String>(0)?, "command": r.get::<_, String>(1)?, "port": r.get::<_, i64>(2)?, "health": r.get::<_, Option<String>>(3)?,
        "state": r.get::<_, String>(4)?, "desired": r.get::<_, String>(5)?, "restart": r.get::<_, String>(6)?, "starts": r.get::<_, i64>(7)?, "run_id": r.get::<_, Option<String>>(8)?,
    })))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(v)
}

/// Reconcile desired-Running services after an orb became active (start/wake):
/// start any that aren't alive, and tick health/restart for the rest.
pub fn reconcile(h: &Host, orb: &str) -> Result<()> {
    let rec = h.must(orb)?;
    if rec.state != "Running" {
        return Ok(());
    }
    crate::host::ensure_orb_isolation(&rec)?;
    let cid = rec.container_id.clone().unwrap_or_default();
    let mut st = h.conn.prepare(
        "SELECT name, restart, state FROM orb_services WHERE orb = ?1 AND desired = 'Running'",
    )?;
    let svcs: Vec<(String, String, String)> = st
        .query_map([orb], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(st);
    for (name, restart, state) in svcs {
        let up = alive(&cid, &name).unwrap_or(false);
        if up {
            if probe(h, orb, &name).unwrap_or(false) {
                set_state(h, orb, &name, "Running")?;
            }
            continue;
        }
        if state == "Failed" && restart == "never" {
            continue;
        }
        if restart == "never" && state == "Running" {
            set_state(h, orb, &name, "Stopped")?;
            continue;
        }
        event(h, orb, &name, "restart", &format!("was {state}"));
        let _ = start(h, orb, &name);
    }
    Ok(())
}

fn shell_name(k: &str) -> Result<String> {
    if k.is_empty()
        || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        || k.chars().next().unwrap().is_ascii_digit()
    {
        bail!("invalid env var name {k:?}");
    }
    Ok(k.to_string())
}
