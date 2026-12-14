use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::Path;

pub const MIGRATIONS: &[(&str, &str)] = &[
    (
        "0001_baseline",
        include_str!("../migrations/0001_baseline.sql"),
    ),
    (
        "0002_lifecycle",
        include_str!("../migrations/0002_lifecycle.sql"),
    ),
    (
        "0003_services",
        include_str!("../migrations/0003_services.sql"),
    ),
    (
        "0004_snapshots",
        include_str!("../migrations/0004_snapshots.sql"),
    ),
    (
        "0005_platform",
        include_str!("../migrations/0005_platform.sql"),
    ),
    (
        "0006_agent_tasks",
        include_str!("../migrations/0006_agent_tasks.sql"),
    ),
];

pub fn open(path: &Path) -> Result<Connection> {
    open_with(path, MIGRATIONS)
}

pub fn open_with(path: &Path, migrations: &[(&str, &str)]) -> Result<Connection> {
    let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    // Several processes may open a fresh database at once. SQLite can report
    // BUSY without consulting the busy handler (switching to WAL, upgrading a
    // read lock), so retry the whole idempotent setup for a bounded time.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let mut pause = 5u64;
    loop {
        let res = (|| -> Result<()> {
            conn.pragma_update(None, "journal_mode", "WAL")?;
            conn.pragma_update(None, "synchronous", "FULL")?;
            conn.pragma_update(None, "foreign_keys", "ON")?;
            migrate_with(&conn, migrations)
        })();
        match res {
            Ok(()) => return Ok(conn),
            Err(e) if is_busy(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(pause));
                pause = (pause * 2).min(200);
            }
            Err(e) => return Err(e),
        }
    }
}

/// True if an error is SQLite BUSY/LOCKED (another connection holds a lock).
pub fn is_busy(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        matches!(c.downcast_ref::<rusqlite::Error>(), Some(rusqlite::Error::SqliteFailure(f, _))
            if matches!(f.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked))
    })
}

/// Applies pending migrations; `PRAGMA user_version` is the applied count.
/// Each migration runs in its own transaction, so a crash leaves the schema
/// at a whole-migration boundary.
pub fn migrate(conn: &Connection) -> Result<()> {
    migrate_with(conn, MIGRATIONS)
}

/// Safe against concurrent first opens by several processes: each migration
/// takes the write lock (BEGIN IMMEDIATE) and re-reads the version under it.
pub fn migrate_with(conn: &Connection, migrations: &[(&str, &str)]) -> Result<()> {
    let mut applied: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if applied >= migrations.len() as i64 {
        return Ok(());
    }
    for (i, (name, sql)) in migrations.iter().enumerate() {
        if applied > i as i64 {
            continue;
        }
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let res = (|| -> Result<()> {
            let current: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
            if current > i as i64 {
                applied = current;
                return Ok(()); // another process got there first
            }
            conn.execute_batch(sql)
                .with_context(|| format!("migration {name}"))?;
            let next = (i + 1) as i64;
            conn.pragma_update(None, "user_version", next)?;
            applied = next;
            Ok(())
        })();
        match res {
            Ok(()) => conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
    }
    Ok(())
}

pub fn schema_version(conn: &Connection) -> Result<i64> {
    Ok(conn.pragma_query_value(None, "user_version", |r| r.get(0))?)
}

#[cfg(test)]
mod tests {
    #[test]
    fn concurrent_first_opens_migrate_once() {
        for round in 0..5 {
            let dir =
                std::env::temp_dir().join(format!("orbd-mig-{}-{round}", crate::util::nonce()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("h.db");
            let threads: Vec<_> = (0..6)
                .map(|_| {
                    let p = path.clone();
                    std::thread::spawn(move || {
                        super::open_with(&p, crate::host::HOST_MIGRATIONS)
                            .map(|_| ())
                            .map_err(|e| format!("{e:#}"))
                    })
                })
                .collect();
            for t in threads {
                t.join().unwrap().unwrap();
            }
            let c = super::open_with(&path, crate::host::HOST_MIGRATIONS).unwrap();
            assert_eq!(
                super::schema_version(&c).unwrap(),
                crate::host::HOST_MIGRATIONS.len() as i64
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
