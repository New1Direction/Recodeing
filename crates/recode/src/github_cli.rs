//! Turnkey `@recode` GitHub Actions scaffolder & inspector (`recode github init | status`).
//!
//! Scaffolds `.github/workflows/recode.yml` so repositories get zero-API-key SHA-256 PR Proof
//! Receipts on every pull request plus spend-capped `@recode <task>` responses on Issues and PRs.

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Subcommand};
use recode_core::dollars::{Digits, dollars, micro_usd};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Args)]
pub(crate) struct GithubArgs {
    #[command(subcommand)]
    pub(crate) action: Action,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Write `.github/workflows/recode.yml` for PR Proof Receipts and `@recode` comment automation.
    Init {
        /// Repository root (defaults to current working directory).
        #[arg(long)]
        project: Option<PathBuf>,
        /// Hard spend ceiling per `@recode` or review run in USD.
        #[arg(long, default_value_t = 5.0)]
        max_usd: f64,
        /// Verification command (`auto` detects Cargo/npm/Go/pytest, or pass a custom shell command).
        #[arg(long, default_value = "auto")]
        verify: String,
        /// Default LLM provider for `@recode` comment responses (`anthropic`, `openai`, `gemini`, `deepseek`, `openrouter`).
        #[arg(long, default_value = "anthropic")]
        provider: String,
        /// Action git ref to pin (`main` or a release tag such as `v1.10.0`).
        #[arg(long, default_value = "main")]
        action_ref: String,
        /// Include an opt-in 1-attempt-per-SHA `autofix-ci` job on failed same-repo workflow runs.
        #[arg(long)]
        autofix_ci: bool,
        /// Overwrite an existing `.github/workflows/recode.yml`.
        #[arg(long)]
        force: bool,
    },
    /// Inspect `.github/workflows/recode.yml` and report active triggers and guardrails.
    Status {
        /// Repository root (defaults to current working directory).
        #[arg(long)]
        project: Option<PathBuf>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct GithubWorkflowStatus {
    pub(crate) project: String,
    pub(crate) workflow_path: String,
    pub(crate) present: bool,
    pub(crate) uses_recode_action: bool,
    pub(crate) pull_request_trigger: bool,
    pub(crate) comment_mention_trigger: bool,
    pub(crate) autofix_ci_trigger: bool,
    pub(crate) configured_max_usd: Option<String>,
    pub(crate) configured_provider: Option<String>,
}

fn resolve_project(project: Option<PathBuf>) -> Result<PathBuf> {
    let raw = match project {
        Some(p) => p,
        None => std::env::current_dir().context("cannot determine current directory")?,
    };
    Ok(std::fs::canonicalize(&raw).unwrap_or(raw))
}

fn provider_secret_env(provider: &str) -> (&'static str, &'static str) {
    match provider.trim().to_ascii_lowercase().as_str() {
        "openai" => ("OPENAI_API_KEY", "OPENAI_API_KEY"),
        "gemini" => ("GEMINI_API_KEY", "GEMINI_API_KEY"),
        "deepseek" => ("DEEPSEEK_API_KEY", "DEEPSEEK_API_KEY"),
        "openrouter" => ("OPENROUTER_API_KEY", "OPENROUTER_API_KEY"),
        _ => ("ANTHROPIC_API_KEY", "ANTHROPIC_API_KEY"),
    }
}

fn yaml_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// The ceiling as the workflow file holds it: a plain number, `7.50`, that the action reads. It is not
/// rounded, so the action keeps the ceiling that was asked for.
fn plain_dollars(max_usd: f64) -> Result<String> {
    let Some(micro) = micro_usd(max_usd).filter(|micro| (10_000..=1_000_000_000).contains(micro))
    else {
        bail!("--max-usd must be between 0.01 and 1000.00");
    };
    Ok(dollars(micro, Digits::Exact).replace(['$', ','], ""))
}

pub(crate) fn render_workflow_yaml(
    max_usd: f64,
    verify: &str,
    provider: &str,
    action_ref: &str,
    autofix_ci: bool,
) -> Result<String> {
    let max_usd = plain_dollars(max_usd)?;
    let clean_provider = provider.trim().to_ascii_lowercase();
    if !matches!(
        clean_provider.as_str(),
        "anthropic" | "openai" | "gemini" | "deepseek" | "openrouter"
    ) {
        bail!(
            "unsupported --provider '{provider}' (expected anthropic, openai, gemini, deepseek, or openrouter)"
        );
    }
    let clean_ref = action_ref.trim();
    if clean_ref.is_empty() || clean_ref.chars().any(char::is_whitespace) {
        bail!("--action-ref cannot be empty or contain whitespace");
    }
    let clean_verify = if verify.trim().is_empty() {
        "auto"
    } else {
        verify.trim()
    };
    let (env_key, secret_name) = provider_secret_env(&clean_provider);
    let verify_q = yaml_single_quote(clean_verify);
    let provider_q = yaml_single_quote(&clean_provider);
    let wf_run_trigger = if autofix_ci {
        "  workflow_run:\n    workflows: [\"CI\", \"combined-checks\"]\n    types: [completed]\n"
    } else {
        ""
    };
    let autofix_job = if autofix_ci {
        format!(
            "\n  autofix:\n\
    name: 'Self-Heal Failed CI (1-Attempt Guard)'\n\
    if: >-\n\
      github.event_name == 'workflow_run' &&\n\
      github.event.workflow_run.conclusion == 'failure' &&\n\
      github.event.workflow_run.head_repository.full_name == github.repository &&\n\
      !contains(github.event.workflow_run.head_commit.message, '[recode-autofix')\n\
    runs-on: ubuntu-latest\n\
    permissions:\n\
      contents: write\n\
      pull-requests: write\n\
      actions: read\n\
    steps:\n\
      - uses: actions/checkout@v4\n\
        with:\n\
          ref: ${{{{ github.event.workflow_run.head_branch }}}}\n\
          fetch-depth: 0\n\
      - name: Repair failed CI check (1-attempt-per-SHA circuit breaker)\n\
        uses: New1Direction/Recodeing@{clean_ref}\n\
        env:\n\
          {env_key}: ${{{{ secrets.{secret_name} }}}}\n\
        with:\n\
          mode: autofix-ci\n\
          provider: {provider_q}\n\
          max_usd: '{max_usd}'\n\
          verify_command: {verify_q}\n"
        )
    } else {
        String::new()
    };

    Ok(format!(
        "# Generated by `recode github init` — SHA-256 PR Proof Receipts + `@recode` Agent\n\
name: Recodeing\n\
\n\
on:\n\
  pull_request:\n\
    types: [opened, synchronize, reopened]\n\
  issue_comment:\n\
    types: [created]\n\
  pull_request_review_comment:\n\
    types: [created]\n\
{wf_run_trigger}\n\
concurrency:\n\
  group: recode-${{{{ github.workflow }}}}-${{{{ github.event.pull_request.number || github.event.issue.number || github.ref }}}}\n\
  cancel-in-progress: ${{{{ github.event_name == 'pull_request' }}}}\n\
\n\
jobs:\n\
  proof:\n\
    name: PR Proof Receipt\n\
    if: github.event_name == 'pull_request'\n\
    runs-on: ubuntu-latest\n\
    permissions:\n\
      contents: read\n\
      pull-requests: write\n\
    steps:\n\
      - uses: actions/checkout@v4\n\
        with:\n\
          fetch-depth: 0\n\
      - name: Verify diff & publish SHA-256 Proof Receipt\n\
        uses: New1Direction/Recodeing@{clean_ref}\n\
        with:\n\
          mode: proof\n\
          verify_command: {verify_q}\n\
          comment_on_pr: 'true'\n\
\n\
  respond:\n\
    name: '@recode Agent'\n\
    if: >-\n\
      (github.event_name == 'issue_comment' || github.event_name == 'pull_request_review_comment') &&\n\
      contains(github.event.comment.body, '@recode')\n\
    runs-on: ubuntu-latest\n\
    permissions:\n\
      contents: write\n\
      pull-requests: write\n\
      issues: write\n\
    steps:\n\
      - uses: actions/checkout@v4\n\
        with:\n\
          fetch-depth: 0\n\
      - name: Respond to @recode comment\n\
        uses: New1Direction/Recodeing@{clean_ref}\n\
        env:\n\
          {env_key}: ${{{{ secrets.{secret_name} }}}}\n\
        with:\n\
          mode: respond\n\
          provider: {provider_q}\n\
          max_usd: '{max_usd}'\n\
          verify_command: {verify_q}\n\
          allowed_associations: 'OWNER,MEMBER,COLLABORATOR'\n\
{autofix_job}",
    ))
}

/// Writes a file that a setup command makes in `project`, with the folders above it. An agent that worked there can have
/// left a link in the place of one of them, which is refused.
pub(crate) fn write_in(project: &Path, path: &Path, text: &str) -> Result<()> {
    recode_tools::write_bytes(project, path, text.as_bytes())
        .map_err(|why| anyhow!("failed to write {}: {why}", path.display()))
}

pub(crate) fn init_workflow(
    project: &Path,
    max_usd: f64,
    verify: &str,
    provider: &str,
    action_ref: &str,
    autofix_ci: bool,
    force: bool,
) -> Result<PathBuf> {
    let wf_path = project.join(".github/workflows/recode.yml");
    if wf_path.exists() && !force {
        bail!(
            "{} already exists; pass `--force` to overwrite it",
            wf_path.display()
        );
    }
    let yaml = render_workflow_yaml(max_usd, verify, provider, action_ref, autofix_ci)?;
    write_in(project, &wf_path, &yaml)?;
    Ok(wf_path)
}

fn extract_yaml_input(text: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            let val = rest.trim().trim_matches('\'').trim_matches('"').trim();
            if !val.is_empty() {
                return Some(val.to_owned());
            }
        }
    }
    None
}

