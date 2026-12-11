//! The typed settings tree.
//!
//! Settings are JSON (comments allowed) in up to three files, later ones winning key by key:
//! the user's `~/.config/recode/settings.json`, the project's `.recode/settings.json`, and flags.
//! Loading and merging files is `recode-ext`'s job; this module only defines the shape, the
//! defaults, and the merge rule, so every crate reads the same structure.
//!
//! Every field has a default. An empty file is a valid settings file.

use crate::error::CoreError;
use crate::event::Delivery;
use crate::gain::{Effort, Gain};
use crate::model::ModelRef;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// All settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub gain: GainSettings,
    pub routing: RoutingSettings,
    pub gate: GateSettings,
    pub booth: BoothSettings,
    pub bounce: BounceSettings,
    pub tools: ToolSettings,
    pub mcp: McpSettings,
    pub web: WebSettings,
    pub tape: TapeSettings,
    pub ui: UiSettings,
    pub limits: Limits,
    pub anthropic: AnthropicSettings,
    /// Named agent definitions. Key is the player's name.
    pub players: BTreeMap<String, Player>,
    /// Extra directories searched for riffs, after the built-in locations.
    pub riff_dirs: Vec<String>,
    /// Extra directories searched for rack tools.
    pub rack_dirs: Vec<String>,
    /// Pedals to load. Key is the pedal's name.
    pub pedals: BTreeMap<String, PedalConfig>,
}

impl Settings {
    /// Build settings from already-merged JSON. Unknown keys are ignored here; the loader reports
    /// them separately so a typo is visible without being fatal.
    pub fn from_value(value: Value) -> Result<Settings, CoreError> {
        serde_json::from_value(value).map_err(|e| CoreError::InvalidSettings(e.to_string()))
    }
}

/// Merge `overlay` into `base`. Objects merge key by key; anything else (including arrays) is
/// replaced whole. A `null` in the overlay removes the key.
pub fn merge_json(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Object(base_map), Value::Object(overlay_map)) => {
            for (key, value) in overlay_map {
                if value.is_null() {
                    base_map.remove(&key);
                } else if let Some(existing) = base_map.get_mut(&key) {
                    merge_json(existing, value);
                } else {
                    base_map.insert(key, value);
                }
            }
        }
        (base, overlay) => *base = overlay,
    }
}

// ---------------------------------------------------------------------------------------------
// Gain and routing
// ---------------------------------------------------------------------------------------------

/// Which model each gain position uses.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GainSettings {
    /// Gain for new takes.
    pub default: Gain,
    /// Overrides per gain name (`clean`, `warm`, `hot`, `overdrive`). Positions not listed use the
    /// built-in table for whichever connections have credentials.
    pub modes: BTreeMap<String, Route>,
}

/// A model plus how hard it should think.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Route {
    pub model: ModelRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
}

/// Where models live and which one each channel uses.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutingSettings {
    /// Named provider connections. Built-in names (`anthropic`, `openai`, `google`, `openrouter`,
    /// `local`) exist without being listed and can be overridden here.
    pub connections: BTreeMap<String, Connection>,
    /// A model per channel name: `ear` or `needle` (see `Channel::ROUTED`). Any other name is
    /// refused when settings load.
    pub channels: BTreeMap<String, Route>,
    /// Send helpers to the built-in Needle model of the session's connection when
    /// `channels.needle` names none. Off by default: helpers use the session's own model.
    pub needle: bool,
}

/// The wire format a connection speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConnectionKind {
    /// Anthropic Messages API.
    Anthropic,
    /// OpenAI Responses API.
    OpenaiResponses,
    /// OpenAI Chat Completions, and every server that imitates it (OpenRouter, Ollama, llama.cpp).
    OpenaiChat,
    /// Google Gemini `generateContent`.
    Gemini,
    /// A scripted provider for tests. Reads replies from a file.
    Mock,
}

/// One provider connection. Secrets are never stored here, only the name of the environment
/// variable that holds them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    pub kind: ConnectionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Name of the environment variable holding the API key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_env: Option<String>,
    /// Extra HTTP headers. Values may reference environment variables as `${NAME}`.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// For `mock`: path of the script file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// What a request costs on this connection, for models Recodeing's price table does not
    /// know, such as a local model. Without it their cost is unknown, and a spend ceiling stops
    /// the take after their first request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<ConnectionPrice>,
}

