//! Read-only MCP configuration inspection. This does not start or contact servers.

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_core::Coded;
use recode_core::config::{McpServer, McpSettings};
use recode_core::paths::{Dirs, find_project_root};
use recode_ext::settings::{self, LoadedSettings, SettingsSource};
use recode_mcp::{Approvals, Hub, HubOptions, Origin, ProjectTrust, ServerState, ServerStatus};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

pub(super) const MAX_SERVERS: usize = 256;
pub(super) const MAX_NAME_BYTES: usize = 256;
pub(super) const MAX_INSPECTION_BYTES: usize = 256 * 1024;
pub(super) const MAX_SELECTED_SERVERS: usize = 8;

#[derive(Subcommand)]
pub(super) enum Action {
    /// List server preflight states as JSON without starting a server.
    List {
        /// List only personal settings, as used by --mcp-server.
        #[arg(long)]
        personal: bool,
    },
    /// Show one server's configuration for review without starting it.
    Inspect {
        name: String,
        /// Inspect only personal settings, as used by --mcp-server.
        #[arg(long)]
        personal: bool,
    },
    /// Record approval for a reviewed project server without starting it.
    Approve {
        name: String,
        /// Review ID from `recode mcp inspect NAME` in the same project.
        #[arg(long)]
        review_id: String,
    },
    /// Remove a project-server approval without contacting a server.
    Revoke { name: String },
    /// Review or change trust for the project's MCP settings, its settings file, its toolbox
    /// scripts and its sandbox presets, without starting servers or running anything.
    ProjectTrust {
        #[command(subcommand)]
        action: ProjectTrustAction,
    },
    /// Expose Recodeing's TUI (`tui_snapshot`, `tui_act`, `tui_find`, `tui_cell`) and QA
    /// checklist tools (`checklist_read`, `checklist_update`) as a stdio MCP server.
    Serve {
        /// Attach to an active `recode --mcp` / `--mcp-socket` Unix socket instead of headless mode.
        #[arg(long, value_name = "SOCKET", conflicts_with = "checklist")]
        attach: Option<std::path::PathBuf>,
        /// Optional Markdown checklist file for headless mode.
        #[arg(long, value_name = "FILE")]
        checklist: Option<std::path::PathBuf>,
        /// Virtual terminal width when running in headless mode.
        #[arg(long, default_value_t = 120)]
        width: u16,
        /// Virtual terminal height when running in headless mode.
        #[arg(long, default_value_t = 36)]
        height: u16,
    },
}

#[derive(Subcommand)]
pub(super) enum ProjectTrustAction {
    /// Show the project trust scope, the review IDs, the project files that need trust, and the
    /// current state.
    Inspect,
    /// Record project MCP trust with the inspection's `review_id`, settings trust for the
    /// settings file's current contents with its `settings_review_id`, trust in project files
    /// with their `review_id`s from `project_files`, or any of these. Each is separate: one does
    /// not need or give another.
    #[command(group(
        clap::ArgGroup::new("grant_ids")
            .required(true)
            .multiple(true)
            .args(["review_id", "settings_review_id", "file_review_id"])
    ))]
    Grant {
        /// The inspection's `review_id`: trusts the project's MCP settings.
        #[arg(long)]
        review_id: Option<String>,
        /// The inspection's `settings_review_id`: trusts `.recode/settings.json` exactly as it is
        /// now, so its hooks and gate rules apply. A later change needs trust again.
        #[arg(long)]
        settings_review_id: Option<String>,
        /// A `review_id` from the inspection's `project_files`: trusts that toolbox script or
        /// sandbox preset exactly as it is now. Repeat it for more files. A later change needs
        /// trust again.
        #[arg(long)]
        file_review_id: Vec<String>,
    },
    /// Remove project MCP trust, settings trust and trust in every project file, without
    /// stopping running servers.
    Revoke,
}

