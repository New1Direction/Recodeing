//! Persistent Live Portals (`bot_portals` table).
//!
//! Each portal maps an authenticated `/portal/{id}/*` subpath on Recodeing Cloud to a validated
//! local/container dev-server port (`127.0.0.1`, `::1`, or Docker bridge `172.16.0.0/12`), so a
//! phone over Tailscale can preview work in progress and tap elements to send feedback straight
//! back into the owning Bot thread.

use crate::db::now_ms;
use crate::error::{BotsError, Result};
use crate::store::clean;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// One registered Live Portal.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Portal {
    pub id: String,
    pub bot_id: String,
    pub task_id: Option<String>,
    pub name: String,
    pub target_host: String,
    pub target_port: u16,
    pub state: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Request to register a new Live Portal.
#[derive(Debug, Clone, Deserialize)]
pub struct NewPortal {
    pub bot_id: String,
    pub task_id: Option<String>,
    pub name: String,
    pub target_host: Option<String>,
    pub target_port: u16,
}

/// Validate portal target host & port strictly to prevent SSRF to internet or cloud metadata.
pub fn validate_target(raw_host: Option<&str>, port: u16) -> Result<(String, u16)> {
    if port < 1024 {
        return Err(BotsError::invalid(
            "portal target_port must be an unprivileged port (1024..=65535)",
        ));
    }
    let host = raw_host.unwrap_or("127.0.0.1").trim();
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return Ok(("127.0.0.1".into(), port));
    }
    let ip: IpAddr = host.parse().map_err(|_| {
        BotsError::invalid("portal target_host must be 127.0.0.1, ::1, localhost, or a local Docker bridge IP (172.16.0.0/12)")
    })?;
    let allowed = match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback() || (v4.octets()[0] == 172 && (16..=31).contains(&v4.octets()[1]))
        }
        IpAddr::V6(v6) => v6.is_loopback(),
    };
    if !allowed {
        return Err(BotsError::Denied(format!(
            "portal target host `{host}` is not a loopback or local Docker bridge address"
        )));
    }
    Ok((ip.to_string(), port))
}

fn validate_name(raw: &str) -> Result<String> {
    let trimmed = clean(raw.trim());
    if trimmed.is_empty() || trimmed.len() > 80 {
        return Err(BotsError::invalid("portal name must be 1..=80 characters"));
    }
    Ok(trimmed)
}

fn make_portal_id(name: &str, port: u16, now: i64) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let compact: String = slug
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let prefix = if compact.is_empty() {
        "app"
    } else if compact.len() > 20 {
        &compact[..20]
    } else {
        compact.as_str()
    };
    let suffix = (now as u64) % 100_000;
    format!("p-{prefix}-{port}-{suffix:05}")
}

fn read_row(row: &Row<'_>) -> rusqlite::Result<Portal> {
    let port_i64: i64 = row.get(5)?;
    let target_port = u16::try_from(port_i64).unwrap_or(0);
    Ok(Portal {
        id: row.get(0)?,
        bot_id: row.get(1)?,
        task_id: row.get(2)?,
        name: row.get(3)?,
        target_host: row.get(4)?,
        target_port,
        state: row.get(6)?,
        created_at_ms: row.get(7)?,
        updated_at_ms: row.get(8)?,
    })
}

/// Register a new active Live Portal for a Bot.
pub fn create(conn: &Connection, req: &NewPortal) -> Result<Portal> {
    let name = validate_name(&req.name)?;
    let (target_host, target_port) = validate_target(req.target_host.as_deref(), req.target_port)?;
    let now = now_ms();
    let id = make_portal_id(&name, target_port, now);
    conn.execute(
        "INSERT INTO bot_portals (id, bot_id, task_id, name, target_host, target_port, state, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7, ?7)",
        params![
            id,
            req.bot_id,
            req.task_id,
            name,
            target_host,
            i64::from(target_port),
            now,
        ],
    )?;
    get(conn, &id)
}

