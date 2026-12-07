//! Bounded, observable `.agents/setup` and `.agents/resume` execution.
//!
//! * Bounded twice: the hook runs under coreutils `timeout --kill-after`, which
//!   keeps the bound even if the supervisor dies, and the supervisor also kills
//!   the hook's process group at the deadline.
//! * Observable: every run is a `hook_runs` row with status, exit code, signal,
//!   script digest, log path and log tail; stdout+stderr go to a log file.
//! * Contained: hooks run in their own session; anything still running when the
//!   hook exits is killed (long-lived processes belong to the service manager).
//! * Credential hygiene: setup gets a scrubbed environment and no secrets, so
//!   nothing it writes can leak a credential into a prepared environment.
use crate::crash;
use crate::paths::OrbPaths;
use crate::procs;
use crate::util::{file_tail, now_ms, sha256_file};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, Stdio};

pub const ENV_ALLOWLIST: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "TZ", "TMPDIR",
];
pub const SECRET_PREFIX: &str = "ORB_SECRET_";

#[derive(Debug, Clone, PartialEq)]
pub struct HookResult {
    pub id: i64,
    pub status: String,
    pub exit_code: Option<i32>,
}

impl HookResult {
    pub fn ok(&self) -> bool {
        matches!(self.status.as_str(), "Succeeded" | "Skipped")
    }
}

/// Marks runs left `Running` by a dead supervisor as `Crashed`, killing any
/// still-live hook process group first so two copies never overlap.
pub fn recover(conn: &Connection) -> Result<()> {
    let mut st =
        conn.prepare("SELECT id, pid, pid_start_time FROM hook_runs WHERE status = 'Running'")?;
    let rows: Vec<(i64, Option<i32>, Option<i64>)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, pid, start) in rows {
        let mut detail = "supervisor died while hook was running".to_string();
        if let (Some(pid), Some(start)) = (pid, start)
            && (procs::is_same_process(pid, start as u64)
                || !procs::session_members(pid).is_empty())
        {
            procs::terminate_session(pid, 2000);
            detail.push_str("; orphaned hook process group killed");
        }
        conn.execute(
            "UPDATE hook_runs SET status = 'Crashed', finished_at = ?1,
               log_tail = coalesce(log_tail, '') || ?2 WHERE id = ?3",
            params![now_ms(), format!("\n[orbd] {detail}"), id],
        )?;
    }
    Ok(())
}

pub fn last_status(conn: &Connection, kind: &str, epoch: Option<i64>) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT status FROM hook_runs WHERE kind = ?1 AND activation_epoch IS ?2 ORDER BY id DESC LIMIT 1",
            params![kind, epoch],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn succeeded(conn: &Connection, kind: &str, epoch: Option<i64>) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM hook_runs WHERE kind = ?1 AND activation_epoch IS ?2 AND status IN ('Succeeded','Skipped')",
        params![kind, epoch],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

pub struct HookCall<'a> {
    pub kind: &'a str,
    pub epoch: Option<i64>,
    pub timeout_ms: i64,
    pub extra_env: Vec<(String, String)>,
}

