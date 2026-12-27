//! Starting the MCP servers a run was told to use (`--mcp-server`, `--project-mcp-server`).

use crate::args::Args;
use crate::interrupts::InterruptState;
use crate::mcp;
use anyhow::{Context, Result, bail};
use recode_agent::Agent;
use recode_core::CancellationToken;
use recode_core::paths::{Dirs, find_project_root};
use std::path::{Path, PathBuf};

/// Starts the servers that the flags name, if any. `active_hub` is set before the first one starts, so
/// that [`shut_down`] ends them when that fails too.
pub(crate) async fn start_chosen(
    agent: &mut Agent,
    args: &Args,
    cwd: &Path,
    interrupts: &InterruptState,
    active_hub: &mut Option<recode_mcp::Hub>,
) -> Result<()> {
    if !args.mcp_servers.is_empty() {
        start_mcp(
            agent,
            &args.mcp_servers,
            &args.mcp_review_ids,
            false,
            cwd,
            interrupts,
            active_hub,
        )
        .await?;
    } else if !args.project_mcp_servers.is_empty() {
        start_mcp(
            agent,
            &args.project_mcp_servers,
            &[],
            true,
            cwd,
            interrupts,
            active_hub,
        )
        .await?;
    }
    Ok(())
}

pub(crate) async fn shut_down(active_hub: Option<recode_mcp::Hub>, interrupts: &InterruptState) {
    if let Some(hub) = active_hub {
        let _shutdown = interrupts.mcp_shutdown.lock().await;
        hub.shutdown().await;
        if let Ok(mut slot) = interrupts.mcp.lock() {
            *slot = None;
        }
    }
}

/// An error when servers of the project are to be used and the person does not trust its settings file. To be asked
/// before that file is read.
pub(crate) fn check_trust(args: &Args, cwd: &Path) -> Result<()> {
    if args.project_mcp_servers.is_empty() {
        return Ok(());
    }
    let (dirs, root) = folders(cwd, true)?;
    mcp::require_project_trust(&dirs, &root)
}

/// The person's folders and the project's. Servers of a `project` are used only from its root.
fn folders(cwd: &Path, project: bool) -> Result<(Dirs, PathBuf)> {
    let dirs = Dirs::from_env().context("MCP servers require configured user directories")?;
    let root = cwd
        .canonicalize()
        .context("cannot resolve the project directory")?;
    if project {
        let discovered = find_project_root(&root, Path::exists)
            .canonicalize()
            .context("cannot resolve the project root")?;
        if discovered != root {
            bail!("run from the project root to use project MCP servers");
        }
    }
    Ok((dirs, root))
}

async fn start_mcp(
    agent: &mut Agent,
    names: &[String],
    review_ids: &[String],
    project: bool,
    cwd: &Path,
    interrupts: &InterruptState,
    active_hub: &mut Option<recode_mcp::Hub>,
) -> Result<()> {
    let (dirs, root) = folders(cwd, project)?;
    let names = names.to_vec();
    let review_ids = review_ids.to_vec();
    let count = names.len();
    let hub = tokio::task::spawn_blocking(move || {
        if project {
            mcp::selected_project_hub(&dirs, &root, &names)
        } else {
            mcp::selected_user_hub(&dirs, &root, &names, &review_ids)
        }
    })
    .await
    .context("the MCP settings reader stopped unexpectedly")??;
    *active_hub = Some(hub.clone());
    *interrupts
        .mcp
        .lock()
        .map_err(|_| anyhow::anyhow!("interrupt controller unavailable"))? = Some(hub.clone());
    if project {
        eprintln!(
            "[using {count} selected project MCP server(s), each started now or when first called; trust and approvals checked; servers are not sandboxed]"
        );
    } else {
        eprintln!(
            "[using {count} selected personal MCP server(s), each started now or when first called; project settings are not loaded; servers are not sandboxed]"
        );
    }
    let startup_cancel = CancellationToken::new();
    interrupts.working(Some(startup_cancel.clone()))?;
    let start = hub.start_as_set();
    tokio::pin!(start);
    let interrupted = tokio::select! {
        _ = &mut start => false,
        _ = startup_cancel.cancelled() => true,
    };
    if interrupted {
        // Invalidate starts, then wait for their bounded startup deadlines and cleanup.
        hub.shutdown().await;
        start.await;
        bail!("MCP startup was interrupted");
    }
    if startup_cancel.is_cancelled() {
        bail!("MCP startup was interrupted");
    }
    agent.attach_mcp(hub.clone())?;
    // Validate metadata and project access before beginning a model request, off the async worker.
    if let Err(error) = agent.offered_tool_names_with_cancel(&startup_cancel).await {
        if startup_cancel.is_cancelled() {
            bail!("MCP startup was interrupted");
        }
        bail!(
            "MCP startup or its tool catalog could not be validated ({}): {error}",
            mcp::failure_codes(&hub)
        );
    }
    if startup_cancel.is_cancelled() {
        bail!("MCP startup was interrupted");
    }
    interrupts.working(None)?;
    Ok(())
}
