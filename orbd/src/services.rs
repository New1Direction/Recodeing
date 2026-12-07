//! Minimal supervised service manager, owned by the control plane.
//!
//! Duplicate prevention does not rely on PID bookkeeping: each service process
//! inherits an exclusive `flock` on `services/<name>.lock`. The kernel releases
//! it only when the last process holding it exits, so "lock held" == "an
//! instance is alive", across supervisor crashes and PID reuse. A start attempt
//! that cannot take the lock adopts the running instance instead.
use crate::config::{RestartPolicy, ServiceSpec};
use crate::crash;
use crate::hooks::ENV_ALLOWLIST;
use crate::paths::OrbPaths;
use crate::procs;
use crate::util::now_ms;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ServiceRow {
    pub name: String,
    pub state: String,
    pub port: Option<i64>,
    pub pid: Option<i64>,
    pub pid_start_time: Option<i64>,
    pub starts: i64,
    pub restarts: i64,
    pub health_failures: i64,
    pub last_exit: Option<String>,
}

pub fn rows(conn: &Connection) -> Result<Vec<ServiceRow>> {
    let mut st = conn.prepare(
        "SELECT name, state, port, pid, pid_start_time, starts, restarts, health_failures, last_exit
         FROM services ORDER BY name",
    )?;
    let v = st
        .query_map([], |r| {
            Ok(ServiceRow {
                name: r.get(0)?,
                state: r.get(1)?,
                port: r.get(2)?,
                pid: r.get(3)?,
                pid_start_time: r.get(4)?,
                starts: r.get(5)?,
                restarts: r.get(6)?,
                health_failures: r.get(7)?,
                last_exit: r.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(v)
}

fn row(conn: &Connection, name: &str) -> Result<Option<ServiceRow>> {
    Ok(rows(conn)?.into_iter().find(|r| r.name == name))
}

fn event(conn: &Connection, name: &str, ev: &str, pid: Option<i64>, detail: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO service_events (name, at, event, pid, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![name, now_ms(), ev, pid, detail],
    )?;
    Ok(())
}

fn set_state(conn: &Connection, name: &str, state: &str) -> Result<()> {
    conn.execute(
        "UPDATE services SET state = ?1, updated_at = ?2 WHERE name = ?3",
        params![state, now_ms(), name],
    )?;
    Ok(())
}

/// HTTP GET over a raw socket. 2xx/3xx = healthy. No health path = port accepts.
pub fn probe(port: u16, path: Option<&str>) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let Some(path) = path else { return true };
    let _ = s.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = s.set_write_timeout(Some(Duration::from_millis(500)));
    if s.write_all(
        format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 64];
    let mut got = Vec::new();
    while got.len() < 12 {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => got.extend_from_slice(&buf[..n]),
        }
    }
    let line = String::from_utf8_lossy(&got);
    let code: u16 = line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (200..400).contains(&code)
}

fn free_port() -> Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

pub struct Manager {
    pub p: OrbPaths,
    pub project: PathBuf,
    pub orb_id: String,
    pub specs: BTreeMap<String, ServiceSpec>,
    children: HashMap<String, Child>,
    next_check: HashMap<String, i64>,
    backoff_until: HashMap<String, i64>,
}

impl Manager {
    pub fn new(
        p: OrbPaths,
        project: PathBuf,
        orb_id: String,
        specs: BTreeMap<String, ServiceSpec>,
    ) -> Self {
        Self {
            p,
            project,
            orb_id,
            specs,
            children: HashMap::new(),
            next_check: HashMap::new(),
            backoff_until: HashMap::new(),
        }
    }

    pub fn lock_path(&self, name: &str) -> PathBuf {
        self.p.services().join(format!("{name}.lock"))
    }

    pub fn alive(&self, name: &str) -> bool {
        procs::flock_held(&self.lock_path(name)).unwrap_or(false)
    }

    fn port_for(&self, conn: &Connection, name: &str, spec: &ServiceSpec) -> Result<u16> {
        if let Some(p) = spec.port {
            return Ok(p);
        }
        let persisted: Option<i64> = conn
            .query_row("SELECT port FROM services WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()?
            .flatten();
        Ok(match persisted {
            Some(p) => p as u16,
            None => free_port()?,
        })
    }

    /// Start `name` unless an instance is already alive (then adopt it).
    /// Returns true if a new process was spawned.
    pub fn start(&mut self, conn: &Connection, name: &str, epoch: i64) -> Result<bool> {
        let spec = self.specs.get(name).context("unknown service")?.clone();
        let port = self.port_for(conn, name, &spec)?;
        conn.execute(
            "INSERT INTO services (name, state, desired, port, updated_at) VALUES (?1, 'Stopped', 'Running', ?2, ?3)
             ON CONFLICT(name) DO UPDATE SET desired = 'Running', port = ?2",
            params![name, port, now_ms()],
        )?;
        let Some(lock) = procs::try_flock(&self.lock_path(name))? else {
            event(
                conn,
                name,
                "adopted",
                row(conn, name)?.and_then(|r| r.pid),
                "instance already holds the service lock",
            )?;
            return Ok(false);
        };
        let log_path = self.p.services().join(format!("{name}.log"));
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)?;
        let mut cmd = Command::new("bash");
        cmd.arg("-c").arg(&spec.command);
        cmd.current_dir(match &spec.cwd {
            Some(c) => self.project.join(c),
            None => self.project.clone(),
        });
        cmd.env_clear();
        for k in ENV_ALLOWLIST {
            if let Ok(v) = std::env::var(k) {
                cmd.env(k, v);
            }
        }
        cmd.envs(&spec.env)
            .env("PORT", port.to_string())
            .env("ORB_ID", &self.orb_id)
            .env("ORB_SERVICE", name)
            .env("ORB_ACTIVATION_EPOCH", epoch.to_string())
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        let lock_fd = lock.as_raw_fd();
        unsafe {
            cmd.pre_exec(move || {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // Let the service (and its descendants) inherit the lock.
                let flags = libc::fcntl(lock_fd, libc::F_GETFD);
                if flags < 0 || libc::fcntl(lock_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd
            .spawn()
            .with_context(|| format!("spawn service {name}"))?;
        drop(lock); // the child's copy keeps the lock held
        let pid = child.id() as i64;
        let start = procs::start_time(pid as i32).map(|s| s as i64);
        conn.execute(
            "UPDATE services SET state = 'Starting', pid = ?1, pid_start_time = ?2, activation_epoch = ?3,
               starts = starts + 1, health_failures = 0, log_path = ?4, updated_at = ?5 WHERE name = ?6",
            params![pid, start, epoch, log_path.to_string_lossy(), now_ms(), name],
        )?;
        event(conn, name, "spawned", Some(pid), &format!("port={port}"))?;
        self.children.insert(name.to_string(), child);
        crash::point("service.after_spawn");
        Ok(true)
    }

    pub fn wait_healthy(&mut self, conn: &Connection, name: &str) -> Result<bool> {
        let spec = self.specs[name].clone();
        let port = self.port_for(conn, name, &spec)?;
        let deadline = now_ms() + (spec.startup_timeout_secs * 1000.0) as i64;
        while now_ms() < deadline {
            if probe(port, spec.health.as_deref()) {
                self.mark_healthy(conn, name)?;
                return Ok(true);
            }
            if !self.alive(name) {
                self.reap(name);
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        set_state(conn, name, "Unhealthy")?;
        event(
            conn,
            name,
            "startup_failed",
            None,
            "not healthy before startup timeout",
        )?;
        Ok(false)
    }

    fn mark_healthy(&self, conn: &Connection, name: &str) -> Result<()> {
        let was: Option<String> = conn
            .query_row("SELECT state FROM services WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()?;
        conn.execute(
            "UPDATE services SET state = 'Running', health_failures = 0, last_healthy_at = ?1, updated_at = ?1 WHERE name = ?2",
            params![now_ms(), name],
        )?;
        if was.as_deref() != Some("Running") {
            event(conn, name, "healthy", None, "")?;
        }
        Ok(())
    }

    fn reap(&mut self, name: &str) -> Option<String> {
        if let Some(mut c) = self.children.remove(name)
            && let Ok(st) = c.wait()
        {
            return Some(format!("{st}"));
        }
        procs::reap_any();
        None
    }

    /// Stop with SIGTERM -> grace -> SIGKILL on the whole process group.
    pub fn stop(&mut self, conn: &Connection, name: &str, why: &str) -> Result<()> {
        let grace = self
            .specs
            .get(name)
            .map(|s| s.stop_grace_ms)
            .unwrap_or(3000);
        if let Some(r) = row(conn, name)?
            && let (Some(pid), Some(st)) = (r.pid, r.pid_start_time)
            && (procs::is_same_process(pid as i32, st as u64)
                || !procs::session_members(pid as i32).is_empty())
        {
            procs::terminate_session(pid as i32, grace);
        }
        self.reap(name);
        let deadline = now_ms() + 2000;
        while self.alive(name) && now_ms() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        if self.alive(name) {
            bail!("service {name} still holds its lock after stop");
        }
        conn.execute(
            "UPDATE services SET state = 'Stopped', pid = NULL, pid_start_time = NULL, updated_at = ?1 WHERE name = ?2",
            params![now_ms(), name],
        )?;
        event(conn, name, "stopped", None, why)?;
        Ok(())
    }

    pub fn stop_all(&mut self, conn: &Connection, why: &str) -> Result<()> {
        let names: Vec<String> = rows(conn)?.into_iter().map(|r| r.name).collect();
        for n in names {
            self.stop(conn, &n, why)?;
        }
        Ok(())
    }

    /// Start every declared service and wait for health. Returns the names of
    /// required services that failed (empty = success).
    pub fn start_all(&mut self, conn: &Connection, epoch: i64) -> Result<Vec<String>> {
        let mut failed = vec![];
        conn.execute("UPDATE services SET restarts = 0", [])?;
        let names: Vec<String> = self.specs.keys().cloned().collect();
        for n in names {
            self.start(conn, &n, epoch)?;
            if !self.wait_healthy(conn, &n)? && self.specs[&n].required {
                failed.push(n);
            }
        }
        Ok(failed)
    }

    /// Required services not currently healthy.
    pub fn required_unhealthy(&self, conn: &Connection) -> Result<Vec<String>> {
        let rows = rows(conn)?;
        Ok(self
            .specs
            .iter()
            .filter(|(_, s)| s.required)
            .filter(|(n, _)| !rows.iter().any(|r| &r.name == *n && r.state == "Running"))
            .map(|(n, _)| n.clone())
            .collect())
    }

    /// One supervision pass: exits, health checks, restart policy.
    pub fn tick(&mut self, conn: &Connection, epoch: i64) -> Result<()> {
        let now = now_ms();
        let names: Vec<String> = self.specs.keys().cloned().collect();
        for name in names {
            let spec = self.specs[&name].clone();
            let Some(r) = row(conn, &name)? else { continue };
            if r.state == "Failed" || r.state == "Stopped" {
                continue;
            }
            if r.state == "Backoff" {
                if now >= *self.backoff_until.get(&name).unwrap_or(&0) {
                    conn.execute(
                        "UPDATE services SET restarts = restarts + 1 WHERE name = ?1",
                        [&name],
                    )?;
                    event(conn, &name, "restart", None, "backoff elapsed")?;
                    self.start(conn, &name, epoch)?;
                }
                continue;
            }
            if !self.alive(&name) {
                let exit = self.reap(&name);
                let clean = exit
                    .as_deref()
                    .is_some_and(|e| e.ends_with("exit status: 0"));
                let exit_desc =
                    exit.unwrap_or_else(|| "exited (not our child; status unknown)".into());
                conn.execute(
                    "UPDATE services SET last_exit = ?1, pid = NULL, pid_start_time = NULL WHERE name = ?2",
                    params![exit_desc, name],
                )?;
                event(conn, &name, "exited", r.pid, &exit_desc)?;
                let restart = match spec.restart {
                    RestartPolicy::Always => true,
                    RestartPolicy::OnFailure => !clean,
                    RestartPolicy::Never => false,
                };
                self.schedule_restart(conn, &name, &spec, &r, restart)?;
                continue;
            }
            if now < *self.next_check.get(&name).unwrap_or(&0) {
                continue;
            }
            self.next_check
                .insert(name.clone(), now + spec.health_interval_ms as i64);
            let port = r.port.unwrap_or(0) as u16;
            if probe(port, spec.health.as_deref()) {
                self.mark_healthy(conn, &name)?;
            } else {
                let fails = r.health_failures + 1;
                conn.execute(
                    "UPDATE services SET health_failures = ?1 WHERE name = ?2",
                    params![fails, name],
                )?;
                if r.state == "Starting"
                    && now - self.started_at(conn, &name)?
                        < (spec.startup_timeout_secs * 1000.0) as i64
                {
                    continue;
                }
                if fails >= spec.unhealthy_threshold as i64 {
                    set_state(conn, &name, "Unhealthy")?;
                    event(
                        conn,
                        &name,
                        "unhealthy",
                        r.pid,
                        &format!("{fails} consecutive failed probes"),
                    )?;
                    if spec.restart != RestartPolicy::Never {
                        self.stop(conn, &name, "unhealthy")?;
                        let r2 = row(conn, &name)?.unwrap();
                        self.schedule_restart(conn, &name, &spec, &r2, true)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn started_at(&self, conn: &Connection, name: &str) -> Result<i64> {
        Ok(conn
            .query_row(
                "SELECT max(at) FROM service_events WHERE name = ?1 AND event = 'spawned'",
                [name],
                |r| r.get::<_, Option<i64>>(0),
            )?
            .unwrap_or(0))
    }

    fn schedule_restart(
        &mut self,
        conn: &Connection,
        name: &str,
        spec: &ServiceSpec,
        r: &ServiceRow,
        restart: bool,
    ) -> Result<()> {
        if restart && (r.restarts as u32) < spec.max_restarts {
            let delay = (200i64 << r.restarts.min(5)).min(5_000);
            self.backoff_until
                .insert(name.to_string(), now_ms() + delay);
            set_state(conn, name, "Backoff")?;
        } else {
            set_state(conn, name, if restart { "Failed" } else { "Stopped" })?;
            event(
                conn,
                name,
                if restart { "gave_up" } else { "not_restarted" },
                None,
                &format!("restarts={}", r.restarts),
            )?;
        }
        Ok(())
    }

    /// After a supervisor restart: services still holding their lock are adopted,
    /// never respawned; dead ones are handed to the restart policy.
    pub fn adopt(&mut self, conn: &Connection) -> Result<()> {
        for r in rows(conn)? {
            if !self.specs.contains_key(&r.name) || r.state == "Stopped" {
                continue;
            }
            if self.alive(&r.name) {
                event(conn, &r.name, "adopted", r.pid, "supervisor reconnect")?;
            }
        }
        Ok(())
    }
}