pub(super) async fn run(action: Action) -> Result<()> {
    if let Action::Serve {
        attach,
        checklist,
        width,
        height,
    } = action
    {
        return crate::mcp_serve::run_serve(attach, checklist, width, height).await;
    }
    let dirs = Dirs::from_env().context("could not locate Recode settings")?;
    let cwd = std::env::current_dir().context("could not locate the project")?;
    let root = match &action {
        Action::Inspect { personal: true, .. } | Action::List { personal: true } => cwd
            .canonicalize()
            .context("cannot resolve the project directory")?,
        Action::ProjectTrust { .. } => find_project_root(&cwd, Path::exists)
            .canonicalize()
            .context("cannot resolve the project directory")?,
        _ => find_project_root(&cwd, Path::exists),
    };
    let report = tokio::task::spawn_blocking(move || match action {
        Action::List { personal } => inventory(&dirs, &root, personal),
        Action::Inspect { name, personal } => inspect(&dirs, &root, &name, personal),
        Action::Approve { name, review_id } => approve(&dirs, &root, &name, &review_id),
        Action::Revoke { name } => revoke(&dirs, &root, &name),
        Action::ProjectTrust { action } => project_trust(&dirs, &root, action),
        Action::Serve { .. } => unreachable!("handled before inspection"),
    })
    .await
    .context("MCP inspection task failed")??;
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{}", super::json_terminal_safe(&report))
        .context("could not write MCP report")?;
    stdout.flush().context("could not write MCP report")?;
    Ok(())
}

