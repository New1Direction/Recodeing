//! Curated 1-Click MCP Integrations Catalog and owner-only (`0600`) `mcp-secrets.json` lockbox.
//!
//! Lets users install, toggle, or remove verified MCP servers (GitHub, Playwright, PostgreSQL,
//! SQLite, Linear, Sentry, Stripe, Recode TUI) in 1 click without hand-editing JSON or putting
//! raw API tokens into `settings.json`.

use crate::fsutil::read_text;
use crate::settings;
use crate::state_file::{StateFile, StateFileError, Store};
use recode_core::config::McpServer;
use recode_core::paths::Dirs;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const MCP_SECRETS_FILE: &str = "mcp-secrets.json";
const MAX_MCP_SECRETS_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCatalogPreset {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    pub secret_env: Option<&'static str>,
    pub secret_hint: Option<&'static str>,
}

pub fn presets() -> Vec<McpCatalogPreset> {
    vec![
        McpCatalogPreset {
            id: "github",
            title: "GitHub",
            icon: "code",
            category: "Source & PRs",
            description: "Inspect repositories, issues, pull requests, files, and code search.",
            secret_env: Some("GITHUB_PERSONAL_ACCESS_TOKEN"),
            secret_hint: Some("ghp_... or github_pat_..."),
        },
        McpCatalogPreset {
            id: "playwright",
            title: "Playwright Browser",
            icon: "globe",
            category: "Browser & E2E",
            description: "Drive headless Chromium tabs, accessibility snapshots, forms, and E2E flows.",
            secret_env: None,
            secret_hint: None,
        },
        McpCatalogPreset {
            id: "postgres",
            title: "PostgreSQL",
            icon: "database",
            category: "Databases",
            description: "Inspect database schemas, tables, indexes, and run read-only SQL queries.",
            secret_env: Some("POSTGRES_URL"),
            secret_hint: Some("postgresql://user:pass@localhost:5432/dbname"),
        },
        McpCatalogPreset {
            id: "sqlite",
            title: "SQLite",
            icon: "database",
            category: "Databases",
            description: "Query and inspect local SQLite `.db` files (`./app.db` or `SQLITE_DB_PATH`).",
            secret_env: None,
            secret_hint: None,
        },
        McpCatalogPreset {
            id: "linear",
            title: "Linear",
            icon: "layers",
            category: "Issues & Roadmap",
            description: "Read and update Linear issues, projects, cycles, and team backlogs.",
            secret_env: Some("LINEAR_API_KEY"),
            secret_hint: Some("lin_api_..."),
        },
        McpCatalogPreset {
            id: "sentry",
            title: "Sentry",
            icon: "alert",
            category: "Observability",
            description: "Pull production stack traces, crash groups, and release regressions.",
            secret_env: Some("SENTRY_AUTH_TOKEN"),
            secret_hint: Some("sntrys_..."),
        },
        McpCatalogPreset {
            id: "stripe",
            title: "Stripe",
            icon: "key",
            category: "Payments & SaaS",
            description: "Inspect Stripe products, prices, customers, subscriptions, and webhooks.",
            secret_env: Some("STRIPE_SECRET_KEY"),
            secret_hint: Some("sk_test_..."),
        },
        McpCatalogPreset {
            id: "recode-tui",
            title: "Recodeing TUI & QA Checklist",
            icon: "terminal",
            category: "Built-In",
            description: "Headless Recodeing terminal grid & Markdown QA checklist MCP server.",
            secret_env: None,
            secret_hint: None,
        },
    ]
}

pub fn find_preset(id: &str) -> Option<McpCatalogPreset> {
    let clean = id.trim().to_ascii_lowercase();
    presets().into_iter().find(|p| p.id == clean)
}

