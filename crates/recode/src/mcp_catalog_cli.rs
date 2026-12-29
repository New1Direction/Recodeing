//! `recode mcp presets`, `recode mcp add <preset>`, and `recode mcp remove <name>` CLI handlers.

use crate::optional::Feature;
use anyhow::{Context, Result, bail};
use recode_core::paths::Dirs;
use recode_ext::{mcp_catalog, settings};
use serde_json::{Value, json};
use std::io::Write;

pub(crate) fn presets_payload(dirs: &Dirs) -> Result<Value> {
    let user_settings = settings::load(dirs, None, None)
        .map(|s| s.merged_untrusted().clone())
        .unwrap_or_default();
    let secrets = mcp_catalog::load_mcp_secrets(&dirs.data);
    let rows: Vec<Value> = mcp_catalog::presets()
        .into_iter()
        .map(|p| {
            let entry = user_settings.mcp.servers.get(p.id);
            let secret_configured = p.secret_env.is_none_or(|key| {
                secrets.contains_key(key)
                    || std::env::var(key)
                        .ok()
                        .is_some_and(|v| !v.trim().is_empty())
            });
            json!({
                "id": p.id,
                "title": p.title,
                "category": p.category,
                "description": p.description,
                "setup_hint": entry.and_then(|s| mcp_catalog::setup_hint(p.id, Some(s))),
                "secret_env": p.secret_env,
                "secret_configured": secret_configured,
                "installed": entry.is_some(),
                "disabled": entry.is_some_and(|s| s.disabled),
            })
        })
        .collect();
    Ok(json!({ "presets": rows }))
}

pub(crate) fn run_presets(dirs: &Dirs, as_json: bool) -> Result<()> {
    let payload = presets_payload(dirs)?;
    let mut stdout = std::io::stdout().lock();
    if as_json {
        writeln!(
            stdout,
            "{}",
            crate::json_terminal_safe(&payload.to_string())
        )
        .context("could not write MCP presets")?;
        return stdout.flush().context("could not flush stdout");
    }
    writeln!(
        stdout,
        "1-Click MCP Integrations Catalog (`recode mcp add <id>`):"
    )?;
    if let Some(arr) = payload.get("presets").and_then(Value::as_array) {
        for row in arr {
            let id = row.get("id").and_then(Value::as_str).unwrap_or("");
            let title = row.get("title").and_then(Value::as_str).unwrap_or("");
            let installed = row
                .get("installed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let disabled = row
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let secret_env = row.get("secret_env").and_then(Value::as_str);
            let secret_ok = row
                .get("secret_configured")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let state = if !installed {
                "available"
            } else if disabled {
                "installed (disabled)"
            } else {
                "installed"
            };
            let auth = match (secret_env, secret_ok) {
                (None, _) => "no key needed".to_owned(),
                (Some(k), true) => format!("{k} ready"),
                (Some(k), false) => format!("needs --secret ({k})"),
            };
            let desc = row.get("description").and_then(Value::as_str).unwrap_or("");
            writeln!(stdout, "  {id:<12} {title:<30} [{state}; {auth}]")?;
            writeln!(stdout, "               {desc}")?;
            if let Some(hint) = row["setup_hint"].as_str() {
                writeln!(stdout, "               {hint}")?;
            }
        }
    }
    stdout.flush().context("could not flush stdout")
}

pub(crate) fn run_add(
    dirs: &Dirs,
    preset_id: &str,
    secret: Option<&str>,
    as_json: bool,
) -> Result<()> {
    let preset = match mcp_catalog::install_preset(dirs, preset_id, secret) {
        Ok(p) => p,
        Err(msg) => bail!("{msg}"),
    };
    let secret_ready = preset.secret_env.is_none_or(|key| {
        mcp_catalog::read_mcp_secret(&dirs.data, key).is_some()
            || std::env::var(key)
                .ok()
                .is_some_and(|v| !v.trim().is_empty())
    });
    let hint = mcp_catalog::setup_hint(preset.id, None);
    let mut stdout = std::io::stdout().lock();
    if as_json {
        let out = json!({
            "ok": true,
            "id": preset.id,
            "setup_hint": hint,
            "title": preset.title,
            "secret_env": preset.secret_env,
            "secret_configured": secret_ready,
        });
        writeln!(stdout, "{}", crate::json_terminal_safe(&out.to_string()))?;
    } else {
        writeln!(
            stdout,
            "Installed MCP integration `{}` ({}) into personal settings.",
            preset.id, preset.title
        )?;
        if let Some(hint) = hint {
            writeln!(stdout, "{hint}")?;
        }
        if let Some(env_key) = preset.secret_env
            && !secret_ready
        {
            writeln!(
                stdout,
                "Tip: store `{env_key}` in the 0600 lockbox via `recode mcp add {} --secret <TOKEN>`{}.",
                preset.id,
                Feature::Dashboard.advice(" or Studio → 1-Click Integrations", "")
            )?;
        }
    }
    stdout.flush().context("could not flush stdout")
}

pub(crate) fn run_remove(dirs: &Dirs, name: &str, as_json: bool) -> Result<()> {
    if let Err(msg) = mcp_catalog::remove_personal_server(dirs, name) {
        bail!("{msg}");
    }
    let mut stdout = std::io::stdout().lock();
    if as_json {
        let out = json!({ "ok": true, "removed": name });
        writeln!(stdout, "{}", crate::json_terminal_safe(&out.to_string()))?;
    } else {
        writeln!(
            stdout,
            "Removed MCP server `{name}` from personal settings."
        )?;
    }
    stdout.flush().context("could not flush stdout")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_presets_add_and_remove_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_string_lossy().into_owned();
        let dirs = Dirs::resolve(|k| (k == "RECODE_HOME").then(|| home.clone())).unwrap();

        let before = presets_payload(&dirs).unwrap();
        let list = before["presets"].as_array().unwrap();
        assert!(list.len() >= 8);

        mcp_catalog::install_preset(&dirs, "linear", Some("lin_api_test_123")).unwrap();
        let after = presets_payload(&dirs).unwrap();
        let linear = after["presets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "linear")
            .unwrap();
        assert_eq!(linear["installed"], true);
        assert_eq!(linear["secret_configured"], true);

        mcp_catalog::remove_personal_server(&dirs, "linear").unwrap();
        let final_state = presets_payload(&dirs).unwrap();
        let linear_after = final_state["presets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "linear")
            .unwrap();
        assert_eq!(linear_after["installed"], false);
    }
}