fn project_trust(dirs: &Dirs, root: &Path, action: ProjectTrustAction) -> Result<String> {
    let id = ProjectTrust::review_id(root)
        .map_err(|error| anyhow::anyhow!("cannot review project MCP trust ({})", error.code()))?;
    let root_text = root.to_str().context("project path is not valid UTF-8")?;
    let trust = ProjectTrust::new(dirs.mcp_project_trust_file());
    let check = || {
        trust
            .is_trusted(root)
            .map_err(|error| anyhow::anyhow!("cannot check project MCP trust ({})", error.code()))
    };
    // The settings file is hashed as bytes, never parsed or shown: reviewing it is the person's
    // part, with the file open in front of them.
    // A file that cannot be read (too large, not text) is never loaded either; it only blocks
    // granting settings trust, not reviewing MCP trust.
    let (settings_text, settings_unreadable) = match settings::read_project_text(root) {
        Ok(text) => (text, None),
        Err(error) => (None, Some(error.code())),
    };
    let settings_id = settings_text
        .as_deref()
        .map(|text| ProjectTrust::settings_review_id(root, text.as_bytes()))
        .transpose()
        .map_err(|error| anyhow::anyhow!("cannot review project settings ({})", error.code()))?;
    let check_settings = || -> Result<bool> {
        match &settings_text {
            Some(text) => trust
                .is_settings_trusted(root, text.as_bytes())
                .map_err(|error| {
                    anyhow::anyhow!("cannot check project settings trust ({})", error.code())
                }),
            None => Ok(false),
        }
    };
    let (files, file_warnings) = super::project_files::list(dirs, root);
    let mut files_changed = 0;
    let (format, status, settings_status) = match action {
        ProjectTrustAction::Inspect => (
            "recode-mcp-project-trust-inspection@v1",
            if check()? { "trusted" } else { "untrusted" },
            settings_state(
                settings_text.as_deref(),
                settings_unreadable.is_some(),
                check_settings()?,
            ),
        ),
        ProjectTrustAction::Grant {
            review_id,
            settings_review_id,
            file_review_id,
        } => {
            if review_id.is_none() && settings_review_id.is_none() && file_review_id.is_empty() {
                bail!("give --review-id, --settings-review-id, --file-review-id, or more than one");
            }
            let file_grants = super::project_files::matching(&files, &file_review_id)?;
            if review_id.as_ref().is_some_and(|given| *given != id) {
                bail!("project MCP trust review ID no longer matches; inspect it again");
            }
            // Every review given is checked before anything is written.
            let settings_grant = match (&settings_review_id, &settings_text, &settings_id) {
                (None, _, _) => None,
                (Some(_), _, _) if settings_unreadable.is_some() => bail!(
                    "cannot read project settings ({})",
                    settings_unreadable.unwrap_or_default()
                ),
                (Some(_), None, _) | (Some(_), _, None) => {
                    bail!("this project has no .recode/settings.json to trust")
                }
                (Some(given), Some(text), Some(current)) => {
                    if given != current {
                        bail!(
                            "project settings review ID no longer matches; the file changed, so read it and inspect again"
                        );
                    }
                    Some((given, text))
                }
            };
            let mcp_status = match &review_id {
                None if check()? => "trusted",
                None => "untrusted",
                Some(_) if check()? => "already_trusted",
                Some(given) => {
                    trust.grant_reviewed(root, given).map_err(|error| {
                        anyhow::anyhow!("cannot record project MCP trust ({})", error.code())
                    })?;
                    if !check()? {
                        bail!(
                            "project MCP trust was not found after writing; inspect it before trying again"
                        );
                    }
                    "trusted"
                }
            };
            let settings_status = match settings_grant {
                None => settings_state(
                    settings_text.as_deref(),
                    settings_unreadable.is_some(),
                    check_settings()?,
                ),
                Some(_) if check_settings()? => "already_trusted",
                Some((given, text)) => {
                    trust
                        .grant_settings_reviewed(root, text.as_bytes(), given)
                        .map_err(|error| {
                            anyhow::anyhow!(
                                "cannot record project settings trust ({})",
                                error.code()
                            )
                        })?;
                    if !check_settings()? {
                        bail!(
                            "project settings trust was not found after writing; inspect it before trying again"
                        );
                    }
                    "trusted"
                }
            };
            files_changed = super::project_files::grant(&trust, root, &file_grants)?;
            (
                "recode-mcp-project-trust-result@v1",
                mcp_status,
                settings_status,
            )
        }
        ProjectTrustAction::Revoke => {
            let removed = trust.revoke(root).map_err(|error| {
                anyhow::anyhow!("cannot remove project MCP trust ({})", error.code())
            })?;
            if removed && check()? {
                bail!("project MCP trust still exists; inspect it before trying again");
            }
            let settings_removed = trust.revoke_settings(root).map_err(|error| {
                anyhow::anyhow!("cannot remove project settings trust ({})", error.code())
            })?;
            if settings_removed && check_settings()? {
                bail!("project settings trust still exists; inspect it before trying again");
            }
            files_changed = trust.revoke_files(root).map_err(|error| {
                anyhow::anyhow!("cannot remove project file trust ({})", error.code())
            })?;
            (
                "recode-mcp-project-trust-result@v1",
                if removed || settings_removed || files_changed > 0 {
                    "revoked"
                } else {
                    "not_found"
                },
                if settings_removed {
                    "revoked"
                } else {
                    settings_state(
                        settings_text.as_deref(),
                        settings_unreadable.is_some(),
                        false,
                    )
                },
            )
        }
    };
    let current_id = ProjectTrust::review_id(root)
        .map_err(|error| anyhow::anyhow!("cannot verify project MCP trust ({})", error.code()))?;
    if current_id != id {
        bail!("project directory changed during the trust operation; inspect the recorded state");
    }
    let project_files = super::project_files::report(&trust, root, &files)?;
    Ok(serde_json::to_string_pretty(&json!({
        "format": format,
        "project_root": root_text,
        "scope": "project_mcp_settings",
        "review_id": id,
        "status": status,
        "project_settings_loaded": false,
        "server_approval_required": true,
        "other_project_settings_trusted": matches!(settings_status, "trusted" | "already_trusted"),
        "settings_file": ".recode/settings.json",
        "settings_scope": "project_settings_file_contents",
        "settings_review_id": settings_id,
        "settings_status": settings_status,
        "settings_change_needs_trust_again": true,
        "files_scope": "project_file_contents",
        "project_files": project_files,
        "project_file_warnings": file_warnings,
        "files_changed": files_changed,
        "file_change_needs_trust_again": true,
        "trusted_toolbox_scripts_run_outside_sandbox": true,
        "running_servers_stopped": false,
        "servers_started": false,
        "agent_integration": false,
    }))?)
}

/// The settings file's trust as it is now: `trusted`, `untrusted`, `no_file`, or `unreadable`
/// (too large or not text; such a file is never loaded either).
fn settings_state(text: Option<&str>, unreadable: bool, trusted: bool) -> &'static str {
    match (text, unreadable, trusted) {
        (_, true, _) => "unreadable",
        (None, false, _) => "no_file",
        (Some(_), false, true) => "trusted",
        (Some(_), false, false) => "untrusted",
    }
}