pub fn build_preset_server(id: &str) -> Option<McpServer> {
    let clean = id.trim().to_ascii_lowercase();
    let mut env = BTreeMap::new();
    let server = match clean.as_str() {
        "github" => {
            env.insert(
                "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
                "${GITHUB_PERSONAL_ACCESS_TOKEN}".into(),
            );
            McpServer {
                command: Some("npx".into()),
                args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
                env,
                ..McpServer::default()
            }
        }
        "playwright" => McpServer {
            command: Some("npx".into()),
            args: vec!["-y".into(), "@playwright/mcp@latest".into()],
            ..McpServer::default()
        },
        "postgres" => McpServer {
            command: Some("npx".into()),
            args: vec![
                "-y".into(),
                "@modelcontextprotocol/server-postgres".into(),
                "${POSTGRES_URL}".into(),
            ],
            ..McpServer::default()
        },
        "sqlite" => McpServer {
            command: Some("uvx".into()),
            args: vec![
                "mcp-server-sqlite".into(),
                "--db-path".into(),
                "${SQLITE_DB_PATH:-./app.db}".into(),
            ],
            ..McpServer::default()
        },
        "linear" => {
            env.insert("LINEAR_API_KEY".into(), "${LINEAR_API_KEY}".into());
            McpServer {
                command: Some("npx".into()),
                args: vec![
                    "-y".into(),
                    "mcp-remote".into(),
                    "https://mcp.linear.app/sse".into(),
                ],
                env,
                ..McpServer::default()
            }
        }
        "sentry" => {
            env.insert("SENTRY_AUTH_TOKEN".into(), "${SENTRY_AUTH_TOKEN}".into());
            McpServer {
                command: Some("npx".into()),
                args: vec!["-y".into(), "@sentry/mcp-server@latest".into()],
                env,
                ..McpServer::default()
            }
        }
        "stripe" => {
            env.insert("STRIPE_SECRET_KEY".into(), "${STRIPE_SECRET_KEY}".into());
            McpServer {
                command: Some("npx".into()),
                args: vec!["-y".into(), "@stripe/mcp".into(), "--tools=all".into()],
                env,
                ..McpServer::default()
            }
        }
        "recode-tui" => McpServer {
            command: Some("recode".into()),
            args: vec!["mcp".into(), "serve".into()],
            ..McpServer::default()
        },
        _ => return None,
    };
    Some(server)
}

fn valid_env_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

