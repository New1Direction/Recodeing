use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::Path;

pub const MIGRATIONS: &[(&str, &str)] = &[
    ("0001_baseline", include_str!("../migrations/0001_baseline.sql")),
    ("0002_lifecycle", include_str!("../migrations/0002_lifecycle.sql")),
    ("0003_services", include_str!("../migrations/0003_services.sql")),
    ("0004_snapshots", include_str!("../migrations/0004_snapshots.sql")),
];

pub fn open(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrate(&conn)?;
    Ok(conn)
}

/// Applies pending migrations; `PRAGMA user_version` is the applied count.
/// Each migration runs in its own transaction, so a crash leaves the schema
/// at a whole-migration boundary.
pub fn migrate(conn: &Connection) -> Result<()> {
    let applied: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    for (i, (name, sql)) in MIGRATIONS.iter().enumerate().skip(applied as usize) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(sql).with_context(|| format!("migration {name}"))?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

pub fn schema_version(conn: &Connection) -> Result<i64> {
    Ok(conn.pragma_query_value(None, "user_version", |r| r.get(0))?)
}
