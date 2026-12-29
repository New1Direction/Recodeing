//! Per-plugin isolated SQLite WAL storage (key-value + JSON document collections).
//!
//! Each plugin with an approved `storage` capability receives its own private database file at
//! `<data_dir>/plugins/stores/<plugin_id>.db`. Strict bounds prevent runaway disk or memory growth.

use crate::now_ms;
use crate::plugin::{PluginError, PluginRegistry};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

const MAX_VALUE_BYTES: usize = 64 * 1024;
const MAX_KV_KEYS: i64 = 1_000;
const MAX_COLLECTIONS: i64 = 64;
const MAX_DOCS_PER_COLLECTION: i64 = 2_000;

/// One document stored in a plugin collection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginDoc {
    pub id: String,
    pub collection: String,
    pub data: Value,
    pub created_ms: i64,
    pub updated_ms: i64,
}

/// Summary statistics for a plugin's SQLite store.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginStoreStats {
    pub kv_count: i64,
    pub collection_count: i64,
    pub doc_count: i64,
}

/// Isolated WAL SQLite database for one plugin.
pub struct PluginStore {
    conn: Connection,
}

impl PluginStore {
    /// Opens (creating schema if needed) the isolated SQLite store for `plugin_id`.
    pub fn open(registry: &PluginRegistry, plugin_id: &str) -> Result<Self, PluginError> {
        let path = registry.store_path(plugin_id)?;
        Self::open_path(&path)
    }