/// A connection's declared price, in micro-dollars (millionths of a dollar) per million tokens.
/// `0` for both says requests cost nothing, as on a model running on this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionPrice {
    pub input: u64,
    pub output: u64,
    /// Tokens read from the provider's cache. The `input` rate when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<u64>,
    /// Tokens written to the provider's cache. The `input` rate when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<u64>,
}

impl ConnectionPrice {
    /// The rates as a [`crate::model::Price`].
    pub fn price(&self) -> crate::model::Price {
        crate::model::Price {
            input: self.input,
            output: self.output,
            cache_read: self.cache_read.unwrap_or(self.input),
            cache_write: self.cache_write.unwrap_or(self.input),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Gate (permissions)
// ---------------------------------------------------------------------------------------------

/// How much the agent may do without asking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateMode {
    /// Ask before every tool that changes something. The default: someone who has not chosen a
    /// mode is asked. A run that cannot ask refuses those tools instead of waiting.
    #[default]
    Ask,
    /// Work freely inside the project roots; ask before writing outside them and before
    /// destructive or outward-facing commands.
    Workspace,
    /// Just act. A thin floor still applies: guarded files and hard-blocked commands.
    Free,
    /// No checks at all. For containers and throwaway machines.
    Bypass,
}

/// What a rule does when it matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleAction {
    Allow,
    Ask,
    Reject,
    /// Run the program named in `to` and let its exit status decide (0 allow, 1 ask, 2+ reject).
    Delegate,
}

/// One gate rule. Rules are checked in order; the first match decides.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GateRule {
    /// Glob over the tool name, for example `execute_command` or `mcp__*`.
    pub tool: String,
    /// Input fields that must match. Key is a field name; value is a glob, or `/regex/`, or a list
    /// of either (any may match).
    #[serde(default)]
    pub matches: BTreeMap<String, Value>,
    pub action: RuleAction,
    /// Limit the rule to the main agent (`main`) or to overdubs (`overdub`). Absent means both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// For `delegate`: the program to run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// For `reject`: what the model is told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// A program run at a point in the turn. JSON on stdin; exit status 2 (or `{"decision":"block"}`
/// on stdout) blocks; `{"additionalContext": "..."}` adds text for the model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hook {
    /// `UserPromptSubmit`, `PreToolUse`, `PostToolUse` or `Stop`.
    pub event: String,
    /// Regex over the tool name. Absent means every tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    pub command: String,
    #[serde(default = "default_hook_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_hook_timeout_ms() -> u64 {
    30_000
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GateSettings {
    pub mode: GateMode,
    pub rules: Vec<GateRule>,
    /// Globs of files the agent may never write, on top of the built-in list.
    pub guarded_files: Vec<String>,
    /// Globs removed from the built-in guarded list.
    pub unguarded_files: Vec<String>,
    pub hooks: Vec<Hook>,
    /// Hard-deny read-only file reads and searches targeting built-in or configured secret files.
    pub deny_secret_reads: bool,
    /// In `workspace` mode, auto-approve safe read-only/dev shell commands (`rg`, `fd`,
    /// `git status`, `git diff`, `cargo test`, etc.) while gating unrecognized or mutating commands.
    pub dev_allowlist: bool,
    /// Hard-block `git push` commands at the floor (such as under `--no-push` or `--full-auto`).
    pub block_git_push: bool,
    /// Hard-block unbounded giant shell output dumps (`env`, unpaged `find`/`git log -p`, `cat` on lockfiles).
    pub block_giant_dumps: bool,
}

impl Default for GateSettings {
    fn default() -> Self {
        Self {
            mode: GateMode::Ask,
            rules: Vec::new(),
            guarded_files: Vec::new(),
            unguarded_files: Vec::new(),
            hooks: Vec::new(),
            deny_secret_reads: false,
            dev_allowlist: false,
            block_git_push: false,
            block_giant_dumps: false,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Booth (sandbox)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoothMode {
    /// Commands run with your full user permissions.
    Off,
    /// Confine commands when the operating system can; say so and run unconfined when it cannot.
    Auto,
    /// Confine commands or refuse to run them. The default: a command never runs unconfined
    /// because the sandbox could not start.
    #[default]
    Required,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoothNetwork {
    /// No network at all.
    #[default]
    Deny,
    /// Only this machine.
    Loopback,
    Allow,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoothSettings {
    pub mode: BoothMode,
    pub network: BoothNetwork,
    /// Extra directories commands may write to, besides the project roots and the temp directory.
    pub writable: Vec<String>,
    /// Names of environment variables passed through to commands, on top of the built-in allowlist.
    pub env_allow: Vec<String>,
    /// Report workspace file additions, modifications, and deletions after `execute_command`.
    #[serde(default = "default_true")]
    pub report_shell_changes: bool,
    /// Keep `<project>/.git` read-only in the booth. Default: on where the booth can (macOS).
    #[serde(default = "crate::booth_platform::can_keep_git_read_only")]
    pub protect_git_dir: bool,
}

fn default_true() -> bool {
    true
}

impl Default for BoothSettings {
    fn default() -> Self {
        Self {
            mode: BoothMode::Required,
            network: BoothNetwork::Deny,
            writable: Vec::new(),
            env_allow: Vec::new(),
            report_shell_changes: true,
            protect_git_dir: crate::booth_platform::can_keep_git_read_only(),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Bounce, tools, MCP, web, tape, UI, limits
// ---------------------------------------------------------------------------------------------

/// How automatic context compaction compresses older turns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BounceMode {
    /// Zero-LLM deterministic chapter card with exact `take#seq` pointers (preserves raw truth & cache).
    #[default]
    Deterministic,
    /// Legacy LLM summarization of old turns.
    Llm,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BounceSettings {
    pub enabled: bool,
    /// Bounce when the last request used at least this share of the context window.
    pub threshold_percent: u8,
    /// Compaction strategy (`deterministic` pointer chapters vs `llm` summary).
    pub mode: BounceMode,
}

impl Default for BounceSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_percent: 90,
            mode: BounceMode::Deterministic,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolSettings {
    /// Globs of tool names to hide from the model. `builtin:<name>` targets a built-in only.
    pub disable: Vec<String>,
    /// If non-empty, only tools matching one of these globs are offered.
    pub enable: Vec<String>,
    /// Foreground time a command gets before it is moved to the background.
    pub command_yield_ms: u64,
    /// Bytes of command output kept from the start and from the end.
    pub output_head_bytes: u64,
    pub output_tail_bytes: u64,
    /// Optional tighter total cap (e.g. `6144` for 6 KiB) splitting 1/3 head + 2/3 tail and
    /// saving full redacted output to auto-pruned overflow logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_command_output_bytes: Option<u64>,
    /// Largest file `read_file` returns in one call.
    pub read_max_bytes: u64,
}

impl ToolSettings {
    /// Resolve `(head_bytes, tail_bytes)` command output budget, applying `max_command_output_bytes`
    /// when tighter than `output_head_bytes + output_tail_bytes`.
    pub fn effective_command_output_budget(&self) -> (usize, usize) {
        let base_head = usize::try_from(self.output_head_bytes).unwrap_or(usize::MAX);
        let base_tail = usize::try_from(self.output_tail_bytes).unwrap_or(usize::MAX);
        let Some(cap) = self.max_command_output_bytes else {
            return (base_head, base_tail);
        };
        let cap_usize = usize::try_from(cap.max(512)).unwrap_or(usize::MAX);
        if cap_usize < base_head.saturating_add(base_tail) {
            let head = cap_usize / 3;
            let tail = cap_usize.saturating_sub(head);
            (head, tail)
        } else {
            (base_head, base_tail)
        }
    }
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            disable: Vec::new(),
            enable: Vec::new(),
            command_yield_ms: 120_000,
            output_head_bytes: 16 * 1024,
            output_tail_bytes: 48 * 1024,
            max_command_output_bytes: None,
            read_max_bytes: 256 * 1024,
        }
    }
}

/// One MCP server. Either `command` (a local process speaking stdio) or `url` (streamable HTTP).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpServer {
    pub command: Option<String>,
    pub args: Vec<String>,
    /// Values may reference environment variables as `${NAME}` or `${NAME:-default}`.
    pub env: BTreeMap<String, String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    /// Globs of tool names to expose. Empty means all.
    pub include_tools: Vec<String>,
    pub disabled: bool,
    /// Offer this server's tools through `find_tools` instead of sending them all up front.
    pub deferred: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpSettings {
    pub servers: BTreeMap<String, McpServer>,
    /// Seconds to wait for a server to list its tools.
    pub startup_timeout_secs: Option<u64>,
}

/// Which service answers `search_web`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchBackend {
    /// Use the model provider's own search tool when the take's model has one; otherwise the
    /// tool reports that no search backend is configured.
    #[default]
    Provider,
    Brave,
    Tavily,
    Exa,
    Searxng,
    /// `search_web` is not offered.
    None,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebSettings {
    pub search: WebSearchBackend,
    /// Environment variable holding the search backend's key.
    pub search_key_env: Option<String>,
    /// Base URL, for `searxng`.
    pub search_url: Option<String>,
    /// Let `fetch_page` reach private and loopback addresses.
    pub allow_private_addresses: bool,
    /// Largest response body `fetch_page` downloads.
    pub fetch_max_bytes: u64,
}

impl Default for WebSettings {
    fn default() -> Self {
        Self {
            search: WebSearchBackend::Provider,
            search_key_env: None,
            search_url: None,
            allow_private_addresses: false,
            fetch_max_bytes: 5 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TapeSettings {
    /// Record every take to a `korg-ledger@v1` journal.
    pub enabled: bool,
    /// Replace secrets before anything is hashed or written (`korg-redact@v1`).
    pub redact: bool,
    /// Environment variable holding an HMAC key. With a key the chain is tamper-proof, not just
    /// tamper-evident.
    pub hmac_key_env: Option<String>,
}

impl Default for TapeSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            redact: true,
            hmac_key_env: None,
        }
    }
}

/// One key binding. `keys` is a chord sequence such as `ctrl+o` or `<leader> t n`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyBinding {
    pub keys: String,
    /// A board command id, for example `take.new`. Empty unbinds the keys.
    pub command: String,
}

/// A user-added model entry selectable in the dashboard and orchestrator roster.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomModelEntry {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    /// What `Enter` does while the agent is working.
    pub delivery: Delivery,
    pub show_thinking: bool,
    pub notifications: bool,
    pub sound: bool,
    /// The leader key for chords.
    pub leader: String,
    pub keymap: Vec<KeyBinding>,
    /// Active theme id (`builtin` or user/project file in `themes/`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Optional font preset override (`clean-sans`, `geometric`, `editorial`, `studio-mono`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// User-added custom model identifiers (for example `fable-5.2` or `gpt-6.2`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_models: Vec<CustomModelEntry>,
    /// Optional separate provider for delegated helpers / sub-agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_provider: Option<String>,
    /// Optional separate model for delegated helpers / sub-agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_model: Option<String>,
    /// Post-condition verification command ("auto" or shell command) run before returning editable diffs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_command: Option<String>,
    /// Bounded self-correction attempts when a post-condition check fails (1..=3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_max_retries: Option<u8>,
    /// Prefer running verification in Instant Linux Sandbox when available.
    pub verify_in_sandbox: bool,
    /// Optional escalation provider when a sub-agent fails post-conditions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation_provider: Option<String>,
    /// Optional escalation model (e.g. `fable-5.2` or `gpt-6.2`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation_model: Option<String>,
    /// Optional external CLI runtime (`claude` or `codex`) for delegated workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_cli_worker: Option<String>,
    /// Loopback Strands Decider HTTP URL (defaults to `http://127.0.0.1:8000/v1/systemone`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decider_url: Option<String>,
    /// Confidence threshold (0.50..=0.99) for `Auto` orchestrator routing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decider_threshold: Option<f64>,
    /// Recently opened project directories shown in the Dashboard workspace switcher.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_workspaces: Vec<String>,
    /// Last chosen provider from the dashboard Models panel (user settings only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<String>,
    /// Last chosen model identifier from the dashboard Models panel (user settings only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Days of inactivity before `recode worktrees prune` removes clean managed worktrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_auto_prune_days: Option<u16>,
    /// Check GitHub releases at most once every 24h in interactive sessions for newer versions.
    #[serde(default = "default_true")]
    pub check_updates: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            delivery: Delivery::PunchIn,
            show_thinking: true,
            notifications: true,
            sound: false,
            leader: "ctrl+x".to_string(),
            keymap: Vec::new(),
            theme: None,
            font: None,
            custom_models: Vec::new(),
            subagent_provider: None,
            subagent_model: None,
            verify_command: None,
            verify_max_retries: None,
            verify_in_sandbox: false,
            escalation_provider: None,
            escalation_model: None,
            external_cli_worker: None,
            decider_url: None,
            decider_threshold: None,
            recent_workspaces: Vec::new(),
            default_provider: None,
            default_model: None,
            worktree_auto_prune_days: None,
            check_updates: true,
        }
    }
}

/// Hard limits. The loop stops with a clear message when one is reached.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Model requests in one turn.
    pub max_steps: u32,
    /// Tool calls run at the same time.
    pub max_parallel_tools: u32,
    /// How deep overdubs may nest. `1` means the main agent may start overdubs and they may not.
    pub max_overdub_depth: u8,
    /// Milliseconds without a byte from the provider before a request is abandoned.
    pub idle_timeout_ms: u64,
    /// Stop a turn after this many identical failing tool calls in a row.
    pub max_identical_failures: u32,
    /// Spend ceiling for one take, in micro-dollars. `None` means no ceiling.
    pub max_cost_micro_usd: Option<u64>,
    /// Milliseconds the dashboard's Oracle and Librarian wait for a model's whole answer before
    /// abandoning it and answering from their local scan.
    pub dashboard_ask_timeout_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_steps: 200,
            max_parallel_tools: 8,
            max_overdub_depth: 1,
            idle_timeout_ms: 300_000,
            max_identical_failures: 3,
            max_cost_micro_usd: None,
            dashboard_ask_timeout_ms: 15_000,
        }
    }
}

