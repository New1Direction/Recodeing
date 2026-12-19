//! Project-scoped MCP, `.recode/settings.json`, and toolbox-script trust inspection/grant/revoke.

use super::ProjectTrustAction;
use anyhow::{Context, Result, bail};
use recode_core::Coded;
use recode_core::paths::Dirs;
use recode_ext::settings;
use recode_mcp::ProjectTrust;
use serde_json::json;
use std::path::Path;

pub(super) fn project_trust(
    dirs: &Dirs,
    root: &Path,
    action: ProjectTrustAction,
) -> Result<String> {
    let id = ProjectTrust::review_id(root)
        .map_err(|error| anyhow::anyhow!("cannot review project MCP trust ({})", error.code()))?;
    let root_text = root.to_str().context("project path is not valid UTF-8")?;
    let trust = ProjectTrust::new(dirs.mcp_project_trust_file());
    let check = || {
        trust
            .is_trusted(root)
            .map_err(|error| anyhow::anyhow!("cannot check project MCP trust ({})", error.code()))
    };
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
    let (files, file_warnings) = crate::project_files::list(dirs, root);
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
            let file_grants = crate::project_files::matching(&files, &file_review_id)?;
            if review_id.as_ref().is_some_and(|given| *given != id) {
                bail!("project MCP trust review ID no longer matches; inspect it again");
            }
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
            files_changed = crate::project_files::grant(&trust, root, &file_grants)?;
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
    let project_files = crate::project_files::report(&trust, root, &files)?;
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

fn settings_state(text: Option<&str>, unreadable: bool, trusted: bool) -> &'static str {
    match (text, unreadable, trusted) {
        (_, true, _) => "unreadable",
        (None, false, _) => "no_file",
        (Some(_), false, true) => "trusted",
        (Some(_), false, false) => "untrusted",
    }
}