    /// Opens a plugin SQLite store at an explicit path.
    pub fn open_path(path: &Path) -> Result<Self, PluginError> {
        let conn = Connection::open(path).map_err(|e| PluginError::Store(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| PluginError::Store(e.to_string()))?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|e| PluginError::Store(e.to_string()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| PluginError::Store(e.to_string()))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS kv (
                 k TEXT PRIMARY KEY,
                 v_json TEXT NOT NULL,
                 updated_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS docs (
                 collection TEXT NOT NULL,
                 id TEXT NOT NULL,
                 body_json TEXT NOT NULL,
                 created_ms INTEGER NOT NULL,
                 updated_ms INTEGER NOT NULL,
                 PRIMARY KEY (collection, id)
             );
             CREATE INDEX IF NOT EXISTS idx_docs_collection_updated
                 ON docs(collection, updated_ms DESC);",
        )
        .map_err(|e| PluginError::Store(e.to_string()))?;
        Ok(Self { conn })
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<Value>, PluginError> {
        validate_ident(key, "key")?;
        let raw: Option<String> = self
            .conn
            .query_row("SELECT v_json FROM kv WHERE k = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| PluginError::Store(e.to_string()))?;
        match raw {
            Some(text) => Ok(Some(serde_json::from_str(&text)?)),
            None => Ok(None),
        }
    }

    pub fn kv_set(&self, key: &str, value: &Value) -> Result<(), PluginError> {
        validate_ident(key, "key")?;
        let encoded = serde_json::to_string(value)?;
        if encoded.len() > MAX_VALUE_BYTES {
            return Err(PluginError::Limit(format!(
                "kv value exceeds {MAX_VALUE_BYTES} bytes"
            )));
        }
        let exists: bool = self
            .conn
            .query_row("SELECT 1 FROM kv WHERE k = ?1", params![key], |_| Ok(true))
            .optional()
            .map_err(|e| PluginError::Store(e.to_string()))?
            .unwrap_or(false);
        if !exists {
            let count: i64 = self
                .conn
                .query_row("SELECT COUNT(*) FROM kv", [], |r| r.get(0))
                .map_err(|e| PluginError::Store(e.to_string()))?;
            if count >= MAX_KV_KEYS {
                return Err(PluginError::Limit(format!(
                    "plugin kv store reached {MAX_KV_KEYS} keys"
                )));
            }
        }
        self.conn
            .execute(
                "INSERT INTO kv (k, v_json, updated_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT(k) DO UPDATE SET v_json = excluded.v_json, updated_ms = excluded.updated_ms",
                params![key, encoded, now_ms()],
            )
            .map_err(|e| PluginError::Store(e.to_string()))?;
        Ok(())
    }

    pub fn kv_delete(&self, key: &str) -> Result<bool, PluginError> {
        validate_ident(key, "key")?;
        let rows = self
            .conn
            .execute("DELETE FROM kv WHERE k = ?1", params![key])
            .map_err(|e| PluginError::Store(e.to_string()))?;
        Ok(rows > 0)
    }

    pub fn kv_list(&self) -> Result<Vec<(String, Value, i64)>, PluginError> {
        let mut stmt = self
            .conn
            .prepare("SELECT k, v_json, updated_ms FROM kv ORDER BY k ASC")
            .map_err(|e| PluginError::Store(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| PluginError::Store(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            let (k, text, updated_ms) = row.map_err(|e| PluginError::Store(e.to_string()))?;
            let val: Value = serde_json::from_str(&text)?;
            out.push((k, val, updated_ms));
        }
        Ok(out)
    }

    pub fn doc_list(&self, collection: &str, limit: usize) -> Result<Vec<PluginDoc>, PluginError> {
        validate_ident(collection, "collection")?;
        let cap = i64::try_from(limit.clamp(1, 500)).unwrap_or(500);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, body_json, created_ms, updated_ms
                 FROM docs WHERE collection = ?1
                 ORDER BY updated_ms DESC LIMIT ?2",
            )
            .map_err(|e| PluginError::Store(e.to_string()))?;
        let rows = stmt
            .query_map(params![collection, cap], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .map_err(|e| PluginError::Store(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            let (id, text, created_ms, updated_ms) =
                row.map_err(|e| PluginError::Store(e.to_string()))?;
            out.push(PluginDoc {
                id,
                collection: collection.to_owned(),
                data: serde_json::from_str(&text)?,
                created_ms,
                updated_ms,
            });
        }
        Ok(out)
    }

    pub fn doc_get(&self, collection: &str, id: &str) -> Result<Option<PluginDoc>, PluginError> {
        validate_ident(collection, "collection")?;
        validate_ident(id, "doc id")?;
        let row: Option<(String, i64, i64)> = self
            .conn
            .query_row(
                "SELECT body_json, created_ms, updated_ms FROM docs WHERE collection = ?1 AND id = ?2",
                params![collection, id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| PluginError::Store(e.to_string()))?;
        match row {
            Some((text, created_ms, updated_ms)) => Ok(Some(PluginDoc {
                id: id.to_owned(),
                collection: collection.to_owned(),
                data: serde_json::from_str(&text)?,
                created_ms,
                updated_ms,
            })),
            None => Ok(None),
        }
    }

    pub fn doc_upsert(
        &self,
        collection: &str,
        id: Option<&str>,
        data: &Value,
    ) -> Result<PluginDoc, PluginError> {
        validate_ident(collection, "collection")?;
        let doc_id = match id {
            Some(s) if !s.trim().is_empty() => {
                validate_ident(s, "doc id")?;
                s.to_owned()
            }
            _ => {
                let mut nonce = [0u8; 8];
                let _ = getrandom::fill(&mut nonce);
                format!("doc_{}", hex::encode(nonce))
            }
        };
        let encoded = serde_json::to_string(data)?;
        if encoded.len() > MAX_VALUE_BYTES {
            return Err(PluginError::Limit(format!(
                "document exceeds {MAX_VALUE_BYTES} bytes"
            )));
        }
        let existing_created: Option<i64> = self
            .conn
            .query_row(
                "SELECT created_ms FROM docs WHERE collection = ?1 AND id = ?2",
                params![collection, &doc_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| PluginError::Store(e.to_string()))?;
        if existing_created.is_none() {
            let col_count: i64 = self
                .conn
                .query_row("SELECT COUNT(DISTINCT collection) FROM docs", [], |r| {
                    r.get(0)
                })
                .map_err(|e| PluginError::Store(e.to_string()))?;
            let in_col: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM docs WHERE collection = ?1",
                    params![collection],
                    |r| r.get(0),
                )
                .map_err(|e| PluginError::Store(e.to_string()))?;
            if in_col == 0 && col_count >= MAX_COLLECTIONS {
                return Err(PluginError::Limit(format!(
                    "plugin store reached {MAX_COLLECTIONS} collections"
                )));
            }
            if in_col >= MAX_DOCS_PER_COLLECTION {
                return Err(PluginError::Limit(format!(
                    "collection `{collection}` reached {MAX_DOCS_PER_COLLECTION} documents"
                )));
            }
        }
        let now = now_ms();
        let created_ms = existing_created.unwrap_or(now);
        self.conn
            .execute(
                "INSERT INTO docs (collection, id, body_json, created_ms, updated_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(collection, id) DO UPDATE
                 SET body_json = excluded.body_json, updated_ms = excluded.updated_ms",
                params![collection, &doc_id, encoded, created_ms, now],
            )
            .map_err(|e| PluginError::Store(e.to_string()))?;
        Ok(PluginDoc {
            id: doc_id,
            collection: collection.to_owned(),
            data: data.clone(),
            created_ms,
            updated_ms: now,
        })
    }

    pub fn doc_delete(&self, collection: &str, id: &str) -> Result<bool, PluginError> {
        validate_ident(collection, "collection")?;
        validate_ident(id, "doc id")?;
        let rows = self
            .conn
            .execute(
                "DELETE FROM docs WHERE collection = ?1 AND id = ?2",
                params![collection, id],
            )
            .map_err(|e| PluginError::Store(e.to_string()))?;
        Ok(rows > 0)
    }

    pub fn stats(&self) -> Result<PluginStoreStats, PluginError> {
        let kv_count = self
            .conn
            .query_row("SELECT COUNT(*) FROM kv", [], |r| r.get(0))
            .map_err(|e| PluginError::Store(e.to_string()))?;
        let collection_count = self
            .conn
            .query_row("SELECT COUNT(DISTINCT collection) FROM docs", [], |r| {
                r.get(0)
            })
            .map_err(|e| PluginError::Store(e.to_string()))?;
        let doc_count = self
            .conn
            .query_row("SELECT COUNT(*) FROM docs", [], |r| r.get(0))
            .map_err(|e| PluginError::Store(e.to_string()))?;
        Ok(PluginStoreStats {
            kv_count,
            collection_count,
            doc_count,
        })
    }
}

fn validate_ident(raw: &str, kind: &str) -> Result<(), PluginError> {
    let ok = !raw.is_empty()
        && raw.len() <= 80
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'));
    if !ok {
        return Err(PluginError::InvalidManifest(format!(
            "invalid {kind} `{raw}`"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kv_and_collection_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PluginStore::open_path(&tmp.path().join("test.db")).unwrap();

        assert_eq!(store.kv_get("theme").unwrap(), None);
        store.kv_set("theme", &json!({"mode": "dark"})).unwrap();
        assert_eq!(
            store.kv_get("theme").unwrap(),
            Some(json!({"mode": "dark"}))
        );
        assert_eq!(store.kv_list().unwrap().len(), 1);

        let inserted = store
            .doc_upsert(
                "tasks",
                None,
                &json!({"title": "Ship Pillar 1", "done": false}),
            )
            .unwrap();
        let updated = store
            .doc_upsert(
                "tasks",
                Some(&inserted.id),
                &json!({"title": "Ship Pillar 1", "done": true}),
            )
            .unwrap();
        assert_eq!(updated.id, inserted.id);
        assert_eq!(updated.created_ms, inserted.created_ms);
        assert_eq!(updated.data["done"], true);

        let listed = store.doc_list("tasks", 50).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            store.stats().unwrap(),
            PluginStoreStats {
                kv_count: 1,
                collection_count: 1,
                doc_count: 1,
            }
        );

        assert!(store.doc_delete("tasks", &inserted.id).unwrap());
        assert!(store.kv_delete("theme").unwrap());
        assert_eq!(store.stats().unwrap().doc_count, 0);
    }
}
