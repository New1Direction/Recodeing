//! Read-only MCP configuration inspection. This does not start or contact servers.

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_core::Coded;
use recode_core::paths::{Dirs, find_project_root};
use recode_ext::settings::{self, LoadedSettings, SettingsSource};
use recode_mcp::{Hub, HubOptions};
use serde_json::json;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

pub(super) const MAX_SERVERS: usize = 256;
pub(super) const MAX_NAME_BYTES: usize = 256;
pub(super) const MAX_INSPECTION_BYTES: usize = 256 * 1024;

#[derive(Subcommand)]
pub(super) enum Action {
    /// List server preflight states as JSON without starting a server.
    List,
    /// Show one server's configuration for review without starting it.
    Inspect { name: String },
}

pub(super) async fn run(action: Action) -> Result<()> {
    let dirs = Dirs::from_env().context("could not locate Recode settings")?;
    let cwd = std::env::current_dir().context("could not locate the project")?;
    let root = find_project_root(&cwd, Path::exists);
    let report = tokio::task::spawn_blocking(move || match action {
        Action::List => inventory(&dirs, &root),
        Action::Inspect { name } => inspect(&dirs, &root, &name),
    })
    .await
    .context("MCP inspection task failed")??;
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{}", super::json_terminal_safe(&report))
        .context("could not write MCP report")?;
    stdout.flush().context("could not write MCP report")?;
    Ok(())
}

fn load(dirs: &Dirs, root: &Path) -> Result<LoadedSettings> {
    let loaded = settings::load(dirs, Some(root), None)
        .map_err(|error| anyhow::anyhow!("could not load MCP settings ({})", error.code()))?;
    if !loaded.warnings.is_empty() {
        let codes = loaded
            .warnings
            .iter()
            .map(|warning| warning.code)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join(", ");
        bail!("could not inspect MCP settings ({codes}); fix the settings warnings first");
    }
    if loaded.settings.mcp.servers.len() > MAX_SERVERS {
        bail!("MCP inventory supports at most {MAX_SERVERS} servers");
    }
    if loaded
        .settings
        .mcp
        .servers
        .keys()
        .any(|name| name.len() > MAX_NAME_BYTES)
    {
        bail!("an MCP server name exceeds {MAX_NAME_BYTES} bytes");
    }
    Ok(loaded)
}

fn hub(loaded: &LoadedSettings, dirs: &Dirs, root: &Path) -> Hub {
    // If any part of a merged server came from the project, it needs project approval.
    let project_names: Vec<String> = loaded
        .settings
        .mcp
        .servers
        .keys()
        .filter(|name| loaded.origin_of(&["mcp", "servers", name]) == Some(SettingsSource::Project))
        .cloned()
        .collect();
    let options = HubOptions::new(loaded.settings.mcp.clone(), dirs, root)
        .with_project_servers(project_names)
        // Preflight validates references with a placeholder, without reading their real values.
        .with_env(Arc::new(|_| Some("not-evaluated".to_owned())));
    Hub::new(options)
}

fn inventory(dirs: &Dirs, root: &Path) -> Result<String> {
    let loaded = load(dirs, root)?;
    let hub = hub(&loaded, dirs, root);
    let servers: Vec<_> = hub
        .status()
        .into_iter()
        .map(|status| {
            let (name, findings) = recode_tape::redact::redact_string(&status.name);
            json!({
                "name": name,
                "name_redacted": !findings.is_empty(),
                "origin": status.origin.as_str(),
                "transport": status.transport.map(|transport| transport.as_str()),
                "preflight": status.state.as_str(),
                "error_code": status.error.map(|error| error.code()),
                "deferred": status.deferred,
                "fingerprint_available": status.fingerprint.is_some(),
            })
        })
        .collect();
    let report = json!({
        "format": "recode-mcp-inventory@v1",
        "servers": servers,
        "environment_values_checked": false,
        "servers_started": false,
        "agent_integration": false,
    });
    Ok(serde_json::to_string_pretty(&report)?)
}

fn inspect(dirs: &Dirs, root: &Path, name: &str) -> Result<String> {
    let loaded = load(dirs, root)?;
    let def = loaded
        .settings
        .mcp
        .servers
        .get(name)
        .ok_or_else(|| anyhow::anyhow!("no configured MCP server has that name"))?;
    // Fail before displaying or hashing recognized credentials; do not echo the bad definition.
    let fingerprint = recode_mcp::fingerprint(name, def)
        .map_err(|error| anyhow::anyhow!("cannot inspect MCP server ({})", error.code()))?;
    let status = hub(&loaded, dirs, root)
        .server_status(name)
        .context("MCP server status is unavailable")?;
    let report = json!({
        "format": "recode-mcp-inspection@v1",
        "name": name,
        "origin": status.origin.as_str(),
        "transport": status.transport.map(|transport| transport.as_str()),
        "preflight": status.state.as_str(),
        "error_code": status.error.map(|error| error.code()),
        "fingerprint": fingerprint,
        "definition": def,
        "environment_values_checked": false,
        "servers_started": false,
        "agent_integration": false,
    });
    // Direction/control escapes can expand the JSON, so measure what will actually be written.
    let report = super::json_terminal_safe(&serde_json::to_string_pretty(&report)?);
    if report.len().saturating_add(1) > MAX_INSPECTION_BYTES {
        bail!("MCP inspection exceeds {MAX_INSPECTION_BYTES} bytes");
    }
    Ok(report)
}