/// Fetch one portal by ID.
pub fn get(conn: &Connection, id: &str) -> Result<Portal> {
    conn.query_row(
        "SELECT id, bot_id, task_id, name, target_host, target_port, state, created_at_ms, updated_at_ms
         FROM bot_portals WHERE id = ?1",
        [id],
        read_row,
    )
    .optional()?
    .ok_or_else(|| BotsError::not_found("portal", id))
}

/// List portals belonging to one Bot (newest first).
pub fn list_for_bot(conn: &Connection, bot_id: &str) -> Result<Vec<Portal>> {
    let mut stmt = conn.prepare(
        "SELECT id, bot_id, task_id, name, target_host, target_port, state, created_at_ms, updated_at_ms
         FROM bot_portals WHERE bot_id = ?1 ORDER BY updated_at_ms DESC",
    )?;
    let rows = stmt
        .query_map([bot_id], read_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// List all active portals across all Bots (newest first).
pub fn list_active(conn: &Connection) -> Result<Vec<Portal>> {
    let mut stmt = conn.prepare(
        "SELECT id, bot_id, task_id, name, target_host, target_port, state, created_at_ms, updated_at_ms
         FROM bot_portals WHERE state = 'active' ORDER BY updated_at_ms DESC",
    )?;
    let rows = stmt
        .query_map([], read_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Count active portals across all Bots.
pub fn count_active(conn: &Connection) -> Result<i64> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM bot_portals WHERE state = 'active'",
        [],
        |r| r.get(0),
    )?;
    Ok(count)
}

/// Set portal state (`active` or `stopped`).
pub fn set_state(conn: &Connection, id: &str, state: &str) -> Result<Portal> {
    if state != "active" && state != "stopped" {
        return Err(BotsError::invalid("portal state must be active or stopped"));
    }
    let updated = conn.execute(
        "UPDATE bot_portals SET state = ?1, updated_at_ms = ?2 WHERE id = ?3",
        params![state, now_ms(), id],
    )?;
    if updated == 0 {
        return Err(BotsError::not_found("portal", id));
    }
    get(conn, id)
}

/// Delete a portal record.
pub fn delete(conn: &Connection, id: &str) -> Result<()> {
    let deleted = conn.execute("DELETE FROM bot_portals WHERE id = ?1", [id])?;
    if deleted == 0 {
        return Err(BotsError::not_found("portal", id));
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
    fn validates_loopback_and_docker_bridge_and_blocks_ssrf() {
        assert_eq!(
            validate_target(None, 3000).unwrap(),
            ("127.0.0.1".into(), 3000)
        );
        assert_eq!(
            validate_target(Some("localhost"), 5173).unwrap(),
            ("127.0.0.1".into(), 5173)
        );
        assert_eq!(
            validate_target(Some("172.18.0.4"), 8080).unwrap(),
            ("172.18.0.4".into(), 8080)
        );
        // Reject privileged ports, metadata IP, and public hosts.
        assert!(validate_target(Some("127.0.0.1"), 22).is_err());
        assert!(validate_target(Some("169.254.169.254"), 8080).is_err());
        assert!(validate_target(Some("8.8.8.8"), 8080).is_err());
        assert!(validate_target(Some("evil.example"), 8080).is_err());
    }

    #[test]
    fn portal_crud_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("bots.db")).unwrap();
        let bot = bots::create(&conn, &new_bot(dir.path())).unwrap();
        let portal = create(
            &conn,
            &NewPortal {
                bot_id: bot.id.clone(),
                task_id: None,
                name: "Checkout Preview".into(),
                target_host: None,
                target_port: 4173,
            },
        )
        .unwrap();
        assert_eq!(portal.state, "active");
        assert_eq!(portal.target_port, 4173);
        assert_eq!(count_active(&conn).unwrap(), 1);

        let stopped = set_state(&conn, &portal.id, "stopped").unwrap();
        assert_eq!(stopped.state, "stopped");
        assert_eq!(count_active(&conn).unwrap(), 0);
        delete(&conn, &portal.id).unwrap();
        assert!(get(&conn, &portal.id).is_err());
    }
}
