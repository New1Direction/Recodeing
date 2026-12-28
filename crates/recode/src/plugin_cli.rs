//! CLI for managing capability-gated Recodeing full-stack plugins (`recode plugin`).

use anyhow::{Context, Result};
use clap::Subcommand;
use recode_core::paths::Dirs;
use recode_press::plugin::{PluginRegistry, describe_capability};
use recode_press::{Press, PressingId};
use std::path::PathBuf;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// List installed plugins, their SHA-256 digests, and granted/pending capabilities.
    List {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Install or update a plugin from a local directory or Pressing id (`pressing:<id>`).
    Install {
        /// Local plugin directory path or `pressing:<id>`.
        source: String,
        /// Capabilities to approve immediately for this exact bundle SHA-256.
        #[arg(long)]
        approve: Vec<String>,
        /// Leave the plugin disabled after installation.
        #[arg(long)]
        disabled: bool,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Enable an installed plugin.
    Enable { id: String },
    /// Disable an installed plugin without removing its files or storage.
    Disable { id: String },
    /// Approve or revoke capabilities for a plugin's active SHA-256 bundle.
    Grants {
        id: String,
        /// Capabilities to approve for the active bundle digest.
        #[arg(long)]
        approve: Vec<String>,
        /// Capabilities to revoke.
        #[arg(long)]
        revoke: Vec<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Hot-reload an installed plugin from its source (re-requires approval if digest changed).
    Reload {
        id: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Uninstall a plugin (optionally purging its isolated SQLite store).
    Remove {
        id: String,
        /// Delete the plugin's isolated SQLite database too.
        #[arg(long)]
        purge_data: bool,
    },
}

pub(crate) fn run(action: Action) -> Result<()> {
    let dirs = Dirs::from_env().context("cannot determine Recodeing data directory")?;
    let reg = PluginRegistry::open(&dirs.data)?;
    match action {
        Action::List { json } => {
            let list = reg.list()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            if list.is_empty() {
                println!("No plugins installed under {}.", reg.root().display());
                return Ok(());
            }
            for p in list {
                let eff = p.effective_capabilities();
                let pend = p.pending_capabilities();
                let state = if p.enabled { "enabled" } else { "disabled" };
                println!(
                    "{:<24} {:<10} {:<9} sha={} granted=[{}] pending=[{}]",
                    p.id,
                    p.manifest.version,
                    state,
                    &p.bundle_sha256[..12],
                    eff.join(","),
                    pend.join(",")
                );
            }
            Ok(())
        }
        Action::Install {
            source,
            approve,
            disabled,
            json,
        } => {
            let installed = if let Some(pid) = source.strip_prefix("pressing:") {
                let press = Press::open(&dirs.data)?;
                let pressing_id = PressingId::parse(pid)?;
                reg.install_from_pressing(&press, &pressing_id, &approve, !disabled)?
            } else {
                reg.install_from_dir(&PathBuf::from(&source), &approve, !disabled)?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&installed)?);
            } else {
                println!(
                    "Installed {} ({}) sha={}",
                    installed.id,
                    installed.manifest.version,
                    &installed.bundle_sha256[..12]
                );
                let pend = installed.pending_capabilities();
                if !pend.is_empty() {
                    println!("Pending capability approvals:");
                    for cap in &pend {
                        println!("  - {cap}: {}", describe_capability(cap));
                    }
                    println!(
                        "Approve with: recode plugin grants {} {}",
                        installed.id,
                        pend.iter()
                            .map(|c| format!("--approve {c}"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    );
                }
            }
            Ok(())
        }
        Action::Enable { id } => {
            let p = reg.set_enabled(&id, true)?;
            println!("Enabled {} ({}).", p.id, p.manifest.version);
            Ok(())
        }
        Action::Disable { id } => {
            let p = reg.set_enabled(&id, false)?;
            println!("Disabled {} ({}).", p.id, p.manifest.version);
            Ok(())
        }
        Action::Grants {
            id,
            approve,
            revoke,
            json,
        } => {
            let p = if approve.is_empty() && revoke.is_empty() {
                reg.get(&id)?
            } else {
                reg.update_grants(&id, &approve, &revoke, None)?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&p)?);
            } else {
                println!(
                    "{} sha={}: granted=[{}] pending=[{}]",
                    p.id,
                    &p.bundle_sha256[..12],
                    p.effective_capabilities().join(", "),
                    p.pending_capabilities().join(", ")
                );
            }
            Ok(())
        }
        Action::Reload { id, json } => {
            let press = Press::open(&dirs.data).ok();
            let p = reg.reload(&id, press.as_ref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&p)?);
            } else {
                println!(
                    "Reloaded {} ({}) sha={} pending=[{}]",
                    p.id,
                    p.manifest.version,
                    &p.bundle_sha256[..12],
                    p.pending_capabilities().join(", ")
                );
            }
            Ok(())
        }
        Action::Remove { id, purge_data } => {
            reg.remove(&id, purge_data)?;
            println!(
                "Removed plugin `{id}`{}.",
                if purge_data {
                    " and purged its store"
                } else {
                    ""
                }
            );
            Ok(())
        }
    }
}
