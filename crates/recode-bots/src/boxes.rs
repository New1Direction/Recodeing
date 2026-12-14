//! Always-on Box lifecycle controller: start, stop, restart, logs, HTTP health checks, and
//! chat-driven hot-edits routed to the Box's owning Bot.
//!
//! On Linux hosts with a live `systemd --user` session (e.g. Hetzner `recodeing-cloud`), Boxes
//! run as persistent `recode-box-{slug}.service` user units with `Restart=always` and
//! `EnvironmentFile=-%h/.config/recode/cloud.env`, surviving reboots and SSH disconnects.
//! On macOS or test hosts without `systemd --user`, Boxes run as managed background processes
//! writing bounded logs to `<data_dir>/boxes/{slug}.log`.

use crate::commands;
use crate::error::{BotsError, Result};
use crate::store::boxes::{self, BoxRecord};
use crate::store::clean;
use rusqlite::Connection;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_LOG_BYTES: usize = 32 * 1024;

fn boxes_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("boxes")
}

fn log_path(data_dir: &Path, slug: &str) -> PathBuf {
    boxes_dir(data_dir).join(format!("{slug}.log"))
}

fn unit_name_for(slug: &str) -> String {
    format!("recode-box-{slug}.service")
}

fn has_systemd_user() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    if std::env::var_os("RECODE_BOX_NO_SYSTEMD").is_some() {
        return false;
    }
    Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn systemd_user_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| BotsError::Environment("HOME is not set".into()))?;
    Ok(home.join(".config/systemd/user"))
}

fn render_systemd_unit(record: &BoxRecord) -> String {
    let escaped_cmd = record.command.replace('%', "%%");
    format!(
        "[Unit]\n\
Description=Recodeing Box: {name} ({slug})\n\
After=network-online.target\n\
\n\
[Service]\n\
Type=simple\n\
WorkingDirectory={workdir}\n\
EnvironmentFile=-%h/.config/recode/cloud.env\n\
Environment=PORT={port}\n\
Environment=HOST=127.0.0.1\n\
Environment=RECODE_BOX_SLUG={slug}\n\
ExecStart=/bin/sh -lc {cmd:?}\n\
Restart=always\n\
RestartSec=3\n\
\n\
[Install]\n\
WantedBy=default.target\n",
        name = record.name,
        slug = record.slug,
        workdir = record.workdir,
        port = record.port,
        cmd = escaped_cmd,
    )
}

fn stop_pid(pid: i64) {
    if pid <= 1 {
        return;
    }
    let _ = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Start (or restart) a Box and record its live PID / systemd unit in SQLite.
pub fn start_box(conn: &Connection, data_dir: &Path, slug: &str) -> Result<BoxRecord> {
    let record = boxes::get_by_slug(conn, slug)?;
    let workdir = Path::new(&record.workdir);
    if !workdir.is_dir() {
        return Err(BotsError::invalid(format!(
            "box workdir `{}` does not exist",
            record.workdir
        )));
    }
    fs::create_dir_all(boxes_dir(data_dir))?;

    if has_systemd_user() {
        let unit = unit_name_for(&record.slug);
        let dir = systemd_user_dir()?;
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(&unit), render_systemd_unit(&record))?;
        let reload = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status()?;
        if !reload.success() {
            return Err(BotsError::Process(
                "systemctl --user daemon-reload failed".into(),
            ));
        }
        let start = Command::new("systemctl")
            .args(["--user", "enable", "--now", &unit])
            .status()?;
        if !start.success() {
            let _ = boxes::update_runtime(
                conn,
                slug,
                "failed",
                None,
                Some(&unit),
                Some("systemctl enable --now failed"),
            );
            return Err(BotsError::Process(format!(
                "failed to start systemd unit `{unit}`"
            )));
        }
        let pid = read_systemd_pid(&unit);
        return boxes::update_runtime(conn, slug, "running", pid, Some(&unit), None);
    }

    // Managed local process fallback (macOS / non-systemd / tests).
    if let Some(old_pid) = record.pid {
        stop_pid(old_pid);
    }
    let log_file_path = log_path(data_dir, &record.slug);
    let stdout_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_file_path)?;
    let stderr_file = stdout_file.try_clone()?;
    let child = Command::new("sh")
        .args(["-c", &record.command])
        .current_dir(workdir)
        .env("PORT", record.port.to_string())
        .env("HOST", "127.0.0.1")
        .env("RECODE_BOX_SLUG", &record.slug)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .map_err(|err| BotsError::Process(format!("could not spawn box `{slug}`: {err}")))?;
    let pid = i64::from(child.id());
    boxes::update_runtime(conn, slug, "running", Some(pid), None, None)
}

fn read_systemd_pid(unit: &str) -> Option<i64> {
    let out = Command::new("systemctl")
        .args(["--user", "show", "-p", "MainPID", "--value", unit])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let pid: i64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    (pid > 0).then_some(pid)
}

/// Stop a running Box cleanly.
pub fn stop_box(conn: &Connection, slug: &str) -> Result<BoxRecord> {
    let record = boxes::get_by_slug(conn, slug)?;
    if let Some(unit) = record.unit_name.as_deref()
        && has_systemd_user()
    {
        let _ = Command::new("systemctl")
            .args(["--user", "disable", "--now", unit])
            .status();
    }
    if let Some(pid) = record.pid {
        stop_pid(pid);
    }
    boxes::update_runtime(
        conn,
        slug,
        "stopped",
        None,
        record.unit_name.as_deref(),
        None,
    )
}

