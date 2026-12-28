//! Git-native team governance (`recode team init | status | trust`).
//!
//! Lets one engineer check `.recode/settings.json` (spend caps, OS sandbox, secret-read guards,
//! no-push defaults) and `.agents/skills/*/SKILL.md` into Git so every teammate inherits the
//! team's guardrails on `git pull` with zero vendor cloud lock-in and SHA-256 trust review.

use crate::github_cli::write_in;
use crate::permissions;
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use recode_core::dollars::{Digits, dollars, micro_usd};
use recode_core::paths::{Dirs, project_settings_file};
use recode_ext::settings::{self, ProjectSettingsTrust};
use recode_mcp::trust::ProjectTrust;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Args)]
pub(crate) struct TeamArgs {
    #[command(subcommand)]
    pub(crate) action: Action,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum TeamGateArg {
    Ask,
    Dev,
    Workspace,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum TeamNetworkArg {
    Deny,
    Loopback,
    Allow,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Scaffold committed `.recode/settings.json`, `.recode/.gitignore`, and starter `.agents/skills/` for your team.
    Init {
        /// Repository root (defaults to current working directory).
        #[arg(long)]
        project: Option<PathBuf>,
        /// Hard spend cap per run in USD (enforced by Kani-verified recode-kernel).
        #[arg(long, default_value_t = 5.0)]
        max_usd: f64,
        /// Permission tier committed for teammates (`dev`, `ask`, or `workspace`).
        #[arg(long, value_enum, default_value_t = TeamGateArg::Dev)]
        gate: TeamGateArg,
        /// OS sandbox network policy (`deny`, `loopback`, or `allow`).
        #[arg(long, value_enum, default_value_t = TeamNetworkArg::Deny)]
        network: TeamNetworkArg,
        /// Overwrite an existing `.recode/settings.json`.
        #[arg(long)]
        force: bool,
    },
    /// Inspect committed team policy, SHA-256 trust state, held-back settings, and checked-in skills.
    Status {
        /// Repository root (defaults to current working directory).
        #[arg(long)]
        project: Option<PathBuf>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Review and record (or revoke) SHA-256 trust for this repository's `.recode/settings.json`.
    Trust {
        /// Repository root (defaults to current working directory).
        #[arg(long)]
        project: Option<PathBuf>,
        /// Revoke previously recorded trust for this repository.
        #[arg(long)]
        revoke: bool,
    },
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct TeamStatusReport {
    pub(crate) project: String,
    pub(crate) settings_path: String,
    pub(crate) settings_present: bool,
    pub(crate) review_id: Option<String>,
    pub(crate) trust: ProjectSettingsTrust,
    pub(crate) effective: EffectiveTeamPolicy,
    pub(crate) held_back: Vec<HeldBackEntry>,
    pub(crate) user_only_ignored: Vec<String>,
    pub(crate) skills: Vec<String>,
    pub(crate) mcp_config_present: bool,
    pub(crate) warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct EffectiveTeamPolicy {
    pub(crate) max_cost_micro_usd: Option<u64>,
    pub(crate) booth_mode: String,
    pub(crate) booth_network: String,
    pub(crate) gate_mode: String,
    pub(crate) dev_allowlist: bool,
    pub(crate) deny_secret_reads: bool,
    pub(crate) block_git_push: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct HeldBackEntry {
    pub(crate) key: String,
    pub(crate) what: String,
}

const RECODE_DIR_GITIGNORE: &str = "\
# Keep local runtime state and credentials out of Git; commit `.recode/settings.json` for your team.
worktrees/
*.db
*.db-*
.env
.env.*
*secret*
*token*
";

const STARTER_SKILL_MD: &str = "\
---
name: team-verify
description: Run repository checks and summarize verified results before finishing any edit.
---

# Team Verify Workflow

1. Keep edits scoped to the requested task and preserve existing style conventions.
2. Run the repository's build, lint, and test checks inside the OS sandbox before replying.
3. Never commit secrets, `.env` files, or credentials.
4. When ready to open a PR, generate a verified proof receipt with `recode proof --verify auto --pr`.
";

fn resolve_project(project: Option<PathBuf>) -> Result<PathBuf> {
    let raw = match project {
        Some(p) => p,
        None => std::env::current_dir().context("cannot determine current directory")?,
    };
    Ok(std::fs::canonicalize(&raw).unwrap_or(raw))
}

fn discover_repo_skills(project: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for root in [".agents/skills", ".recode/skills"] {
        let dir = project.join(root);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let skill_file = path.join("SKILL.md");
            if skill_file.is_file()
                && let Ok(rel) = skill_file.strip_prefix(project)
            {
                found.push(rel.display().to_string());
            }
        }
    }
    found.sort();
    found
}

fn render_team_settings_jsonc(
    max_micro_usd: u64,
    gate: TeamGateArg,
    network: TeamNetworkArg,
) -> String {
    let (gate_mode, dev_allowlist) = match gate {
        TeamGateArg::Ask => ("ask", false),
        TeamGateArg::Dev => ("workspace", true),
        TeamGateArg::Workspace => ("workspace", false),
    };
    let booth_network = match network {
        TeamNetworkArg::Deny => "deny",
        TeamNetworkArg::Loopback => "loopback",
        TeamNetworkArg::Allow => "allow",
    };
    format!(
        "// Git-native Recodeing team policy (commit this file so every teammate inherits it on `git pull`).\n\
// Stricter limits apply automatically; any hooks or looser permissions wait for explicit `recode team trust`.\n\
{{\n\
  \"gate\": {{\n\
    \"mode\": \"{gate_mode}\",\n\
    \"dev_allowlist\": {dev_allowlist},\n\
    \"deny_secret_reads\": true,\n\
    \"block_git_push\": true,\n\
    \"block_giant_dumps\": true\n\
  }},\n\
  \"booth\": {{\n\
    \"mode\": \"required\",\n\
    \"network\": \"{booth_network}\",\n\
    \"report_shell_changes\": true\n\
  }},\n\
  \"limits\": {{\n\
    \"max_cost_micro_usd\": {max_micro_usd}\n\
  }}\n\
}}\n"
    )
}

pub(crate) fn init_team(
    project: &Path,
    max_usd: f64,
    gate: TeamGateArg,
    network: TeamNetworkArg,
    force: bool,
) -> Result<Vec<PathBuf>> {
    let Some(max_micro_usd) = Some(max_usd)
        .filter(|usd| *usd > 0.0 && usd.is_finite())
        .and_then(|usd| micro_usd(usd.clamp(0.10, 500.0)))
    else {
        bail!("--max-usd must be a positive number (for example 5.0)");
    };
    let settings_path = project_settings_file(project);
    if settings_path.exists() && !force {
        bail!(
            "{} already exists (pass --force to overwrite)",
            settings_path.display()
        );
    }
    let mut created = Vec::new();

    let jsonc = render_team_settings_jsonc(max_micro_usd, gate, network);
    write_in(project, &settings_path, &jsonc)?;
    created.push(settings_path);

    let gitignore_path = project.join(".recode").join(".gitignore");
    if !gitignore_path.exists() {
        write_in(project, &gitignore_path, RECODE_DIR_GITIGNORE)?;
        created.push(gitignore_path);
    }

    if discover_repo_skills(project).is_empty() {
        let skill_path = project.join(".agents/skills/team-verify/SKILL.md");
        write_in(project, &skill_path, STARTER_SKILL_MD)?;
        created.push(skill_path);
    }

    Ok(created)
}

pub(crate) fn collect_status(dirs: &Dirs, project: &Path) -> Result<TeamStatusReport> {
    let settings_path = project_settings_file(project);
    let settings_present = settings_path.is_file();
    let loaded = settings::load(dirs, Some(project), None)
        .context("could not load Recodeing settings for this project")?;
    let warnings: Vec<String> = loaded.warnings.iter().map(|w| w.message.clone()).collect();
    let review_id = loaded
        .project_text()
        .and_then(|text| ProjectTrust::settings_review_id(project, text.as_bytes()).ok());
    let applied = recode_mcp::trust::applied_settings(dirs, project, &loaded)
        .context("could not evaluate project settings trust")?;
    let s = &applied.settings;
    let modes = permissions::without_flags(&loaded, s)?;
    let effective = EffectiveTeamPolicy {
        max_cost_micro_usd: s.limits.max_cost_micro_usd,
        booth_mode: modes.booth.label().into(),
        booth_network: permissions::network_label(modes.network).into(),
        gate_mode: modes.gate.label().into(),
        dev_allowlist: s.gate.dev_allowlist,
        deny_secret_reads: s.gate.deny_secret_reads,
        block_git_push: s.gate.block_git_push,
    };
    let held_back = applied
        .held_back
        .iter()
        .map(|h| HeldBackEntry {
            key: h.key.clone(),
            what: h.what.clone(),
        })
        .collect();
    let mcp_config_present =
        project.join(".recode").join("mcp.json").is_file() || project.join(".mcp.json").is_file();

    Ok(TeamStatusReport {
        project: project.display().to_string(),
        settings_path: settings_path.display().to_string(),
        settings_present,
        review_id,
        trust: applied.trust,
        effective,
        held_back,
        user_only_ignored: applied.user_only,
        skills: discover_repo_skills(project),
        mcp_config_present,
        warnings,
    })
}

pub(crate) fn run(args: TeamArgs) -> Result<()> {
    let dirs = Dirs::from_env().context("cannot resolve Recodeing directories")?;
    match args.action {
        Action::Init {
            project,
            max_usd,
            gate,
            network,
            force,
        } => {
            let root = resolve_project(project)?;
            let created = init_team(&root, max_usd, gate, network, force)?;
            println!("Initialized Git-native Recodeing team policy:");
            for p in &created {
                println!("  + {}", p.display());
            }
            println!("\nNext steps:");
            println!(
                "  1. Commit `.recode/settings.json`, `.recode/.gitignore`, and `.agents/skills/` to Git."
            );
            println!(
                "  2. Every teammate inherits these guardrails automatically on `git pull` (zero cloud lock-in)."
            );
            println!(
                "  3. Inspect or trust anytime with `recode team status` / `recode team trust`."
            );
            Ok(())
        }
        Action::Status { project, json } => {
            let root = resolve_project(project)?;
            let report = collect_status(&dirs, &root)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
                return Ok(());
            }
            println!("Recodeing Git-Native Team Policy");
            println!("  Project:     {}", report.project);
            println!(
                "  Policy file: {} ({})",
                report.settings_path,
                if report.settings_present {
                    "present"
                } else {
                    "missing — run `recode team init`"
                }
            );
            println!("  Trust state: {:?}", report.trust);
            if let Some(id) = &report.review_id {
                println!("  SHA-256 ID:  {id}");
            }
            println!(
                "  Spend cap:   {}",
                report
                    .effective
                    .max_cost_micro_usd
                    .map(|cap| dollars(cap, Digits::Exact))
                    .unwrap_or_else(|| "none".into())
            );
            println!(
                "  OS Sandbox:  mode={} · network={}",
                report.effective.booth_mode, report.effective.booth_network
            );
            println!(
                "  Gate:        mode={} · dev_allowlist={} · deny_secret_reads={} · block_git_push={}",
                report.effective.gate_mode,
                report.effective.dev_allowlist,
                report.effective.deny_secret_reads,
                report.effective.block_git_push
            );
            println!(
                "  Skills:      {}",
                if report.skills.is_empty() {
                    "none checked into Git".into()
                } else {
                    report.skills.join(", ")
                }
            );
            if !report.held_back.is_empty() {
                println!("  Held back (awaiting `recode team trust`):");
                for h in &report.held_back {
                    println!("    - {}: {}", h.key, h.what);
                }
            }
            for w in &report.warnings {
                println!("  Warning:     {w}");
            }
            Ok(())
        }
        Action::Trust { project, revoke } => {
            let root = resolve_project(project)?;
            let trust = ProjectTrust::new(dirs.mcp_project_trust_file());
            if revoke {
                let removed = trust
                    .revoke_settings(&root)
                    .context("could not revoke project settings trust")?;
                if removed {
                    println!("Revoked settings trust for {}", root.display());
                } else {
                    println!("No recorded settings trust found for {}", root.display());
                }
                return Ok(());
            }
            let settings_path = project_settings_file(&root);
            if !settings_path.is_file() {
                bail!(
                    "no {} found — run `recode team init` first",
                    settings_path.display()
                );
            }
            let bytes = std::fs::read(&settings_path)
                .with_context(|| format!("could not read {}", settings_path.display()))?;
            let id = ProjectTrust::settings_review_id(&root, &bytes)
                .context("could not hash project settings")?;
            trust
                .grant_settings(&root, &bytes)
                .context("could not record project settings trust")?;
            println!("Trusted {} (review ID: {id})", settings_path.display());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_ext::settings::ProjectSettingsTrust;

    #[test]
    fn team_init_writes_valid_settings_and_trust_roundtrips() {
        let tmp = tempfile::tempdir().unwrap();
        // Trust needs the canonical path; on macOS the temporary folder is behind a symlink.
        let tmp_root = tmp.path().canonicalize().unwrap();
        let project = tmp_root.join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let root = tmp_root.join("recode-home");
        let dirs = Dirs {
            home: root.clone(),
            config: root.join("config"),
            data: root.join("data"),
            cache: root.join("cache"),
        };

        let created =
            init_team(&project, 7.5, TeamGateArg::Dev, TeamNetworkArg::Deny, false).unwrap();
        assert!(created.iter().any(|p| p.ends_with(".recode/settings.json")));
        assert!(created.iter().any(|p| p.ends_with("SKILL.md")));

        // Zero warnings when parsed through recode-ext::settings, and stricter cap applies immediately.
        let status = collect_status(&dirs, &project).unwrap();
        assert!(status.settings_present);
        assert!(
            status.warnings.is_empty(),
            "unexpected warnings: {:?}",
            status.warnings
        );
        assert_eq!(status.effective.max_cost_micro_usd, Some(7_500_000));
        assert_eq!(status.effective.booth_mode, "required");
        assert_eq!(status.effective.booth_network, "deny");
        // The project's file asked for a mode, but only the person's own settings can choose one.
        assert_eq!(status.effective.gate_mode, "workspace");
        std::fs::create_dir_all(&dirs.config).unwrap();
        let own = dirs.config.join("settings.json");
        std::fs::write(&own, r#"{"gate":{"mode":"ask"},"booth":{"mode":"off"}}"#).unwrap();
        let chosen = collect_status(&dirs, &project).unwrap().effective;
        assert_eq!((&*chosen.gate_mode, &*chosen.booth_mode), ("ask", "off"));
        std::fs::remove_file(own).unwrap();
        assert!(status.effective.deny_secret_reads);
        assert!(status.effective.block_git_push);
        assert_eq!(status.trust, ProjectSettingsTrust::NotTrusted);
        assert_eq!(status.skills, vec![".agents/skills/team-verify/SKILL.md"]);

        // Granting SHA-256 trust flips state cleanly to Trusted, then revoke flips it back.
        let bytes = std::fs::read(project_settings_file(&project)).unwrap();
        let store = ProjectTrust::new(dirs.mcp_project_trust_file());
        store.grant_settings(&project, &bytes).unwrap();
        assert_eq!(
            collect_status(&dirs, &project).unwrap().trust,
            ProjectSettingsTrust::Trusted
        );
        assert!(store.revoke_settings(&project).unwrap());
        assert_eq!(
            collect_status(&dirs, &project).unwrap().trust,
            ProjectSettingsTrust::NotTrusted
        );
    }

    #[cfg(unix)]
    #[test]
    fn nothing_for_a_team_is_written_where_a_link_leads() {
        for place in [".recode", ".agents", ".agents/skills"] {
            let top = tempfile::tempdir().unwrap();
            let (project, outside) = (top.path().join("project"), top.path().join("outside"));
            std::fs::create_dir_all(project.join(place).parent().unwrap()).unwrap();
            std::fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, project.join(place)).unwrap();

            let made = init_team(&project, 5.0, TeamGateArg::Ask, TeamNetworkArg::Deny, true);

            assert!(made.unwrap_err().to_string().contains("link"), "{place}");
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "{place}");
        }
    }
}
