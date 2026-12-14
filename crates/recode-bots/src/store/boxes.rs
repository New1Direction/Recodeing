//! Persistent Always-On Boxes (`bot_boxes` table).
//!
//! A Box is a long-lived internal app or service hosted directly on your Recodeing Cloud box
//! (e.g. an internal dashboard, wiki, CRM, or API), served at `/box/{slug}/` behind Tailscale
//! HTTPS and permanently linked to a Bot so you can chat edits in place.

use crate::db::now_ms;
use crate::error::{BotsError, Result};
use crate::store::clean;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::net::TcpListener;

const BOX_PORT_START: u16 = 18100;
const BOX_PORT_END: u16 = 18999;
const RESERVED_SLUGS: &[&str] = &[
    "api", "admin", "assets", "box", "boxes", "cloud", "health", "portal", "portals", "static",
    "status", "ws",
];

/// One persistent Box record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoxRecord {
    pub id: String,
    pub slug: String,
    pub bot_id: String,
    pub name: String,
    pub runtime: String,
    pub workdir: String,
    pub command: String,
    pub port: u16,
    pub health_path: String,
    pub state: String,
    pub pid: Option<i64>,
    pub unit_name: Option<String>,
    pub last_health_ok: Option<bool>,
    pub last_health_at_ms: Option<i64>,
    pub last_error: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Request to create a persistent Box.
#[derive(Debug, Clone, Deserialize)]
pub struct NewBox {
    pub bot_id: String,
    pub slug: String,
    pub name: String,
    pub runtime: Option<String>,
    pub workdir: String,
    pub command: String,
    pub port: Option<u16>,
    pub health_path: Option<String>,
}

/// Validate a Box URL slug (`[a-z0-9-]`, 2..=40 chars, non-reserved).
pub fn validate_slug(raw: &str) -> Result<String> {
    let slug = raw.trim().to_ascii_lowercase();
    if slug.len() < 2 || slug.len() > 40 {
        return Err(BotsError::invalid("box slug must be 2..=40 characters"));
    }
    if slug.starts_with('-')
        || slug.ends_with('-')
        || !slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(BotsError::invalid(
            "box slug must use lowercase letters, digits, and interior hyphens only",
        ));
    }
    if RESERVED_SLUGS.contains(&slug.as_str()) {
        return Err(BotsError::invalid(format!("box slug `{slug}` is reserved")));
    }
    Ok(slug)
}

fn validate_health_path(raw: Option<&str>) -> Result<String> {
    let path = raw.unwrap_or("/").trim();
    if path.is_empty() {
        return Ok("/".into());
    }
    if !path.starts_with('/') || path.len() > 256 || path.chars().any(char::is_control) {
        return Err(BotsError::invalid(
            "box health_path must start with `/` and contain no control characters",
        ));
    }
    Ok(path.to_owned())
}

