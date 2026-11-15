//! Offline inspection of explicitly named skill snapshots.

use anyhow::{Context, Result};
use clap::Subcommand;
use std::io::Write;
use std::path::PathBuf;

#[derive(Subcommand)]
pub(super) enum Action {
    /// Show redacted snapshots and a review ID without starting an agent or program.
    Inspect {
        /// Project-relative paths ending in SKILL.md (one to eight).
        #[arg(required = true, num_args = 1..)]
        files: Vec<PathBuf>,
    },
}

pub(super) async fn run(action: Action) -> Result<()> {
    let root = std::env::current_dir().context("cannot locate the project directory")?;
    let Action::Inspect { files } = action;
    let report = recode_agent::inspect_skills(root, files).await?;
    let text = serde_json::to_string_pretty(&report)?;
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{}", super::json_terminal_safe(&text))
        .context("could not write the skill review")?;
    stdout.flush().context("could not write the skill review")?;
    Ok(())
}
