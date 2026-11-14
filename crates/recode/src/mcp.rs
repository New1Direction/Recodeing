//! Read-only MCP configuration inspection. This does not start or contact servers.

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_core::Coded;
use recode_core::paths::{Dirs, find_project_root};
use recode_ext::settings::{self, SettingsSource};
use recode_mcp::{Hub, HubOptions};
use serde_json::json;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

pub(super) const MAX_SERVERS: usize = 256;
pub(super) const MAX_NAME_BYTES: usize = 256;

#[derive(Subcommand)]
pub(super) enum Action {
    /// List server preflight states as JSON without starting a server.
    List,
}

pub(super) async fn run(action: Action) -> Result<()> {
    match action {
        Action::List => {
            let dirs = Dirs::from_env().context("could not locate Recode settings")?;
            let cwd = std::env::current_dir().context("could not locate the project")?;
            let root = find_project_root(&cwd, Path::exists);
            let report = tokio::task::spawn_blocking(move || inventory(&dirs, &root))
                .await
                .context("MCP inventory task failed")??;
            let mut stdout = std::io::stdout().lock();
            writeln!(stdout, "{}", super::json_terminal_safe(&report))
                .context("could not write MCP inventory")?;
            stdout.flush().context("could not write MCP inventory")?;
            Ok(())
        }
    }
}

fn inventory(dirs: &Dirs, root: &Path) -> Result<String> {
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
    // If any part of a merged server came from the project, it needs project approval.
    let project_names: Vec<String> = loaded
        .settings
        .mcp
        .servers
        .keys()
        .filter(|name| loaded.origin_of(&["mcp", "servers", name]) == Some(SettingsSource::Project))
        .cloned()
        .collect();
    let options = HubOptions::new(loaded.settings.mcp, dirs, root)
        .with_project_servers(project_names)
        // Preflight validates references with a placeholder, without reading their real values.
        .with_env(Arc::new(|_| Some("not-evaluated".to_owned())));
    let hub = Hub::new(options);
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
