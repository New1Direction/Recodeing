//! The flags of `recode` itself. Those of a subcommand are in `commands.rs`, and the values that some
//! of them take are in `flags.rs`.

use crate::commands::Command;
use crate::flags::{
    BoothArg, BoothNetworkArg, CompactModeArg, GateArg, OutputFormatArg, ProviderArg,
};
use crate::pair::PairPresetArg;
use crate::{access, on_refusal, permissions, riff_cli, spend};
use anyhow::{Result, bail};
use clap::{ArgGroup, Parser};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    version,
    about = "An open-source coding agent you run on your own machine, with any model or AI plan",
    args_conflicts_with_subcommands = true,
    group(ArgGroup::new("helper_flags").args(["delegate_readonly", "delegate_edit"]).multiple(true)),
    group(ArgGroup::new("prompt_source").args(["prompt", "stream_input", "live_input"]).multiple(false))
)]
pub(crate) struct Args {
    #[command(subcommand)]
    pub(crate) command: Option<Command>,
    /// Run one prompt and exit. Without this, read prompts from stdin.
    #[arg(short = 'x', visible_short_alias = 'p', long)]
    pub(crate) prompt: Option<String>,
    /// Print format for -p/-x headless runs: text, json, or stream-json.
    #[arg(long, value_enum, default_value = "text")]
    pub(crate) output_format: OutputFormatArg,
    /// Read up to 16 queued text-only recode-line@v1 user messages from stdin until EOF.
    #[arg(long, conflicts_with_all = ["swarm", "eval", "list_takes", "search_takes", "rename_take", "export_take", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade", "fixture_dir"])]
    pub(crate) stream_input: bool,
    /// Run a live JSON session with queued text, questions, cut and idle shutdown.
    #[arg(long, requires = "stream_json", conflicts_with_all = ["swarm", "eval", "list_takes", "search_takes", "rename_take", "export_take", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade", "fixture_dir"])]
    pub(crate) live_input: bool,
    /// Emit recode-line@v1 JSON lines for one or more prompts.
    #[arg(long, requires = "prompt_source", conflicts_with = "swarm")]
    pub(crate) stream_json: bool,
    /// Emit incremental `stream_event` deltas with `--stream-json`.
    #[arg(long, requires = "stream_json")]
    pub(crate) partial_messages: bool,
    /// Enable extended thinking summaries and thinking output blocks.
    #[arg(long)]
    pub(crate) thinking: bool,
    /// Use the plain line-oriented REPL instead of the terminal UI.
    #[arg(long)]
    pub(crate) no_tui: bool,
    /// Model ID. Can also be set with RECODE_MODEL.
    #[arg(long, env = "RECODE_MODEL")]
    pub(crate) model: Option<String>,
    /// AI provider. Without it, the default chosen in `recode setup` (or found on the first run).
    #[arg(long, value_enum)]
    pub(crate) provider: Option<ProviderArg>,
    /// Two models of two providers together (`opus+neon` or `neon+opus`): sets lead, helper, escalation, `--verify-before-done`, and `--second-ear`.
    #[arg(long, value_enum, conflicts_with = "mock")]
    pub(crate) pair: Option<PairPresetArg>,
    /// Enable automatic cross-model Second Ear (`pr-brief`) diff review on the partner model after file edits.
    #[arg(long, env = "RECODE_SECOND_EAR", value_parser = crate::pair::yes_or_no)]
    pub(crate) second_ear: bool,
    /// Use a local recode-mock@v1 script instead of an AI provider.
    #[arg(long, value_name = "FILE")]
    pub(crate) mock: Option<PathBuf>,
    /// Command sandbox: required (fail closed; the default), auto (report fallback), or off.
    /// Without this flag, `booth.mode` in your own settings file decides, then the default.
    #[arg(long, value_enum)]
    pub(crate) booth: Option<BoothArg>,
    /// What commands inside the booth may reach: deny (no network; the default), loopback (this
    /// machine only; macOS only, elsewhere the run stops) or allow (the whole network). Without
    /// this flag, `booth.network` in your settings decides. Refused with `--booth off`.
    #[arg(long, value_enum, value_name = "NETWORK")]
    pub(crate) booth_network: Option<BoothNetworkArg>,
    /// Permissions: workspace (the default), ask, dev (workspace + safe dev command allowlist +
    /// secret-read deny), or free. Without this flag, `gate.mode` in your own settings file
    /// decides, then the default.
    #[arg(long, value_enum)]
    pub(crate) gate: Option<GateArg>,
    /// Autonomous sandboxed mode: enforces `--booth required`, free workspace execution,
    /// hard-denied secret reads (`~/.ssh`, `~/.aws`, `.env*`), and blocked `git push`.
    #[arg(long, conflicts_with_all = ["gate", "booth"])]
    pub(crate) full_auto: bool,
    /// Refuse `git push` and other commands that send commits away, across the entire session.
    #[arg(long)]
    pub(crate) no_push: bool,
    /// Refuse to read credential files (`~/.ssh`, `~/.aws`, `.env*`), as `dev` and `--full-auto` do.
    #[arg(long)]
    pub(crate) no_secret_reads: bool,
    /// Cap command output returned to the model (bytes; e.g. `6144` for 6 KiB), saving full redacted output to `~/.cache/recode/cmd-logs/`.
    #[arg(long, value_name = "BYTES", value_parser = clap::value_parser!(u64).range(512..))]
    pub(crate) max_output_bytes: Option<u64>,
    /// Block unbounded giant shell dumps (`env`, unpaged `find`/`git log -p`, `cat` on lockfiles) before execution.
    #[arg(long)]
    pub(crate) block_giant_dumps: bool,
    /// UltraSpeed mode: static cache-safe prompts, parallel/targeted tool hints, earlier compaction, and build-cache env propagation.
    #[arg(long)]
    pub(crate) ultraspeed: bool,
    /// How hard the model thinks on each step: low, medium, high, xhigh or max. Without it, the
    /// connection's own default applies (for `claude-agent`, Claude Code's). With `persistent`, GPT-6.3 Astra
    /// itself decides how long it works on a message, for up to 24 hours.
    #[arg(long, value_name = "LEVEL", value_parser = |s: &str| recode_core::Effort::parse(s).ok_or("expected low, medium, high, xhigh, max or persistent"))]
    pub(crate) effort: Option<recode_core::Effort>,
    /// Take these tools away for this run, such as `execute_command,delegate_*`. The model is not
    /// offered them, and a call of one is refused. A tool that your settings switch off stays off.
    #[arg(long, value_name = "NAMES", value_delimiter = ',')]
    pub(crate) without_tools: Vec<String>,
    /// Unplugged mode: a short prompt that describes and does not instruct, `execute_command` as
    /// the only built-in tool, a meter line after each step and a context file the model may
    /// edit. The gate, booth, spend ceiling and redaction still apply. See docs/UNPLUGGED.md.
    #[arg(long)]
    pub(crate) unplugged: bool,
    /// Require a passing targeted verification check after file edits before ending a turn.
    #[arg(long)]
    pub(crate) verify_before_done: bool,
    /// Snapshot SHA-256 digests of existing test/verifier files before a turn; restore tampered tests and block newly added skip markers.
    #[arg(long)]
    pub(crate) lock_tests: bool,
    /// Keep rolling: after each reply, run this check in the project folder with `sh -c`. While it
    /// fails, the end of its output goes back to the model and the turn goes on. See docs/REFERENCE.md.
    #[arg(long, value_name = "COMMAND", value_parser = |s: &str| (!s.trim().is_empty()).then(|| s.to_string()).ok_or("the check command is empty"), conflicts_with_all = ["swarm", "eval", "worktree_task", "worker_batch", "list_takes", "search_takes", "rename_take", "export_take", "swarm_inspect", "swarm_plan", "swarm_apply", "doctor", "fixture_list", "fixture_create", "fixture_grade", "fixture_dir"])]
    pub(crate) until: Option<String>,
    /// How long a keep-rolling turn may go on, in minutes. Default 120.
    #[arg(long, value_name = "MINUTES", requires = "until", value_parser = clap::value_parser!(u32).range(1..=1440))]
    pub(crate) until_minutes: Option<u32>,
    /// Run the `--until` check command inside the OS sandbox booth instead of unsandboxed on the host.
    #[arg(long, requires = "until")]
    pub(crate) until_sandboxed: bool,
    /// When the model declines a request, hand it to this model for the rest of the session: a
    /// connection (`deepseek`) or `connection/model`. Overrides `routing.on_refusal`.
    #[arg(long, value_name = "MODEL", value_parser = on_refusal::parse_flag)]
    pub(crate) on_refusal: Option<String>,
    /// Low-latency fast model for sub-agents and automatic context compaction.
    #[arg(long, value_name = "MODEL", env = "RECODE_FAST_MODEL")]
    pub(crate) fast_model: Option<String>,
    /// AI provider for `--fast-model` (defaults to `--provider`).
    #[arg(long, value_enum, value_name = "PROVIDER", requires = "fast_model")]
    pub(crate) fast_provider: Option<ProviderArg>,
    /// Send helpers to the connection's built-in fast Needle model when no helper model is chosen
    /// and settings name no `routing.channels.needle` (as `routing.needle` in settings does).
    #[arg(long)]
    pub(crate) needle: bool,
    /// Trigger automatic context compaction once usage reaches this percentage (30..=95).
    #[arg(long, value_name = "PCT", value_parser = clap::value_parser!(u8).range(30..=95))]
    pub(crate) compact_at: Option<u8>,
    /// Automatic context compaction strategy (`deterministic` zero-LLM pointer chapters, or `llm`).
    #[arg(long, value_enum, value_name = "MODE")]
    pub(crate) compact_mode: Option<CompactModeArg>,
    /// Override directory where Bitter-Lesson deterministic `.md` transcripts and `INDEX.md` are stored.
    #[arg(long, value_name = "DIR", env = "RECODE_MEMORY_DIR")]
    pub(crate) memory_dir: Option<PathBuf>,
    /// Start a named personal MCP server for this conversation (repeat for several).
    #[arg(long = "mcp-server", value_name = "NAME", conflicts_with_all = ["swarm", "eval", "list_takes", "search_takes", "rename_take", "export_take", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade", "fixture_dir"])]
    pub(crate) mcp_servers: Vec<String>,
    /// Bind each selected personal server to its inspected review ID, in selection order.
    #[arg(long = "mcp-review-id", value_name = "ID", requires = "mcp_servers")]
    pub(crate) mcp_review_ids: Vec<String>,
    /// Start a named, trusted and approved project MCP server (repeat for several).
    #[arg(long = "project-mcp-server", value_name = "NAME", conflicts_with_all = ["mcp_servers", "mcp_review_ids", "swarm", "eval", "list_takes", "search_takes", "rename_take", "export_take", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade", "fixture_dir"])]
    pub(crate) project_mcp_servers: Vec<String>,
    /// Let the normal agent or swarm roles batch reads across temporary local snapshots.
    #[arg(long, conflicts_with_all = ["list_takes", "export_take", "eval", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade"])]
    pub(crate) local_workers: bool,
    /// Allow up to three read-only helpers per turn, with an optional parallel batch.
    #[arg(long, requires = "max_requests", conflicts_with_all = ["swarm", "eval", "list_takes", "search_takes", "rename_take", "export_take", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade"])]
    pub(crate) delegate_readonly: bool,
    /// Allow a helper to propose edits in a temporary copy; the proposal is not applied.
    #[arg(long, requires = "max_requests", conflicts_with_all = ["swarm", "eval", "list_takes", "search_takes", "rename_take", "export_take", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade"])]
    pub(crate) delegate_edit: bool,
    /// Also allow two or three editable helpers to propose independent changes in parallel.
    #[arg(long, requires = "delegate_edit")]
    pub(crate) delegate_edit_parallel: bool,
    /// Let a helper run in the background while the agent keeps working; every report arrives
    /// before the turn ends.
    #[arg(long, requires = "helper_flags")]
    pub(crate) delegate_background: bool,
    /// Allow the agent to search saved conversation text in this project.
    #[arg(long, conflicts_with_all = ["swarm", "eval", "list_takes", "search_takes", "rename_take", "export_take", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade", "fixture_dir"])]
    pub(crate) allow_history_search: bool,
    /// Also allow the agent to read bounded pages of visible conversations in this project.
    #[arg(long, requires = "allow_history_search")]
    pub(crate) allow_history_read: bool,
    /// Resume a completed saved conversation by its take ID or unique prefix.
    #[arg(long, value_name = "TAKE_ID", conflicts_with = "no_save")]
    pub(crate) resume: Option<String>,
    /// Keep this conversation in memory only.
    #[arg(long)]
    pub(crate) no_save: bool,
    /// List up to 50 saved conversations, without contacting a model.
    #[arg(long, conflicts_with_all = ["prompt", "resume", "no_save"])]
    pub(crate) list_takes: bool,
    /// Search up to 50 saved conversations locally, using words and optional filters.
    #[arg(long, value_name = "QUERY", conflicts_with_all = ["prompt", "resume", "no_save", "list_takes", "export_take", "context_file", "swarm", "eval", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade", "fixture_dir", "local_workers"])]
    pub(crate) search_takes: Option<String>,
    /// Give a saved conversation a short title without contacting a model.
    #[arg(long, value_name = "TAKE_ID", requires = "title", conflicts_with_all = ["prompt", "resume", "no_save", "list_takes", "search_takes", "export_take", "context_file", "swarm", "eval", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade", "fixture_dir", "local_workers"])]
    pub(crate) rename_take: Option<String>,
    /// New single-line title for --rename-take, at most 256 UTF-8 bytes.
    #[arg(long, value_name = "TITLE", requires = "rename_take")]
    pub(crate) title: Option<String>,
    /// Print a saved conversation's text as a redacted Markdown transcript, without a model.
    #[arg(long, value_name = "TAKE_ID", conflicts_with_all = ["prompt", "resume", "no_save", "list_takes", "swarm", "eval", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor"])]
    pub(crate) export_take: Option<String>,
    /// Include a UTF-8 context file with a new conversation or swarm task.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["resume", "list_takes", "export_take", "eval", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor"])]
    pub(crate) context_file: Option<PathBuf>,
    /// Include a bounded text snapshot from a saved conversation in this project.
    #[arg(long, value_name = "TAKE_ID", conflicts_with_all = ["context_file", "resume", "eval", "list_takes", "search_takes", "rename_take", "export_take", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade", "fixture_dir"])]
    pub(crate) context_take: Option<String>,
    #[command(flatten)]
    pub(crate) riff_flags: riff_cli::RiffFlags,
    #[command(flatten)]
    pub(crate) spend: spend::SpendArgs,
    #[command(flatten)]
    pub(crate) access: access::AccessArgs,
    /// Select a project-relative SKILL.md for a new conversation (repeat up to eight times).
    #[arg(long = "skill", value_name = "FILE", conflicts_with_all = ["resume", "swarm", "eval", "list_takes", "search_takes", "rename_take", "export_take", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade", "fixture_dir"])]
    pub(crate) skill_files: Vec<PathBuf>,
    /// Discover and select all project skill candidates for a new conversation, up to eight.
    #[arg(long, conflicts_with_all = ["skill_files", "skill_review_id", "resume", "swarm", "eval", "list_takes", "search_takes", "rename_take", "export_take", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor", "fixture_list", "fixture_create", "fixture_grade", "fixture_dir"])]
    pub(crate) discover_skills: bool,
    /// Require selected skill snapshots to match an offline review ID.
    #[arg(long, value_name = "ID", requires = "skill_files")]
    pub(crate) skill_review_id: Option<String>,
    /// Run a bounded local team on a separate project copy. Requires -x.
    #[arg(long, requires = "prompt", conflicts_with = "resume")]
    pub(crate) swarm: bool,
    /// Existing parent for the private workspace (default: temp; home when running a check).
    #[arg(long, value_name = "DIR", requires = "swarm")]
    pub(crate) swarm_dir: Option<PathBuf>,
    /// Run one user-supplied check in a separate copy; OS sandbox is required.
    #[arg(long, value_name = "COMMAND", requires = "swarm")]
    pub(crate) swarm_check: Option<String>,
    /// Wall-clock timeout for each requested check, including VM startup (default: 120000 ms).
    #[arg(long, value_name = "MILLISECONDS", requires = "swarm_check", value_parser = clap::value_parser!(u64).range(1..=1_800_000))]
    pub(crate) swarm_check_timeout_ms: Option<u64>,
    /// Run the requested check in a pinned, disposable VM described by this configuration.
    #[arg(long, value_name = "CONFIG", requires = "swarm_check")]
    pub(crate) swarm_vm: Option<PathBuf>,
    /// Let the builder consider one reviewer report, then review the changes again.
    #[arg(long, requires = "swarm")]
    pub(crate) swarm_review_repair: bool,
    /// Maximum model calls shared across a swarm or conversation; higher values raise the normal turn limit.
    #[arg(long, value_name = "COUNT", value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) max_requests: Option<u32>,
    /// Largest output token cap sent with any one model request (default: 8192, or 128000 with
    /// `--effort persistent`).
    #[arg(long, value_name = "TOKENS", value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) output_per_request: Option<u32>,
    /// Limit the sum of output token caps requested across a run, without refunds.
    #[arg(long, value_name = "TOKENS", value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) max_requested_output: Option<u64>,
    /// Stop when user-declared per-request cost reservations exceed this amount (not a billing cap).
    #[arg(long, requires = "reserve_micro_usd_per_request", conflicts_with = "eval", value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) max_reserved_micro_usd: Option<u64>,
    /// Estimated micro-USD to reserve before every model request, without refunds.
    #[arg(long, requires = "max_reserved_micro_usd", conflicts_with = "eval", value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) reserve_micro_usd_per_request: Option<u64>,
    /// Compare a single builder and the swarm on three local file-editing fixtures.
    #[arg(long, conflicts_with_all = ["prompt", "resume", "list_takes", "swarm"])]
    pub(crate) eval: bool,
    /// Attempts per fixture and arm (1 to 5; default: 1).
    #[arg(long, requires = "eval", value_parser = clap::value_parser!(u32).range(1..=5))]
    pub(crate) eval_attempts: Option<u32>,
    /// Compare the agents on three small multi-file project fixtures.
    #[arg(long, requires = "eval", conflicts_with = "eval_vm")]
    pub(crate) eval_project: bool,
    /// Evaluate three compiled C exercises in a configured disposable VM with tcc.
    #[arg(long, requires = "eval", value_name = "CONFIG")]
    pub(crate) eval_vm: Option<PathBuf>,
    /// Print the evaluation report as JSON instead of a table.
    #[arg(long, requires = "eval")]
    pub(crate) eval_json: bool,
    /// Create a fresh multi-file comparison fixture for an external coding agent.
    #[arg(long, value_name = "CASE", requires = "fixture_dir", conflicts_with_all = ["fixture_grade", "prompt", "resume", "no_save", "list_takes", "export_take", "context_file", "swarm", "eval", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor"])]
    pub(crate) fixture_create: Option<String>,
    /// Grade a completed multi-file fixture without running a model.
    #[arg(long, value_name = "CASE", requires = "fixture_dir", conflicts_with_all = ["fixture_create", "prompt", "resume", "no_save", "list_takes", "export_take", "context_file", "swarm", "eval", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor"])]
    pub(crate) fixture_grade: Option<String>,
    /// List available multi-file comparison fixtures without contacting a model.
    #[arg(long, conflicts_with_all = ["fixture_create", "fixture_grade", "fixture_dir", "prompt", "resume", "no_save", "list_takes", "export_take", "context_file", "swarm", "eval", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor"])]
    pub(crate) fixture_list: bool,
    /// Directory to create or grade with --fixture-create or --fixture-grade.
    #[arg(long, value_name = "DIR")]
    pub(crate) fixture_dir: Option<PathBuf>,
    /// Inspect a swarm workspace's phase journal without contacting a model.
    #[arg(long, value_name = "DIR", conflicts_with_all = ["prompt", "resume", "list_takes", "swarm", "eval"])]
    pub(crate) swarm_inspect: Option<PathBuf>,
    /// Print the inspection as versioned JSON, including a redacted diff when available.
    #[arg(long, requires = "swarm_inspect")]
    pub(crate) swarm_inspect_json: bool,
    /// Review and verify a finished swarm proposal against the current project without writing it.
    #[arg(long, value_name = "DIR", conflicts_with_all = ["prompt", "resume", "list_takes", "swarm", "eval", "swarm_inspect", "swarm_apply", "doctor"])]
    pub(crate) swarm_plan: Option<PathBuf>,
    /// Print the reviewed plan as a versioned JSON handoff (contains project paths and diff).
    #[arg(long, requires = "swarm_plan")]
    pub(crate) swarm_plan_json: bool,
    /// Compare copied, unchanged baseline files with the current project during plan review.
    #[arg(long, requires = "swarm_plan", conflicts_with = "swarm_plan_json")]
    pub(crate) swarm_compare_context: bool,
    /// Print the copied-context comparison as JSON instead of the human-readable plan.
    #[arg(long, requires = "swarm_compare_context")]
    pub(crate) swarm_context_json: bool,
    /// Apply a previously reviewed plan to the current project; requires its exact plan ID.
    #[arg(long, value_name = "DIR", requires = "swarm_plan_id", conflicts_with_all = ["prompt", "resume", "list_takes", "swarm", "eval", "swarm_inspect", "swarm_plan", "doctor"])]
    pub(crate) swarm_apply: Option<PathBuf>,
    /// Plan ID printed by --swarm-plan.
    #[arg(long, value_name = "ID", requires = "swarm_apply")]
    pub(crate) swarm_plan_id: Option<String>,
    /// Require the passed host check to match the plan before applying it.
    #[arg(long, requires = "swarm_apply")]
    pub(crate) swarm_require_check_match: bool,
    /// Require copied, unchanged baseline files to match the current project before applying.
    #[arg(long, requires = "swarm_apply")]
    pub(crate) swarm_require_context_match: bool,
    /// Run a bounded read-only JSON batch against two local snapshot workers, without a model.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["prompt", "resume", "list_takes", "swarm", "eval", "swarm_inspect", "swarm_plan", "swarm_apply", "doctor"])]
    pub(crate) worker_batch: Option<PathBuf>,
    /// Maximum concurrent worker calls (1 to 4; default: 2).
    #[arg(long, requires = "worker_batch", value_parser = clap::value_parser!(u32).range(1..=4))]
    pub(crate) worker_parallelism: Option<u32>,
    /// Check local provider setup and sandbox capabilities without contacting a model.
    #[arg(long, conflicts_with_all = ["prompt", "resume", "list_takes", "swarm", "eval", "swarm_inspect"])]
    pub(crate) doctor: bool,
    /// Run one or more independent tasks concurrently in isolated `git worktree` checkouts.
    #[arg(long = "worktree-task", value_name = "PROMPT", action = clap::ArgAction::Append, conflicts_with_all = ["prompt", "resume", "list_takes", "swarm", "eval", "swarm_inspect", "swarm_plan", "swarm_apply", "worker_batch", "doctor"])]
    pub(crate) worktree_task: Vec<String>,
    /// Commit dirty worktree changes and sequentially merge worktree branches back into the current branch.
    #[arg(long, requires = "worktree_task")]
    pub(crate) worktree_merge: bool,
    /// Open a split-screen Visual QA / Testing Checklist pane backed by a Markdown file, enabling `checklist_read` and `checklist_update`.
    #[arg(long, value_name = "FILE")]
    pub(crate) checklist: Option<PathBuf>,
    /// Start an interactive MCP TUI bridge socket (`$RECODE_HOME/cache/run/tui-<pid>.sock`) so external agents can inspect and drive this TUI via `recode mcp serve --attach`.
    #[arg(long)]
    pub(crate) mcp: bool,
    /// Start the interactive MCP TUI bridge on an explicit Unix domain socket path.
    #[arg(long, value_name = "PATH")]
    pub(crate) mcp_socket: Option<PathBuf>,
}