/// The merged MCP settings, project servers included: these commands inspect and approve them,
/// and every project server is checked against project trust and its own approval before use.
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
    validate_inventory(&loaded)?;
    Ok(loaded)
}

fn validate_inventory(loaded: &LoadedSettings) -> Result<()> {
    if loaded.merged_untrusted().mcp.servers.len() > MAX_SERVERS {
        bail!("MCP inventory supports at most {MAX_SERVERS} servers");
    }
    if loaded
        .merged_untrusted()
        .mcp
        .servers
        .keys()
        .any(|name| name.len() > MAX_NAME_BYTES)
    {
        bail!("an MCP server name exceeds {MAX_NAME_BYTES} bytes");
    }
    Ok(())
}

/// Build a hub from explicitly selected personal servers. Project settings are not read.
pub(super) fn selected_user_hub(
    dirs: &Dirs,
    root: &Path,
    names: &[String],
    review_ids: &[String],
) -> Result<Hub> {
    validate_selected_names(names)?;
    if !review_ids.is_empty()
        && (review_ids.len() != names.len()
            || review_ids.iter().any(|id| {
                id.len() != 64
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }))
    {
        bail!("provide one valid personal review ID per selected server, in the same order");
    }
    let loaded = load_personal(dirs)?;
    let timeout = checked_startup_timeout(&loaded)?;
    let mut selected = BTreeMap::new();
    for (index, name) in names.iter().enumerate() {
        let server = loaded
            .merged_untrusted()
            .mcp
            .servers
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("a selected personal MCP server is not configured"))?;
        let fingerprint = validate_selected_server(name, server)?;
        if let Some(expected) = review_ids.get(index) {
            let actual = personal_review_id(root, name, &fingerprint, timeout)?;
            if expected != &actual {
                bail!("a personal MCP review ID no longer matches; inspect the server again");
            }
        }
        selected.insert(name.clone(), server.clone());
    }
    let hub = Hub::new(HubOptions::new(
        McpSettings {
            servers: selected,
            startup_timeout_secs: timeout,
        },
        dirs,
        root,
    ));
    if hub
        .status()
        .iter()
        .any(|status| status.state != ServerState::Stopped)
    {
        bail!(
            "a selected personal MCP server failed preflight ({}); check its configuration and environment",
            failure_codes(&hub)
        );
    }
    Ok(hub)
}

/// Build a hub from explicitly selected project-origin servers after checking project trust.
pub(super) fn selected_project_hub(dirs: &Dirs, root: &Path, names: &[String]) -> Result<Hub> {
    validate_selected_names(names)?;
    let trust = ProjectTrust::new(dirs.mcp_project_trust_file());
    let trusted = trust
        .is_trusted(root)
        .map_err(|error| anyhow::anyhow!("cannot verify project MCP trust ({})", error.code()))?;
    if !trusted {
        bail!("project MCP settings are not trusted; inspect project MCP trust first");
    }
    // Project settings are read only after trust has been checked. Hub preflight checks again.
    let loaded = load(dirs, root)?;
    let timeout = checked_startup_timeout(&loaded)?;
    let mut selected = BTreeMap::new();
    for name in names {
        let server = loaded
            .merged_untrusted()
            .mcp
            .servers
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("a selected project MCP server is not configured"))?;
        if loaded.origin_of(&["mcp", "servers", name]) != Some(SettingsSource::Project) {
            bail!("a selected MCP server does not originate in project settings");
        }
        validate_selected_server(name, server)?;
        selected.insert(name.clone(), server.clone());
    }
    let options = HubOptions::new(
        McpSettings {
            servers: selected,
            startup_timeout_secs: timeout,
        },
        dirs,
        root,
    )
    .with_project_servers(names.iter().cloned())
    .with_project_trust(trust);
    let hub = Hub::new(options);
    if hub
        .status()
        .iter()
        .any(|status| status.state != ServerState::Stopped)
    {
        bail!(
            "a selected project MCP server failed preflight ({}); check trust, approval and configuration",
            failure_codes(&hub)
        );
    }
    Ok(hub)
}