fn validate_command(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 || trimmed.contains(['\0', '\n', '\r']) {
        return Err(BotsError::invalid(
            "box command must be a single line of 1..=1024 characters",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Allocate a free loopback port in `18100..=18999` not already assigned to another Box.
pub fn allocate_port(conn: &Connection, requested: Option<u16>) -> Result<u16> {
    let mut stmt = conn.prepare("SELECT port FROM bot_boxes")?;
    let used: HashSet<u16> = stmt
        .query_map([], |r| r.get::<_, i64>(0))?
        .filter_map(std::result::Result::ok)
        .filter_map(|p| u16::try_from(p).ok())
        .collect();
    if let Some(port) = requested {
        if port < 1024 {
            return Err(BotsError::invalid("box port must be 1024..=65535"));
        }
        if used.contains(&port) {
            return Err(BotsError::Conflict(format!(
                "port {port} is already assigned to another box"
            )));
        }
        return Ok(port);
    }
    for port in BOX_PORT_START..=BOX_PORT_END {
        if !used.contains(&port) && TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return Ok(port);
        }
    }
    Err(BotsError::Limit(
        "no free loopback ports left for boxes".into(),
    ))
}

fn read_row(row: &Row<'_>) -> rusqlite::Result<BoxRecord> {
    let port_i64: i64 = row.get(7)?;
    let health_int: Option<i64> = row.get(12)?;
    Ok(BoxRecord {
        id: row.get(0)?,
        slug: row.get(1)?,
        bot_id: row.get(2)?,
        name: row.get(3)?,
        runtime: row.get(4)?,
        workdir: row.get(5)?,
        command: row.get(6)?,
        port: u16::try_from(port_i64).unwrap_or(0),
        health_path: row.get(8)?,
        state: row.get(9)?,
        pid: row.get(10)?,
        unit_name: row.get(11)?,
        last_health_ok: health_int.map(|v| v != 0),
        last_health_at_ms: row.get(13)?,
        last_error: row.get(14)?,
        created_at_ms: row.get(15)?,
        updated_at_ms: row.get(16)?,
    })
}

/// Insert a new persistent Box in `stopped` state (ready to start).
pub fn create(conn: &Connection, req: &NewBox) -> Result<BoxRecord> {
    let slug = validate_slug(&req.slug)?;
    let name = clean(req.name.trim());
    if name.is_empty() || name.len() > 80 {
        return Err(BotsError::invalid("box name must be 1..=80 characters"));
    }
    let runtime = req.runtime.as_deref().unwrap_or("process").trim();
    if runtime != "process" && runtime != "docker" {
        return Err(BotsError::invalid(
            "box runtime must be `process` or `docker`",
        ));
    }
    let workdir = req.workdir.trim();
    if workdir.is_empty() || workdir.contains('\0') {
        return Err(BotsError::invalid("box workdir is required"));
    }
    let command = validate_command(&req.command)?;
    let health_path = validate_health_path(req.health_path.as_deref())?;
    let port = allocate_port(conn, req.port)?;
    let now = now_ms();
    let id = format!("box_{slug}_{:05}", (now as u64) % 100_000);
    conn.execute(
        "INSERT INTO bot_boxes (
            id, slug, bot_id, name, runtime, workdir, command, port, health_path, state,
            created_at_ms, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'stopped', ?10, ?10)",
        params![
            id,
            slug,
            req.bot_id,
            name,
            runtime,
            workdir,
            command,
            i64::from(port),
            health_path,
            now,
        ],
    )
    .map_err(|err| {
        if err.to_string().contains("UNIQUE") {
            BotsError::Conflict(format!("a box with slug `{slug}` already exists"))
        } else {
            BotsError::Db(err)
        }
    })?;
    get_by_slug(conn, &slug)
}

/// Fetch one Box by its URL slug.
pub fn get_by_slug(conn: &Connection, slug: &str) -> Result<BoxRecord> {
    conn.query_row(
        "SELECT id, slug, bot_id, name, runtime, workdir, command, port, health_path, state,
                pid, unit_name, last_health_ok, last_health_at_ms, last_error, created_at_ms, updated_at_ms
         FROM bot_boxes WHERE slug = ?1",
        [slug],
        read_row,
    )
    .optional()?
    .ok_or_else(|| BotsError::not_found("box", slug))
}

/// List all Boxes across all Bots (running first, then newest).
pub fn list_all(conn: &Connection) -> Result<Vec<BoxRecord>> {
    let mut stmt = conn.prepare(
        "SELECT id, slug, bot_id, name, runtime, workdir, command, port, health_path, state,
                pid, unit_name, last_health_ok, last_health_at_ms, last_error, created_at_ms, updated_at_ms
         FROM bot_boxes ORDER BY CASE state WHEN 'running' THEN 0 WHEN 'starting' THEN 1 ELSE 2 END, updated_at_ms DESC",
    )?;
    let rows = stmt
        .query_map([], read_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// List Boxes attached to one Bot.
pub fn list_for_bot(conn: &Connection, bot_id: &str) -> Result<Vec<BoxRecord>> {
    let mut stmt = conn.prepare(
        "SELECT id, slug, bot_id, name, runtime, workdir, command, port, health_path, state,
                pid, unit_name, last_health_ok, last_health_at_ms, last_error, created_at_ms, updated_at_ms
         FROM bot_boxes WHERE bot_id = ?1 ORDER BY updated_at_ms DESC",
    )?;
    let rows = stmt
        .query_map([bot_id], read_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Count currently running Boxes.
pub fn count_running(conn: &Connection) -> Result<i64> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM bot_boxes WHERE state = 'running'",
        [],
        |r| r.get(0),
    )?;
    Ok(count)
}

/// Update Box runtime state, PID, systemd unit name, and optional error.
pub fn update_runtime(
    conn: &Connection,
    slug: &str,
    state: &str,
    pid: Option<i64>,
    unit_name: Option<&str>,
    last_error: Option<&str>,
) -> Result<BoxRecord> {
    let cleaned_err = last_error.map(clean);
    let updated = conn.execute(
        "UPDATE bot_boxes
         SET state = ?1, pid = ?2, unit_name = ?3, last_error = ?4, updated_at_ms = ?5
         WHERE slug = ?6",
        params![state, pid, unit_name, cleaned_err, now_ms(), slug],
    )?;
    if updated == 0 {
        return Err(BotsError::not_found("box", slug));
    }
    get_by_slug(conn, slug)
}

/// Record the latest HTTP health probe result.
pub fn update_health(
    conn: &Connection,
    slug: &str,
    ok: bool,
    last_error: Option<&str>,
) -> Result<BoxRecord> {
    let now = now_ms();
    let cleaned_err = last_error.map(clean);
    let updated = conn.execute(
        "UPDATE bot_boxes
         SET last_health_ok = ?1, last_health_at_ms = ?2, last_error = ?3, updated_at_ms = ?2
         WHERE slug = ?4",
        params![i64::from(ok), now, cleaned_err, slug],
    )?;
    if updated == 0 {
        return Err(BotsError::not_found("box", slug));
    }
    get_by_slug(conn, slug)
}

/// Delete a Box row.
pub fn delete(conn: &Connection, slug: &str) -> Result<()> {
    let deleted = conn.execute("DELETE FROM bot_boxes WHERE slug = ?1", [slug])?;
    if deleted == 0 {
        return Err(BotsError::not_found("box", slug));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::store::bots;
    use crate::testutil::new_bot;

    #[test]
    fn slug_validation_and_box_crud() {
        assert_eq!(validate_slug("Team-Wiki").unwrap(), "team-wiki");
        assert!(validate_slug("api").is_err());
        assert!(validate_slug("-bad").is_err());
        assert!(validate_slug("a").is_err());
        assert!(validate_slug("bad/slug").is_err());

        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("bots.db")).unwrap();
        let bot = bots::create(&conn, &new_bot(dir.path())).unwrap();
        let created = create(
            &conn,
            &NewBox {
                bot_id: bot.id.clone(),
                slug: "team-wiki".into(),
                name: "Team Wiki".into(),
                runtime: Some("process".into()),
                workdir: dir.path().display().to_string(),
                command: "python3 -m http.server $PORT".into(),
                port: None,
                health_path: Some("/".into()),
            },
        )
        .unwrap();
        assert!((BOX_PORT_START..=BOX_PORT_END).contains(&created.port));
        assert_eq!(created.state, "stopped");
        let running =
            update_runtime(&conn, "team-wiki", "running", Some(12345), None, None).unwrap();
        assert_eq!(running.pid, Some(12345));
        assert_eq!(count_running(&conn).unwrap(), 1);
        let healthy = update_health(&conn, "team-wiki", true, None).unwrap();
        assert_eq!(healthy.last_health_ok, Some(true));
        delete(&conn, "team-wiki").unwrap();
        assert!(get_by_slug(&conn, "team-wiki").is_err());
    }
}