impl Args {
    /// Settles what one flag means for another, and refuses what the parser cannot, before anything is
    /// read.
    pub(crate) fn settle(&mut self) -> Result<()> {
        self.access.apply(&mut self.gate, &mut self.booth);
        if matches!(self.output_format, OutputFormatArg::StreamJson) {
            if self.prompt.is_none() && !self.stream_input && !self.live_input {
                bail!(
                    "--output-format stream-json requires -p/-x, --stream-input, or --live-input"
                );
            }
            self.stream_json = true;
        }
        // A booth required on the command line is refused with MCP before anything is read; one
        // required by the settings file is checked once settings are loaded.
        if self.selects_mcp() && (self.full_auto || matches!(self.booth, Some(BoothArg::Required)))
        {
            bail!("--booth required cannot confine MCP servers; no server was started");
        }
        Ok(())
    }

    pub(crate) fn selects_mcp(&self) -> bool {
        !self.mcp_servers.is_empty() || !self.project_mcp_servers.is_empty()
    }

    /// The file of `--checklist`, in the project when it is named relative to it.
    pub(crate) fn checklist_in(&self, cwd: &Path) -> Option<PathBuf> {
        self.checklist
            .clone()
            .map(|p| if p.is_absolute() { p } else { cwd.join(p) })
    }

    pub(crate) fn blocks(&self) -> permissions::Blocks {
        permissions::Blocks {
            full_auto: self.full_auto,
            no_push: self.no_push,
            no_secret_reads: self.no_secret_reads,
            giant_dumps: self.block_giant_dumps,
        }
    }
}
