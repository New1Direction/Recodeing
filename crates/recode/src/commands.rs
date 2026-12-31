//! Every subcommand of `recode` and its arguments. What each one does is in the module of its name; the
//! match that starts it is in `main.rs`.

use super::pair::PairPresetArg;
use super::{
    ProviderArg, access, acp, bench_cli, ci_cli, cloud, compaction, config_sync, evaluation,
    github_cli, imorb, mcp, monitor, patch_review, plugin_cli, press, proof_cli, riff_cli,
    skill_review, team_cli, undo_cli, worktrees,
};
use clap::Subcommand;
use std::path::PathBuf;

#[derive(Subcommand)]
#[cfg_attr(
    not(feature = "dashboard"),
    allow(dead_code, reason = "only the dashboard reads its arguments")
)]
pub(super) enum Command {
    /// Print built-in integration capabilities as versioned JSON, without contacting a model.
    Capabilities,
    /// Show or choose how much the agent may do without asking, for the terminal and the dashboard.
    Access {
        /// A level, or `network` for the commands of the folder you are in.
        what: Option<access::What>,
        /// With `network`: whether they may use it. They stay in the sandbox.
        switch: Option<crate::folder_network::Switch>,
    },
    /// Open a local, single-session browser dashboard for a normal conversation.
    Dashboard {
        /// Project to work in (defaults to the current directory).
        #[arg(long, conflicts_with = "demo")]
        project: Option<PathBuf>,
        /// AI provider, selected explicitly.
        #[arg(long, value_enum, conflicts_with = "demo")]
        provider: Option<ProviderArg>,
        /// Model ID, or set RECODE_MODEL.
        #[arg(long, conflicts_with_all = ["mock", "demo"])]
        model: Option<String>,
        /// Two models of two providers together (`opus+neon` or `neon+opus`).
        #[arg(long, value_enum, conflicts_with_all = ["mock", "demo"])]
        pair: Option<PairPresetArg>,
        /// Use a local mock script instead of a provider.
        #[arg(long, conflicts_with = "demo")]
        mock: Option<PathBuf>,
        /// Run a self-contained scripted demonstration in a temporary project.
        #[arg(long)]
        demo: bool,
        /// Read one bounded editor-context JSON line from stdin, then wait for EOF.
        #[arg(long, conflicts_with = "demo")]
        editor_context_stdin: bool,
        /// Loopback port (0 chooses an available port).
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Exit the local listener when the single browser session ends.
        #[arg(long)]
        exit_after_session: bool,
    },
    /// Open the Recodeing desktop app (or a standalone browser window if not installed).
    #[command(visible_alias = "open")]
    Desktop {
        /// Project to work in (defaults to the current directory).
        #[arg(long, conflicts_with = "demo")]
        project: Option<PathBuf>,
        /// AI provider, selected explicitly.
        #[arg(long, value_enum, conflicts_with = "demo")]
        provider: Option<ProviderArg>,
        /// Model ID, or set RECODE_MODEL.
        #[arg(long, conflicts_with_all = ["mock", "demo"])]
        model: Option<String>,
        /// Two models of two providers together (`opus+neon` or `neon+opus`).
        #[arg(long, value_enum, conflicts_with_all = ["mock", "demo"])]
        pair: Option<PairPresetArg>,
        /// Use a local mock script instead of a provider.
        #[arg(long, conflicts_with = "demo")]
        mock: Option<PathBuf>,
        /// Run a self-contained scripted demonstration in a temporary project.
        #[arg(long)]
        demo: bool,
        /// Loopback port (0 chooses an available port).
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Exit the local listener when the single window session ends.
        #[arg(long)]
        exit_after_session: bool,
        /// Always open a standalone browser window instead of handing off to Recodeing.app on macOS.
        #[arg(long)]
        browser_window: bool,
    },
    /// Inspect, draft or apply a summary for an idle saved conversation.
    Compact {
        #[command(subcommand)]
        action: compaction::Action,
    },
    /// Compare completed project fixtures without running an agent or model.
    Evaluate {
        #[command(subcommand)]
        action: evaluation::Action,
    },
    /// Inspect configured MCP servers without starting them.
    Mcp {
        #[command(subcommand)]
        action: mcp::Action,
    },
    /// Install, inspect, grant capabilities to, reload, or remove full-stack plugins.
    Plugin {
        #[command(subcommand)]
        action: plugin_cli::Action,
    },
    /// Publish and serve Pressings: pages agents make, kept on this Mac with every version.
    Press {
        #[command(subcommand)]
        action: press::Action,
    },
    /// Inspect a proposed edit without contacting a model or changing files.
    Patch {
        #[command(subcommand)]
        action: patch_review::Action,
    },
    /// Review explicitly named project skill snapshots without starting an agent.
    Skills {
        #[command(subcommand)]
        action: skill_review::Action,
    },
    /// Sign in: use a Claude, ChatGPT or Gemini plan you are signed in to, or save an API key.
    Setup {
        /// List providers, keys and local model servers without asking anything.
        #[arg(long, conflicts_with = "auto")]
        check: bool,
        /// Connect the plans already signed in on this computer without asking anything; when no
        /// default is saved, the first one found becomes it. Exits 1 when none is found.
        #[arg(long)]
        auto: bool,
    },
    /// Update the `recode` CLI and (on macOS) Recodeing.app using the official SHA-256 verified installer.
    Update {
        /// Install a specific release tag (for example `v0.9.2`) instead of the latest release.
        #[arg(long)]
        version: Option<String>,
        /// Check whether a newer release is available and print the update command without modifying anything.
        #[arg(long)]
        check: bool,
        /// Mute startup update notices for the currently advertised release until a newer version ships.
        #[arg(long)]
        dismiss: bool,
    },
    /// Plan and control an explicitly configured ImOrb swarm.
    Imorb {
        #[command(subcommand)]
        action: imorb::Action,
    },
    /// Run headless cloud daemon (`serve`), inspect cloud readiness (`status`), or emit systemd units.
    Cloud(cloud::CloudArgs),
    /// Watch active sessions, bots, live tool calls, repeat failures, and disk usage in one TUI.
    Top(monitor::TopArgs),
    /// Print agent/tool status, Waybar JSON (`--bar`), or machine JSON (`--json`).
    Status(monitor::StatusArgs),
    /// List and prune managed `.recode/worktrees/` directories.
    Worktrees {
        #[command(subcommand)]
        action: worktrees::Action,
    },
    /// Sync `~/.config/recode` preferences, themes, skills, and MCP configs with Git (zero secrets).
    Config {
        #[command(subcommand)]
        action: config_sync::Action,
    },
    /// Git-native team governance (`.recode/settings.json`, SHA-256 trust, checked-in skills).
    Team(team_cli::TeamArgs),
    /// Scaffold or inspect `.github/workflows/recode.yml` (PR Proof Receipts + `@recode` comments).
    Github(github_cli::GithubArgs),
    /// Inspect GitHub Actions runs (`status`) or self-heal failing branch checks in the OS sandbox (`fix`).
    Ci(ci_cli::CiArgs),
    /// Build a verified PR Proof Receipt (diff SHA-256, test pass/fail, spend, secret scan, `--pr`).
    Proof(proof_cli::ProofArgs),
    /// Run the reproducible Cost & Token-Efficiency Benchmark (`--offline` or live `--provider`).
    Bench(bench_cli::BenchArgs),
    /// Serve the Agent Client Protocol on stdin and stdout, for editors such as Zed and T3 Code.
    Acp(acp::AcpArgs),
    /// List and read riffs, see which one a request matches, and see what riffs did in a take.
    Riffs(riff_cli::RiffsArgs),
    /// Take back the files a turn changed in this folder's project (`--list` shows the turns).
    Undo(undo_cli::UndoArgs),
    /// Put the files of the turn that was undone last forward again.
    Redo(undo_cli::RedoArgs),
}

// The map describes the full program.
#[cfg(all(test, feature = "full"))]
#[path = "feature_map_tests.rs"]
mod feature_map_tests;
