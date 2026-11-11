//! A small key-value table for other crates.
//!
//! For things a front end wants to remember between runs that are not settings a person edits:
//! the gain used last, the last take opened in a directory, a dismissed notice. Values are text;
//! the `_json` helpers store any serde value as JSON.
//!
//! # Limits
//!
//! - Not for secrets. Values are stored as plain text in the database file.
//! - Not for large values or hot paths: every write is its own transaction and its own `fsync`.
//! - There are no namespaces. Prefix keys with the crate that owns them, for example
//!   `tui.last_gain`.

use crate::error::StoreError;
use crate::store::{Result, Store};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// The longest key allowed, in bytes.
const MAX_KEY_BYTES: usize = 200;

fn check_key(key: &str) -> Result<()> {
    if key.is_empty() || key.len() > MAX_KEY_BYTES || key.chars().any(char::is_control) {
        return Err(StoreError::BadKey(key.to_string()));
    }
    Ok(())
}

impl Store {
    /// The value stored under `key`, or `None`.
    pub fn kv_get(&self, key: &str) -> Result<Option<String>> {
        check_key(key)?;
        self.read(|conn| {
            Ok(conn
                .query_row("SELECT value FROM kv WHERE key = ?1", [key], |row| {
                    row.get(0)
                })
                .optional()?)
        })
    }

    /// Store `value` under `key`, replacing what was there. A key is 1 to 200 bytes with no
    /// control characters; anything else fails with [`StoreError::BadKey`].
    pub fn kv_set(&self, key: &str, value: &str) -> Result<()> {
        check_key(key)?;
        let now = self.now_ms();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO kv (key, value, updated_ms) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value, \
                   updated_ms = excluded.updated_ms",
                params![key, value, now],
            )?;
            Ok(())
        })
    }

    /// Remove `key`. Returns whether there was a value.
    pub fn kv_delete(&self, key: &str) -> Result<bool> {
        check_key(key)?;
        self.write(|tx| Ok(tx.execute("DELETE FROM kv WHERE key = ?1", [key])? > 0))
    }

    /// Every key that starts with `prefix`, with its value, in key order.
    pub fn kv_list(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT key, value FROM kv WHERE substr(key, 1, length(?1)) = ?1 ORDER BY key",
            )?;
            let rows = statement
                .query_map([prefix], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    /// The value under `key`, read as JSON. `None` when the key is not set. A value that is not
    /// valid JSON for `T` fails with [`StoreError::Corrupt`] instead of being treated as missing.
    pub fn kv_get_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        self.kv_get(key)?
            .map(|text| {
                serde_json::from_str(&text).map_err(|error| {
                    StoreError::Corrupt(format!("the value stored under `{key}`: {error}"))
                })
            })
            .transpose()
    }

    /// Store `value` under `key` as JSON.
    pub fn kv_set_json<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        let text = serde_json::to_string(value).map_err(|error| {
            StoreError::Corrupt(format!(
                "the value for `{key}` could not be written: {error}"
            ))
        })?;
        self.kv_set(key, &text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::Gain;

    #[test]
    fn values_can_be_set_read_replaced_and_removed() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.kv_get("tui.last_gain").unwrap(), None);
        store.kv_set("tui.last_gain", "hot").unwrap();
        assert_eq!(
            store.kv_get("tui.last_gain").unwrap().as_deref(),
            Some("hot")
        );
        store.kv_set("tui.last_gain", "warm").unwrap();
        assert_eq!(
            store.kv_get("tui.last_gain").unwrap().as_deref(),
            Some("warm")
        );
        assert!(store.kv_delete("tui.last_gain").unwrap());
        assert!(!store.kv_delete("tui.last_gain").unwrap());
        assert_eq!(store.kv_get("tui.last_gain").unwrap(), None);
    }

    #[test]
    fn json_values_round_trip_and_bad_ones_are_not_hidden() {
        let store = Store::open_in_memory().unwrap();
        store
            .kv_set_json("tui.last_gain", &Gain::Overdrive)
            .unwrap();
        assert_eq!(
            store.kv_get("tui.last_gain").unwrap().as_deref(),
            Some("\"overdrive\"")
        );
        assert_eq!(
            store.kv_get_json::<Gain>("tui.last_gain").unwrap(),
            Some(Gain::Overdrive)
        );
        assert_eq!(store.kv_get_json::<Gain>("unset").unwrap(), None);

        store.kv_set("tui.last_gain", "loud").unwrap();
        let error = store.kv_get_json::<Gain>("tui.last_gain").unwrap_err();
        assert!(matches!(error, StoreError::Corrupt(_)), "{error:?}");
    }

    #[test]
    fn keys_are_listed_by_prefix() {
        let store = Store::open_in_memory().unwrap();
        store.kv_set("tui.b", "2").unwrap();
        store.kv_set("tui.a", "1").unwrap();
        store.kv_set("server.port", "8080").unwrap();
        assert_eq!(
            store.kv_list("tui.").unwrap(),
            vec![("tui.a".into(), "1".into()), ("tui.b".into(), "2".into())]
        );
        assert_eq!(store.kv_list("").unwrap().len(), 3);
        assert!(store.kv_list("nothing").unwrap().is_empty());
    }

    #[test]
    fn bad_keys_are_refused() {
        let store = Store::open_in_memory().unwrap();
        for key in ["", "line\nbreak", &"k".repeat(201)] {
            let error = store.kv_set(key, "x").unwrap_err();
            assert!(matches!(error, StoreError::BadKey(_)), "{key:?}");
            assert!(store.kv_get(key).is_err());
        }
    }
}