pub fn run(conn: &Connection, p: &OrbPaths, project: &Path, call: HookCall) -> Result<HookResult> {
    let mut script = project.join(".agents").join(call.kind);
    // A project without its own setup may be provisioned by its reviewed
    // registry spec, placed in the orb's runtime dir by the host.
    if call.kind == "setup" && !script.exists() && p.runtime().join("project-setup").exists() {
        script = p.runtime().join("project-setup");
    }
    let attempt: i64 = conn.query_row(
        "SELECT count(*) + 1 FROM hook_runs WHERE kind = ?1 AND activation_epoch IS ?2",
        params![call.kind, call.epoch],
        |r| r.get(0),
    )?;
    let now = now_ms();
    let insert = |status: &str, tail: &str| -> Result<HookResult> {
        conn.execute(
            "INSERT INTO hook_runs (kind, activation_epoch, attempt, status, timeout_ms, log_tail, started_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![call.kind, call.epoch, attempt, status, call.timeout_ms, tail, now],
        )?;
        Ok(HookResult {
            id: conn.last_insert_rowid(),
            status: status.into(),
            exit_code: None,
        })
    };
    let meta = match std::fs::metadata(&script) {
        Ok(m) => m,
        Err(_) => return insert("Skipped", "no hook present"),
    };
    if meta.permissions().mode() & 0o111 == 0 || !meta.is_file() {
        return insert(
            "NotExecutable",
            &format!("{} exists but is not an executable file", script.display()),
        );
    }
    let digest = sha256_file(&script)?;
    let log_path = p.hook_logs().join(format!(
        "{}-e{}-a{attempt}-{now}.log",
        call.kind,
        call.epoch.unwrap_or(0)
    ));
    let log = std::fs::File::create(&log_path)?;
    let build_cmd = |with_timeout: bool| -> Result<Command> {
        let mut cmd = if with_timeout {
            let mut c = Command::new("timeout");
            c.arg("--kill-after=3s")
                .arg(format!("{:.3}s", call.timeout_ms as f64 / 1000.0))
                .arg(&script);
            c
        } else {
            Command::new(&script)
        };
        cmd.current_dir(project)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log.try_clone()?);
        for k in ENV_ALLOWLIST {
            if let Ok(v) = std::env::var(k) {
                cmd.env(k, v);
            }
        }
        cmd.env("ORB_HOOK", call.kind)
            .env("ORB_PROJECT_DIR", project)
            .env("ORB_HOOK_ATTEMPT", attempt.to_string());
        if crate::worker::local_mode() {
            let path = p.runtime().join("egress.json");
            if path.exists() {
                let env: std::collections::HashMap<String, String> =
                    serde_json::from_slice(&std::fs::read(path)?)?;
                cmd.envs(env);
            }
        }
        for (k, v) in &call.extra_env {
            cmd.env(k, v);
        }
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(cmd)
    };
    let (mut child, using_external_timeout) = match build_cmd(true)?.spawn() {
        Ok(c) => (c, true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            (build_cmd(false)?.spawn().context("spawn hook")?, false)
        }
        Err(e) => return Err(e).context("spawn hook"),
    };
    let pid = child.id() as i32;
    let start = procs::start_time(pid).map(|s| s as i64);
    conn.execute(
        "INSERT INTO hook_runs (kind, activation_epoch, attempt, script_sha256, status, pid, pid_start_time,
           timeout_ms, log_path, started_at) VALUES (?1, ?2, ?3, ?4, 'Running', ?5, ?6, ?7, ?8, ?9)",
        params![call.kind, call.epoch, attempt, digest, pid, start, call.timeout_ms,
                log_path.to_string_lossy(), now],
    )?;
    let id = conn.last_insert_rowid();
    crash::point(if call.kind == "setup" {
        "setup.running"
    } else {
        "resume.running"
    });

    // Supervisor-side bound (and primary deadline when coreutils `timeout` is absent).
    let soft_deadline = now + call.timeout_ms;
    let hard_deadline = if using_external_timeout {
        now + call.timeout_ms + 5_000
    } else {
        soft_deadline + 3_000
    };
    let mut sent_term = false;
    let mut did_timeout = false;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break Some(s);
        }
        let t = now_ms();
        if !using_external_timeout && !sent_term && t >= soft_deadline {
            procs::kill_group(pid, libc::SIGTERM);
            sent_term = true;
            did_timeout = true;
        }
        if t > hard_deadline {
            did_timeout = true;
            procs::kill_group(pid, libc::SIGKILL);
            break child.wait().ok();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    // Nothing a hook starts may outlive it (unless it escapes via setsid).
    let survivors = procs::terminate_session(pid, 1000);
    if !survivors.is_empty() {
        eprintln!(
            "orbd: hook {} left unkillable processes {survivors:?}",
            call.kind
        );
    }
    let elapsed = now_ms() - now;
    let (exit_code, signal) = match status {
        Some(s) => (s.code(), s.signal()),
        None => (None, Some(libc::SIGKILL)),
    };
    // coreutils timeout exits 124 on SIGTERM timeout, 137 if it had to SIGKILL.
    let timed_out = did_timeout
        || (elapsed >= call.timeout_ms && matches!(exit_code, Some(124) | Some(137) | None));
    let st = if timed_out {
        "TimedOut"
    } else if exit_code == Some(0) {
        "Succeeded"
    } else {
        "Failed"
    };
    let tail = file_tail(&log_path, 4096);
    conn.execute(
        "UPDATE hook_runs SET status = ?1, exit_code = ?2, signal = ?3, log_tail = ?4, finished_at = ?5 WHERE id = ?6",
        params![st, exit_code, signal, tail, now_ms(), id],
    )?;
    Ok(HookResult {
        id,
        status: st.into(),
        exit_code,
    })
}

/// Secrets for resume: `ORB_SECRET_*` from the supervisor's own environment.
/// They are passed to the resume hook's process only; never to setup, never to
/// the database, never to disk by orbd.
/// In a sandbox, the host delivers them as a `KEY=VALUE` file on a host-only
/// bind mount (`ORBD_SECRETS_FILE`), never as container environment (which
/// `docker commit` would bake into snapshot images).
pub fn runtime_secrets() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| k.starts_with(SECRET_PREFIX))
        .collect();
    if let Ok(path) = std::env::var("ORBD_SECRETS_FILE") {
        for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
            if let Some((k, val)) = line.split_once('=')
                && k.starts_with(SECRET_PREFIX)
                && !v.iter().any(|(e, _)| e == k)
            {
                v.push((k.to_string(), val.to_string()));
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn hook_run_enforces_timeout_and_success() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("orbd-hooks-unit-{}-{nanos}", std::process::id()));
        let orb_dir = root.join("orb");
        let project = root.join("project");
        std::fs::create_dir_all(project.join(".agents")).unwrap();
        let paths = OrbPaths::new(&orb_dir);
        paths.ensure().unwrap();
        let conn = crate::db::open(&paths.db()).unwrap();

        let setup_script = project.join(".agents/setup");
        std::fs::write(&setup_script, "#!/bin/sh\necho hook-ok\n").unwrap();
        std::fs::set_permissions(&setup_script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ok_res = run(
            &conn,
            &paths,
            &project,
            HookCall {
                kind: "setup",
                epoch: None,
                timeout_ms: 5_000,
                extra_env: vec![],
            },
        )
        .unwrap();
        assert_eq!(ok_res.status, "Succeeded");
        assert_eq!(ok_res.exit_code, Some(0));

        let resume_script = project.join(".agents/resume");
        std::fs::write(&resume_script, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&resume_script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let to_res = run(
            &conn,
            &paths,
            &project,
            HookCall {
                kind: "resume",
                epoch: Some(1),
                timeout_ms: 250,
                extra_env: vec![],
            },
        )
        .unwrap();
        assert_eq!(to_res.status, "TimedOut");

        let _ = std::fs::remove_dir_all(&root);
    }
}