fn validate_selected_names(names: &[String]) -> Result<()> {
    if names.is_empty() || names.len() > MAX_SELECTED_SERVERS {
        bail!("select between 1 and {MAX_SELECTED_SERVERS} MCP servers");
    }
    if names.iter().any(|name| {
        name.is_empty()
            || name.len() > MAX_NAME_BYTES
            || name.chars().any(char::is_control)
            || !recode_tape::redact::scan(&json!(name)).is_empty()
    }) {
        bail!("an MCP server name is invalid or contains credential-like text");
    }
    let unique: BTreeSet<_> = names.iter().collect();
    if unique.len() != names.len() {
        bail!("an MCP server was selected more than once");
    }
    Ok(())
}

fn checked_startup_timeout(loaded: &LoadedSettings) -> Result<Option<u64>> {
    let timeout = loaded.merged_untrusted().mcp.startup_timeout_secs;
    if timeout.is_some_and(|value| !(1..=120).contains(&value)) {
        bail!("MCP startup timeout must be between 1 and 120 seconds");
    }
    Ok(timeout)
}

fn validate_selected_server(name: &str, server: &McpServer) -> Result<String> {
    if server.disabled || server.deferred {
        bail!("a selected MCP server is disabled or deferred");
    }
    recode_mcp::fingerprint(name, server).map_err(|error| {
        anyhow::anyhow!(
            "a selected MCP server cannot be reviewed ({})",
            error.code()
        )
    })
}

fn load_personal(dirs: &Dirs) -> Result<LoadedSettings> {
    let loaded = settings::load(dirs, None, None).map_err(|error| {
        anyhow::anyhow!("could not load personal MCP settings ({})", error.code())
    })?;
    if !loaded.warnings.is_empty() {
        bail!("personal MCP settings have warnings; inspect and fix them before starting servers");
    }
    Ok(loaded)
}

pub(super) fn failure_codes(hub: &Hub) -> String {
    let mut codes = BTreeSet::new();
    for status in hub.status() {
        if let Some(error) = status.error {
            codes.insert(error.code());
        }
        if !status.warnings.is_empty() {
            codes.insert("mcp_tool_list_warning");
        }
        if !matches!(status.state, ServerState::Ready | ServerState::Stopped) {
            codes.insert(status.state.as_str());
        }
    }
    if codes.is_empty() {
        codes.insert("mcp_not_ready");
    }
    codes.into_iter().collect::<Vec<_>>().join(", ")
}

fn hub(loaded: &LoadedSettings, dirs: &Dirs, root: &Path) -> Hub {
    // If any part of a merged server came from the project, it needs project approval.
    let project_names: Vec<String> = loaded
        .merged_untrusted()
        .mcp
        .servers
        .keys()
        .filter(|name| loaded.origin_of(&["mcp", "servers", name]) == Some(SettingsSource::Project))
        .cloned()
        .collect();
    let options = HubOptions::new(loaded.merged_untrusted().mcp.clone(), dirs, root)
        .with_project_servers(project_names)
        // Preflight validates references with a placeholder, without reading their real values.
        .with_env(Arc::new(|_| Some("not-evaluated".to_owned())));
    Hub::new(options)
}

fn inventory(dirs: &Dirs, root: &Path, personal: bool) -> Result<String> {
    let loaded = if personal {
        let loaded = load_personal(dirs)?;
        validate_inventory(&loaded)?;
        loaded
    } else {
        load(dirs, root)?
    };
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
        "format": if personal { "recode-mcp-personal-inventory@v1" } else { "recode-mcp-inventory@v1" },
        "servers": servers,
        "environment_values_checked": false,
        "servers_started": false,
        "agent_integration": false,
    });
    Ok(serde_json::to_string_pretty(&report)?)
}

struct Review<'a> {
    root: &'a str,
    def: &'a McpServer,
    status: ServerStatus,
    fingerprint: String,
    review_id: String,
}