/// Anthropic-specific provider settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnthropicThinkingMode {
    Adaptive,
    #[serde(alias = "enabled")]
    BudgetTokens,
    #[serde(alias = "disabled")]
    Off,
}

/// Thinking configuration for Anthropic Messages requests.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnthropicThinkingSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<AnthropicThinkingMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_tokens: Option<u32>,
}

/// Optional settings for Anthropic connections.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnthropicSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<AnthropicThinkingSettings>,
}

/// A named agent definition.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Player {
    /// One line shown in listings and to the model.
    pub description: String,
    /// `None` means the take's own model.
    pub model: Option<ModelRef>,
    pub effort: Option<Effort>,
    /// Added to the base system prompt, or replacing it when `replace_prompt` is set.
    pub instructions: String,
    pub replace_prompt: bool,
    /// Globs of tool names this player may use. `None` means every tool.
    pub tools: Option<Vec<String>>,
}

/// How to start one pedal.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PedalConfig {
    /// Program and arguments. The pedal speaks `recode-pedal@v1` on stdin and stdout.
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub disabled: bool,
    /// This definition replaces an earlier one of the same name: earlier in the same file, or in
    /// your settings file when this one is given on the command line. Without it, a second
    /// definition stops settings from loading.
    pub r#override: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_settings_are_valid_and_carry_defaults() {
        let settings = Settings::from_value(json!({})).unwrap();
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.gain.default, Gain::Warm);
        // Someone who has not chosen is asked before changes, and commands run in the booth.
        assert_eq!(settings.gate.mode, GateMode::Ask);
        assert_eq!(settings.booth.mode, BoothMode::Required);
        assert_eq!(GateMode::default(), GateMode::Ask);
        assert_eq!(BoothMode::default(), BoothMode::Required);
        assert_eq!(settings.bounce.threshold_percent, 90);
        assert!(settings.tape.enabled && settings.tape.redact);
        assert_eq!(settings.limits.max_overdub_depth, 1);
    }

    #[test]
    fn merge_is_deep_for_objects_and_whole_for_arrays() {
        let mut base =
            json!({"gate": {"mode": "ask", "guarded_files": ["a", "b"]}, "ui": {"sound": true}});
        merge_json(
            &mut base,
            json!({"gate": {"guarded_files": ["c"]}, "ui": null, "bounce": {"enabled": false}}),
        );
        assert_eq!(
            base,
            json!({"gate": {"mode": "ask", "guarded_files": ["c"]}, "bounce": {"enabled": false}})
        );
    }

    #[test]
    fn routes_and_connections_parse() {
        let settings = Settings::from_value(json!({
            "gain": {"default": "hot", "modes": {"hot": {"model": "anthropic/claude-opus-5-5", "effort": "xhigh"}}},
            "routing": {"connections": {"local": {"kind": "openai-chat", "base_url": "http://localhost:11434/v1"}}},
            "mcp": {"servers": {"files": {"command": "mcp-files", "args": ["--root", "."]}}}
        }))
        .unwrap();
        assert_eq!(settings.gain.default, Gain::Hot);
        let hot = &settings.gain.modes["hot"];
        assert_eq!(hot.model.connection, "anthropic");
        assert_eq!(hot.effort, Some(Effort::Xhigh));
        assert_eq!(
            settings.routing.connections["local"].kind,
            ConnectionKind::OpenaiChat
        );
        assert_eq!(settings.mcp.servers["files"].args, vec!["--root", "."]);
    }

    #[test]
    fn bad_values_are_reported() {
        let error = Settings::from_value(json!({"gate": {"mode": "yolo"}})).unwrap_err();
        assert!(matches!(error, CoreError::InvalidSettings(_)));
    }

    #[test]
    fn gate_rules_parse() {
        let settings = Settings::from_value(json!({
            "gate": {"rules": [
                {"tool": "execute_command", "matches": {"command": "git push*"}, "action": "ask"},
                {"tool": "mcp__*", "action": "allow", "context": "main"}
            ]}
        }))
        .unwrap();
        assert_eq!(settings.gate.rules.len(), 2);
        assert_eq!(settings.gate.rules[0].action, RuleAction::Ask);
        assert_eq!(settings.gate.rules[1].context.as_deref(), Some("main"));
    }

    #[test]
    fn anthropic_settings_parse() {
        let settings = Settings::from_value(json!({
            "anthropic": {
                "api_version": "2024-06-20",
                "thinking": {
                    "mode": "budget_tokens",
                    "budget_tokens": 2048
                }
            }
        }))
        .unwrap();
        assert_eq!(
            settings.anthropic.api_version.as_deref(),
            Some("2024-06-20")
        );
        let thinking = settings.anthropic.thinking.unwrap();
        assert_eq!(thinking.mode, Some(AnthropicThinkingMode::BudgetTokens));
        assert_eq!(thinking.budget_tokens, Some(2048));
    }

    #[test]
    fn gate_safety_flags_default_false_and_parse() {
        let defaults = Settings::default();
        assert!(!defaults.gate.deny_secret_reads);
        assert!(!defaults.gate.dev_allowlist);
        assert!(!defaults.gate.block_git_push);
        assert!(!defaults.gate.block_giant_dumps);

        let parsed = Settings::from_value(json!({
            "gate": {
                "mode": "workspace",
                "deny_secret_reads": true,
                "dev_allowlist": true,
                "block_git_push": true,
                "block_giant_dumps": true
            }
        }))
        .unwrap();
        assert_eq!(parsed.gate.mode, GateMode::Workspace);
        assert!(parsed.gate.deny_secret_reads);
        assert!(parsed.gate.dev_allowlist);
        assert!(parsed.gate.block_git_push);
        assert!(parsed.gate.block_giant_dumps);
    }

    #[test]
    fn command_output_budget_respects_tighter_cap_and_defaults() {
        let defaults = ToolSettings::default();
        assert_eq!(
            defaults.effective_command_output_budget(),
            (16 * 1024, 48 * 1024)
        );

        let capped = ToolSettings {
            max_command_output_bytes: Some(6144),
            ..ToolSettings::default()
        };
        assert_eq!(capped.effective_command_output_budget(), (2048, 4096));

        let tiny = ToolSettings {
            max_command_output_bytes: Some(128),
            ..ToolSettings::default()
        };
        let (h, t) = tiny.effective_command_output_budget();
        assert_eq!(h + t, 512);
    }

    #[test]
    fn booth_defaults_report_shell_changes_and_protect_git_where_the_booth_can() {
        let defaults = Settings::default();
        assert!(defaults.booth.report_shell_changes);
        assert_eq!(defaults.booth.protect_git_dir, cfg!(target_os = "macos"));

        let parsed = Settings::from_value(json!({
            "booth": {
                "report_shell_changes": false,
                "protect_git_dir": false
            }
        }))
        .unwrap();
        assert!(!parsed.booth.report_shell_changes);
        assert!(!parsed.booth.protect_git_dir);
    }

    #[test]
    fn an_explicit_free_gate_and_booth_off_are_read_as_written() {
        let parsed = Settings::from_value(json!({
            "gate": { "mode": "free" },
            "booth": { "mode": "off" }
        }))
        .unwrap();
        assert_eq!(parsed.gate.mode, GateMode::Free);
        assert_eq!(parsed.booth.mode, BoothMode::Off);
    }
}