pub(crate) fn inspect_workflow(project: &Path) -> GithubWorkflowStatus {
    let wf_path = project.join(".github").join("workflows").join("recode.yml");
    let Ok(raw) = std::fs::read_to_string(&wf_path) else {
        return GithubWorkflowStatus {
            project: project.display().to_string(),
            workflow_path: wf_path.display().to_string(),
            present: false,
            uses_recode_action: false,
            pull_request_trigger: false,
            comment_mention_trigger: false,
            autofix_ci_trigger: false,
            configured_max_usd: None,
            configured_provider: None,
        };
    };
    GithubWorkflowStatus {
        project: project.display().to_string(),
        workflow_path: wf_path.display().to_string(),
        present: true,
        uses_recode_action: raw.contains("New1Direction/Recodeing@"),
        pull_request_trigger: raw.contains("pull_request:"),
        comment_mention_trigger: raw.contains("issue_comment:") && raw.contains("@recode"),
        autofix_ci_trigger: raw.contains("autofix-ci"),
        configured_max_usd: extract_yaml_input(&raw, "max_usd"),
        configured_provider: extract_yaml_input(&raw, "provider"),
    }
}

pub(crate) fn run(args: GithubArgs) -> Result<()> {
    match args.action {
        Action::Init {
            project,
            max_usd,
            verify,
            provider,
            action_ref,
            autofix_ci,
            force,
        } => {
            let root = resolve_project(project)?;
            let wf_path = init_workflow(
                &root,
                max_usd,
                &verify,
                &provider,
                &action_ref,
                autofix_ci,
                force,
            )?;
            let (_, secret_name) = provider_secret_env(&provider);
            println!("Created GitHub Actions workflow: {}", wf_path.display());
            println!(
                "  - PR Proof Receipt: runs on every pull_request (zero LLM API key required)"
            );
            println!(
                "  - @recode Agent: responds to OWNER/MEMBER/COLLABORATOR `@recode <task>` comments (cap: ${})",
                plain_dollars(max_usd)?
            );
            println!(
                "  - Next step: add `{secret_name}` in GitHub -> Settings -> Secrets and variables -> Actions, then commit `.github/workflows/recode.yml`."
            );
            Ok(())
        }
        Action::Status { project, json } => {
            let root = resolve_project(project)?;
            let status = inspect_workflow(&root);
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else if !status.present {
                println!(
                    "Recodeing GitHub workflow: not configured ({})",
                    status.workflow_path
                );
                println!(
                    "Run `recode github init` to scaffold PR Proof Receipts and `@recode` comments."
                );
            } else {
                println!("Recodeing GitHub workflow: {}", status.workflow_path);
                println!(
                    "  Uses New1Direction/Recodeing: {}",
                    status.uses_recode_action
                );
                println!(
                    "  PR Proof Receipt trigger: {}",
                    status.pull_request_trigger
                );
                println!(
                    "  @recode comment trigger: {}",
                    status.comment_mention_trigger
                );
                println!("  Self-heal CI trigger: {}", status.autofix_ci_trigger);
                if let Some(cap) = &status.configured_max_usd {
                    println!("  Spend ceiling (max_usd): ${cap}");
                }
                if let Some(p) = &status.configured_provider {
                    println!("  Provider: {p}");
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_and_inspect_workflow_roundtrip() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let wf = init_workflow(
            tmp.path(),
            7.5,
            "cargo test",
            "openai",
            "v1.10.0",
            true,
            false,
        )
        .expect("init workflow");
        assert!(wf.is_file());
        let text = std::fs::read_to_string(&wf).expect("read yaml");
        assert!(text.contains("uses: New1Direction/Recodeing@v1.10.0"));
        assert!(text.contains("OPENAI_API_KEY: ${{ secrets.OPENAI_API_KEY }}"));
        assert!(text.contains("max_usd: '7.50'"));
        assert!(text.contains("mode: autofix-ci"));

        let second = init_workflow(tmp.path(), 5.0, "auto", "anthropic", "main", false, false);
        assert!(second.is_err(), "must refuse overwrite without --force");

        let status = inspect_workflow(tmp.path());
        assert!(status.present);
        assert!(status.uses_recode_action);
        assert!(status.pull_request_trigger);
        assert!(status.comment_mention_trigger);
        assert!(status.autofix_ci_trigger);
        assert_eq!(status.configured_max_usd.as_deref(), Some("7.50"));
        assert_eq!(status.configured_provider.as_deref(), Some("openai"));
    }

    #[test]
    fn a_ceiling_is_written_as_it_was_asked_for() {
        let written = |max_usd| {
            render_workflow_yaml(max_usd, "auto", "anthropic", "main", false)
                .map(|text| extract_yaml_input(&text, "max_usd").unwrap())
        };
        assert_eq!(written(5.0).unwrap(), "5.00");
        assert_eq!(
            written(0.015).unwrap(),
            "0.015",
            "two decimals made 0.01 or 0.02 of it"
        );
        assert_eq!(
            written(1000.0).unwrap(),
            "1000.00",
            "the action reads a plain number"
        );
        assert!(written(0.004).is_err(), "it was written as 0.00");
    }

    #[cfg(unix)]
    #[test]
    fn a_workflow_is_not_written_where_a_link_leads() {
        for place in [".github", ".github/workflows"] {
            let top = tempfile::tempdir().unwrap();
            let (project, outside) = (top.path().join("project"), top.path().join("outside"));
            std::fs::create_dir_all(project.join(place).parent().unwrap()).unwrap();
            std::fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, project.join(place)).unwrap();

            let made = init_workflow(&project, 5.0, "true", "openai", "v1.10.0", false, true);

            assert!(made.unwrap_err().to_string().contains("link"), "{place}");
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "{place}");
        }
    }
}
