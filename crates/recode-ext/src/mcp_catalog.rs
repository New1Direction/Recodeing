//! Curated 1-Click MCP Integrations Catalog and owner-only (`0600`) `mcp-secrets.json` lockbox.
//!
//! Lets users install, toggle, or remove verified MCP servers (GitHub, Playwright, PostgreSQL,
//! SQLite, Linear, Sentry, Stripe, Recode TUI) in 1 click without hand-editing JSON or putting
//! raw API tokens into `settings.json`.

use crate::fsutil::read_text;
use crate::settings;
use recode_core::config::McpServer;
use recode_core::paths::Dirs;
use serde::{Deserialize, Serialize};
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
    fs::create_dir_all(data_dir).map_err(|e| format!("cannot create data dir: {e}"))?;
    let mut map = load_mcp_secrets(data_dir);
    map.insert(key.to_owned(), trimmed.to_owned());
    let body = serde_json::to_vec_pretty(&map).map_err(|e| e.to_string())?;
    let path = data_dir.join(MCP_SECRETS_FILE);
    let tmp = data_dir.join(format!("{MCP_SECRETS_FILE}.tmp.{}", std::process::id()));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("cannot create lockbox file: {e}"))?;
        f.write_all(&body)
            .map_err(|e| format!("cannot write lockbox file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("cannot sync lockbox file: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp, &body).map_err(|e| format!("cannot write lockbox file: {e}"))?;
    }
    fs::rename(&tmp, &path).map_err(|e| format!("cannot commit lockbox file: {e}"))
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
    let loaded = settings::load(dirs, None, None).map_err(|e| e.to_string())?;
    let user_settings = loaded.merged_untrusted();
    if !user_settings.mcp.servers.contains_key(name) {
        return Err(format!(
            "MCP server `{name}` is not configured in personal settings"
        ));
    }
    let flag = serde_json::Value::Bool(disabled);
    settings::write_setting(
        &dirs.settings_file(),
        &["mcp", "servers", name, "disabled"],
        Some(&flag),
    )
    .map_err(|e| format!("cannot update settings.json: {e}"))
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
}