fn review<'a>(
    loaded: &'a LoadedSettings,
    dirs: &Dirs,
    root: &'a Path,
    name: &str,
    personal: bool,
) -> Result<Review<'a>> {
    let def = loaded
        .merged_untrusted()
        .mcp
        .servers
        .get(name)
        .ok_or_else(|| anyhow::anyhow!("no configured MCP server has that name"))?;
    // Fail before displaying or hashing recognized credentials; do not echo the bad definition.
    let fingerprint = recode_mcp::fingerprint(name, def)
        .map_err(|error| anyhow::anyhow!("cannot inspect MCP server ({})", error.code()))?;
    let inspection_hub = if personal {
        let mut servers = BTreeMap::new();
        servers.insert(name.to_string(), def.clone());
        let options = HubOptions::new(
            McpSettings {
                servers,
                startup_timeout_secs: loaded.merged_untrusted().mcp.startup_timeout_secs,
            },
            dirs,
            root,
        )
        .with_env(Arc::new(|_| Some("not-evaluated".to_owned())));
        Hub::new(options)
    } else {
        hub(loaded, dirs, root)
    };
    let status = inspection_hub
        .server_status(name)
        .context("MCP server status is unavailable")?;
    let root = safe_context(root, name)?;
    let identity = json!(["recode-mcp-review@v1", root, name, fingerprint]);
    let review_id = hex::encode(Sha256::digest(serde_json::to_vec(&identity)?));
    Ok(Review {
        root,
        def,
        status,
        fingerprint,
        review_id,
    })
}

fn safe_context<'a>(root: &'a Path, name: &str) -> Result<&'a str> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES {
        bail!("MCP server name is empty or too long");
    }
    let root = root.to_str().context("project path is not valid UTF-8")?;
    if !recode_tape::redact::scan(&json!([root, name])).is_empty() {
        bail!("project path or server name cannot be safely used for MCP approval");
    }
    Ok(root)
}

fn inspect(dirs: &Dirs, root: &Path, name: &str, personal: bool) -> Result<String> {
    let loaded = if personal {
        load_personal(dirs)?
    } else {
        load(dirs, root)?
    };
    if personal && name.chars().any(char::is_control) {
        bail!("a personal MCP server name cannot contain control characters");
    }
    let review = review(&loaded, dirs, root, name, personal)?;
    if personal {
        personal_inspection_report(
            name,
            &review,
            loaded.merged_untrusted().mcp.startup_timeout_secs,
        )
    } else {
        inspection_report(name, &review)
    }
}

fn personal_review_id(
    root: &Path,
    name: &str,
    fingerprint: &str,
    timeout: Option<u64>,
) -> Result<String> {
    let root = safe_context(root, name)?;
    let effective_timeout = timeout.unwrap_or(recode_mcp::hub::DEFAULT_STARTUP_TIMEOUT.as_secs());
    let identity = json!([
        "recode-mcp-personal-review@v1",
        root,
        name,
        fingerprint,
        effective_timeout
    ]);
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&identity)?)))
}

fn personal_inspection_report(
    name: &str,
    review: &Review<'_>,
    timeout: Option<u64>,
) -> Result<String> {
    let effective_timeout = timeout.unwrap_or(recode_mcp::hub::DEFAULT_STARTUP_TIMEOUT.as_secs());
    let selection_preflight = if review.def.disabled {
        "disabled"
    } else if review.def.deferred {
        "deferred"
    } else if !(1..=120).contains(&effective_timeout) {
        "invalid-timeout"
    } else if review.status.state != ServerState::Stopped {
        "failed"
    } else {
        "eligible-offline"
    };
    let report = json!({
        "format": "recode-mcp-personal-inspection@v1",
        "name": name,
        "project_root": review.root,
        "origin": "user",
        "transport": review.status.transport.map(|transport| transport.as_str()),
        "preflight": review.status.state.as_str(),
        "selection_preflight": selection_preflight,
        "error_code": review.status.error.as_ref().map(|error| error.code()),
        "startup_timeout_secs": effective_timeout,
        "fingerprint": review.fingerprint,
        "review_id": personal_review_id(Path::new(review.root), name, &review.fingerprint, timeout)?,
        "definition": review.def,
        "environment_values_checked": false,
        "servers_started": false,
        "agent_integration": false,
    });
    bounded_inspection(&report)
}

