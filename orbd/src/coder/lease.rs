//! The lease: fencing for the agent supervisor itself.

use crate::util::now_ms;
use crate::{procs, tasks};
use anyhow::{Result, bail};
use rusqlite::{Connection, params};
use std::fs::File;
use std::path::Path;

pub struct Lease {
    _lock: File,
    pub epoch: i64,
}

pub(super) fn acquire_lease(home: &Path, conn: &Connection) -> Result<Lease> {
    let Some(lock) = procs::try_flock(&home.join("agentd.lock"))? else {
        bail!("another agentd is running for {}", home.display());
    };
    let epoch = conn.query_row(
        "UPDATE agent_lease SET epoch = epoch + 1, owner_pid = ?1, heartbeat_at = ?2 WHERE id = 1 RETURNING epoch",
        params![std::process::id(), now_ms()],
        |r| r.get(0),
    )?;
    Ok(Lease { _lock: lock, epoch })
}

pub(super) fn check_lease(conn: &Connection, epoch: i64) -> Result<()> {
    let cur: i64 = conn.query_row("SELECT epoch FROM agent_lease WHERE id = 1", [], |r| {
        r.get(0)
    })?;
    if cur != epoch {
        return Err(tasks::FencedError(format!("agentd epoch {epoch} superseded by {cur}")).into());
    }
    Ok(())
}