/// Restart a Box cleanly (stop if running, then start).
pub fn restart_box(conn: &Connection, data_dir: &Path, slug: &str) -> Result<BoxRecord> {
    let _ = stop_box(conn, slug)?;
    start_box(conn, data_dir, slug)
}

/// Stop and remove a Box and its systemd unit / log file.
pub fn delete_box(conn: &Connection, data_dir: &Path, slug: &str) -> Result<()> {
    let record = stop_box(conn, slug)?;
    if let Some(unit) = record.unit_name.as_deref()
        && let Ok(dir) = systemd_user_dir()
    {
        let _ = fs::remove_file(dir.join(unit));
        if has_systemd_user() {
            let _ = Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .status();
        }
    }
    let _ = fs::remove_file(log_path(data_dir, slug));
    boxes::delete(conn, slug)
}

/// Probe `http://127.0.0.1:{port}{health_path}` and persist the live health result.
pub fn probe_box_health(conn: &Connection, slug: &str) -> Result<BoxRecord> {
    let record = boxes::get_by_slug(conn, slug)?;
    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
    match TcpStream::connect_timeout(&addr, HEALTH_TIMEOUT) {
        Ok(mut stream) => {
            let _ = stream.set_read_timeout(Some(HEALTH_TIMEOUT));
            let _ = stream.set_write_timeout(Some(HEALTH_TIMEOUT));
            let req = format!(
                "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
                record.health_path, record.port
            );
            if let Err(err) = stream.write_all(req.as_bytes()) {
                return boxes::update_health(
                    conn,
                    slug,
                    false,
                    Some(&format!("write error: {err}")),
                );
            }
            let mut buf = [0u8; 256];
            match stream.read(&mut buf) {
                Ok(n) if n > 0 => {
                    let head = String::from_utf8_lossy(&buf[..n]);
                    let first = head.lines().next().unwrap_or("");
                    let code: Option<u16> =
                        first.split_whitespace().nth(1).and_then(|s| s.parse().ok());
                    let ok = code.is_some_and(|c| (200..400).contains(&c));
                    if ok {
                        boxes::update_health(conn, slug, true, None)
                    } else {
                        boxes::update_health(
                            conn,
                            slug,
                            false,
                            Some(&format!("unexpected HTTP status: {first}")),
                        )
                    }
                }
                Ok(_) => boxes::update_health(conn, slug, false, Some("empty HTTP response")),
                Err(err) => {
                    boxes::update_health(conn, slug, false, Some(&format!("read error: {err}")))
                }
            }
        }
        Err(err) => {
            boxes::update_health(conn, slug, false, Some(&format!("connect failed: {err}")))
        }
    }
}

/// Read bounded, secret-redacted recent logs for a Box.
pub fn read_box_logs(conn: &Connection, data_dir: &Path, slug: &str) -> Result<String> {
    let record = boxes::get_by_slug(conn, slug)?;
    if let Some(unit) = record.unit_name.as_deref()
        && has_systemd_user()
        && let Ok(out) = Command::new("journalctl")
            .args(["--user", "-u", unit, "-n", "120", "--no-pager"])
            .output()
        && out.status.success()
    {
        return Ok(clean(&String::from_utf8_lossy(&out.stdout)));
    }
    let path = log_path(data_dir, slug);
    let Ok(bytes) = fs::read(&path) else {
        return Ok(String::new());
    };
    let tail = if bytes.len() > MAX_LOG_BYTES {
        &bytes[bytes.len() - MAX_LOG_BYTES..]
    } else {
        &bytes[..]
    };
    Ok(clean(&String::from_utf8_lossy(tail)))
}

/// Send an in-place chat edit instruction to the Bot attached to a live Box.
pub fn send_box_edit(conn: &Connection, slug: &str, instruction: &str) -> Result<i64> {
    let record = boxes::get_by_slug(conn, slug)?;
    let trimmed = instruction.trim();
    if trimmed.is_empty() {
        return Err(BotsError::invalid("box edit instruction cannot be empty"));
    }
    let prompt = format!(
        "[Box edit: {name} (/box/{slug}/ · 127.0.0.1:{port} · dir: {workdir})]\n\
         {trimmed}\n\n\
         Apply this update in `{workdir}` and verify the live service responds cleanly on `{health}`.",
        name = record.name,
        slug = record.slug,
        port = record.port,
        workdir = record.workdir,
        health = record.health_path,
    );
    commands::send_message(conn, &record.bot_id, &prompt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::store::bots;
    use crate::store::boxes::NewBox;
    use crate::testutil::new_bot;

    #[test]
    fn renders_systemd_unit_and_runs_health_probe() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("bots.db")).unwrap();
        let bot = bots::create(&conn, &new_bot(dir.path())).unwrap();
        // Bind a real local HTTP server to verify health check end-to-end.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 256];
                let _ = stream.read(&mut req);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
        });

        let created = boxes::create(
            &conn,
            &NewBox {
                bot_id: bot.id,
                slug: "oncall-wiki".into(),
                name: "On-Call Wiki".into(),
                runtime: Some("process".into()),
                workdir: dir.path().display().to_string(),
                command: "echo ready".into(),
                port: Some(port),
                health_path: Some("/health".into()),
            },
        )
        .unwrap();
        let unit = render_systemd_unit(&created);
        assert!(unit.contains("Environment=HOST=127.0.0.1"));
        assert!(unit.contains(&format!("Environment=PORT={port}")));

        let probed = probe_box_health(&conn, "oncall-wiki").unwrap();
        assert_eq!(probed.last_health_ok, Some(true));
        let _ = handle.join();

        let seq = send_box_edit(&conn, "oncall-wiki", "Priya takes Wed and Thu on call.").unwrap();
        assert!(seq > 0);
    }
}