fn inspection_report(name: &str, review: &Review<'_>) -> Result<String> {
    let report = json!({
        "format": "recode-mcp-inspection@v1",
        "name": name,
        "project_root": review.root,
        "origin": review.status.origin.as_str(),
        "transport": review.status.transport.map(|transport| transport.as_str()),
        "preflight": review.status.state.as_str(),
        "error_code": review.status.error.as_ref().map(|error| error.code()),
        "fingerprint": review.fingerprint,
        "review_id": review.review_id,
        "definition": review.def,
        "environment_values_checked": false,
        "servers_started": false,
        "agent_integration": false,
    });
    bounded_inspection(&report)
}

fn bounded_inspection(report: &serde_json::Value) -> Result<String> {
    // Direction/control escapes can expand the JSON, so measure what will actually be written.
    let report = super::json_terminal_safe(&serde_json::to_string_pretty(&report)?);
    if report.len().saturating_add(1) > MAX_INSPECTION_BYTES {
        bail!("MCP inspection exceeds {MAX_INSPECTION_BYTES} bytes");
    }
    Ok(report)
}

fn approve(dirs: &Dirs, root: &Path, name: &str, expected: &str) -> Result<String> {
    let loaded = load(dirs, root)?;
    let review = review(&loaded, dirs, root, name, false)?;
    // Only a definition that fits the inspection output can be approved through this CLI.
    inspection_report(name, &review)?;
    let Review {
        root: root_text,
        status,
        fingerprint,
        review_id,
        ..
    } = review;
    if status.origin != Origin::Project {
        bail!("only project MCP servers use project approval");
    }
    if expected != review_id {
        bail!("MCP review ID does not match this project and definition; inspect it again");
    }
    match status.state {
        ServerState::AwaitingApproval if status.error.is_none() => {}
        ServerState::Stopped => {}
        ServerState::AwaitingApproval => bail!("could not read the MCP approvals file"),
        ServerState::Disabled => {
            bail!("enable the MCP server and inspect it again before approval")
        }
        ServerState::Failed => bail!("MCP server configuration failed preflight"),
        _ => bail!("MCP server is not in an approvable state"),
    }
    let approvals = Approvals::new(dirs.mcp_approvals_file());
    let already = approvals
        .is_approved(root, name, &fingerprint)
        .map_err(|error| anyhow::anyhow!("could not check MCP approval ({})", error.code()))?;
    if !already {
        approvals
            .approve(root, name, &fingerprint)
            .map_err(|error| anyhow::anyhow!("could not record MCP approval ({})", error.code()))?;
        let recorded = approvals
            .is_approved(root, name, &fingerprint)
            .map_err(|error| anyhow::anyhow!("could not verify MCP approval ({})", error.code()))?;
        if !recorded {
            bail!("MCP approval was not found after writing; inspect it before trying again");
        }
    }
    let report = json!({
        "format": "recode-mcp-approval-result@v1",
        "name": name,
        "project_root": root_text,
        "fingerprint": fingerprint,
        "review_id": review_id,
        "status": if already { "already_approved" } else { "approved" },
        "servers_started": false,
        "agent_integration": false,
    });
    Ok(serde_json::to_string_pretty(&report)?)
}

fn revoke(dirs: &Dirs, root: &Path, name: &str) -> Result<String> {
    let root_text = safe_context(root, name)?;
    let approvals = Approvals::new(dirs.mcp_approvals_file());
    let removed = approvals
        .revoke(root, name)
        .map_err(|error| anyhow::anyhow!("could not remove MCP approval ({})", error.code()))?;
    if removed {
        let remaining = approvals.list(root).map_err(|error| {
            anyhow::anyhow!("could not verify MCP revocation ({})", error.code())
        })?;
        if remaining.iter().any(|approval| approval.server == name) {
            bail!("MCP approval still exists; inspect it before trying again");
        }
    }
    let report = json!({
        "format": "recode-mcp-revocation-result@v1",
        "name": name,
        "project_root": root_text,
        "status": if removed { "revoked" } else { "not_found" },
        "running_servers_stopped": false,
        "agent_integration": false,
    });
    Ok(serde_json::to_string_pretty(&report)?)
}