pub fn valid_server_name(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 64
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn lockbox_file(data_dir: &Path) -> StateFile {
    StateFile::private(data_dir.join(MCP_SECRETS_FILE))
}

pub fn store(data_dir: &Path) -> Store {
    Store::of::<BTreeMap<String, String>>("the saved keys of MCP servers", lockbox_file(data_dir))
}

pub fn load_mcp_secrets(data_dir: &Path) -> BTreeMap<String, String> {
    let path = data_dir.join(MCP_SECRETS_FILE);
    let Ok(file) = read_text(&path, MAX_MCP_SECRETS_BYTES) else {
        return BTreeMap::new();
    };
    if file.truncated {
        return BTreeMap::new();
    }
    serde_json::from_str::<BTreeMap<String, String>>(&file.text)
        .unwrap_or_default()
        .into_iter()
        .filter(|(k, v)| valid_env_key(k) && !v.trim().is_empty())
        .map(|(k, v)| (k, v.trim().to_owned()))
        .collect()
}

pub fn read_mcp_secret(data_dir: &Path, key: &str) -> Option<String> {
    if !valid_env_key(key) {
        return None;
    }
    load_mcp_secrets(data_dir).remove(key)
}

pub fn save_mcp_secret(data_dir: &Path, key: &str, value: &str) -> Result<(), String> {
    if !valid_env_key(key) {
        return Err(format!("invalid secret key `{key}`"));
    }
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 8192 {
        return Err("secret value must be non-empty and at most 8 KiB".into());
    }
    let path = data_dir.join(MCP_SECRETS_FILE);
    if fs::metadata(&path).is_ok_and(|file| file.len() > MAX_MCP_SECRETS_BYTES) {
        return Err(format!("`{MCP_SECRETS_FILE}` exceeds its size limit"));
    }
    lockbox_file(data_dir)
        .update(|lockbox: &mut BTreeMap<String, String>| {
            lockbox.insert(key.to_owned(), trimmed.to_owned());
            Ok::<(), StateFileError>(())
        })
        .map_err(|error| error.to_string())
}

pub fn install_preset(
    dirs: &Dirs,
    preset_id: &str,
    secret_value: Option<&str>,
) -> Result<McpCatalogPreset, String> {
    let preset =
        find_preset(preset_id).ok_or_else(|| format!("unknown MCP preset `{preset_id}`"))?;
    let server =
        build_preset_server(preset.id).ok_or_else(|| format!("cannot build `{}`", preset.id))?;
    if let (Some(env_key), Some(val)) = (preset.secret_env, secret_value)
        && !val.trim().is_empty()
    {
        save_mcp_secret(&dirs.data, env_key, val)?;
    }
    let val = serde_json::to_value(&server).map_err(|e| e.to_string())?;
    settings::write_setting(
        &dirs.settings_file(),
        &["mcp", "servers", preset.id],
        Some(&val),
    )
    .map_err(|e| format!("cannot update settings.json: {e}"))?;
    Ok(preset)
}

pub fn set_server_disabled(dirs: &Dirs, name: &str, disabled: bool) -> Result<(), String> {
    if !valid_server_name(name) {
        return Err(format!("invalid MCP server name `{name}`"));
    }
    let is_known = Cell::new(false);
    settings::change_settings(&dirs.settings_file(), |held| {
        is_known.set(held["mcp"]["servers"][name].is_object());
        let flag = (
            vec!["mcp", "servers", name, "disabled"],
            Some(json!(disabled)),
        );
        if is_known.get() { vec![flag] } else { vec![] }
    })
    .map_err(|e| format!("cannot update settings.json: {e}"))?;
    if is_known.get() {
        return Ok(());
    }
    Err(format!(
        "MCP server `{name}` is not configured in personal settings"
    ))
}

pub fn remove_personal_server(dirs: &Dirs, name: &str) -> Result<(), String> {
    if !valid_server_name(name) {
        return Err(format!("invalid MCP server name `{name}`"));
    }
    settings::write_setting(&dirs.settings_file(), &["mcp", "servers", name], None)
        .map_err(|e| format!("cannot update settings.json: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_lockbox_is_not_replaced_by_the_one_new_secret() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MCP_SECRETS_FILE);
        let edited = "{\"POSTGRES_URL\": \"postgresql://u:p@localhost/db\",}";
        fs::write(&path, edited).unwrap();
        let error = save_mcp_secret(dir.path(), "LINEAR_API_KEY", "lin_api_1234").unwrap_err();
        assert!(!error.contains("postgresql"), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
    }

    #[test]
    fn install_toggle_and_remove_preset_store_secret_in_lockbox_not_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_string_lossy().into_owned();
        let dirs = Dirs::resolve(|k| (k == "RECODE_HOME").then(|| root.clone())).unwrap();

        let installed = install_preset(&dirs, "github", Some("ghp_super_secret_token")).unwrap();
        assert_eq!(installed.id, "github");

        let raw_settings = fs::read_to_string(dirs.settings_file()).unwrap();
        assert!(!raw_settings.contains("ghp_super_secret_token"));
        assert!(raw_settings.contains("${GITHUB_PERSONAL_ACCESS_TOKEN}"));
        assert_eq!(
            read_mcp_secret(&dirs.data, "GITHUB_PERSONAL_ACCESS_TOKEN").as_deref(),
            Some("ghp_super_secret_token")
        );

        set_server_disabled(&dirs, "github", true).unwrap();
        let loaded = settings::load(&dirs, None, None)
            .unwrap()
            .merged_untrusted()
            .clone();
        assert!(loaded.mcp.servers["github"].disabled);

        remove_personal_server(&dirs, "github").unwrap();
        let after = settings::load(&dirs, None, None)
            .unwrap()
            .merged_untrusted()
            .clone();
        assert!(!after.mcp.servers.contains_key("github"));
    }

    /// Another process has the settings when the server is to be switched off, and removes it first.
    #[cfg(unix)]
    #[test]
    fn a_server_that_is_removed_meanwhile_does_not_come_back_when_it_is_switched_off() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().to_string_lossy().into_owned();
        let dirs = Dirs::resolve(|k| (k == "RECODE_HOME").then(|| root.clone())).unwrap();
        let file = dirs.settings_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, r#"{"mcp":{"servers":{"files":{"command":"x"}}}}"#).unwrap();
        let other = std::fs::File::open(file.parent().unwrap()).unwrap();
        other.lock().unwrap();
        std::thread::scope(|threads| {
            let switched = threads.spawn(|| set_server_disabled(&dirs, "files", true));
            // Until it waits for the other process, which nothing tells.
            std::thread::sleep(std::time::Duration::from_millis(300));
            std::fs::write(&file, r#"{"mcp":{"servers":{}}}"#).unwrap();
            other.unlock().unwrap();
            assert!(switched.join().unwrap().is_err());
        });
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, r#"{"mcp":{"servers":{}}}"#);
    }
}
