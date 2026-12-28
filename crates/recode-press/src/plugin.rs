//! Capability-gated full-stack plugins (`recode-plugin@v1`).
//!
//! A plugin is a versioned bundle of UI files plus a `plugin.json` manifest declaring the exact
//! capabilities it requests (`storage`, `reads:*`, `sessions:*`, `tools`, `schedules`,
//! `network:<host>`). Every bundle is content-addressed by a deterministic SHA-256 digest over all
//! files, and every approved capability grant is bound to `(plugin_id, bundle_sha256)`.
//!
//! Fail-closed invariant: installing or upgrading a plugin never auto-grants new capabilities; any
//! capability requested by the current bundle that was not approved for its digest is paused in
//! `pending_capabilities` until the owner explicitly approves it.

mod registry;

pub use registry::{PluginRegistry, pressing_plugin_manifest};

use crate::{PressError, files};
use recode_core::Coded;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Manifest schema identifier for Recodeing full-stack plugins.
pub const PLUGIN_SCHEMA: &str = "recode-plugin@v1";
/// Manifest file name inside a plugin bundle.
pub const MANIFEST_FILE: &str = "plugin.json";

const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const MAX_CAPABILITIES: usize = 32;
const MAX_TOOLS: usize = 32;
const MAX_SCHEDULES: usize = 16;

/// Known static capability tokens and human-readable descriptions shown on grant cards.
pub const KNOWN_CAPABILITIES: &[(&str, &str)] = &[
    (
        "storage",
        "private per-plugin SQLite key-value & document database with live SSE updates",
    ),
    (
        "reads:agents",
        "read active & recent conversations (title, project, model, state, tokens, cost)",
    ),
    (
        "reads:costs",
        "read aggregate token & USD spend totals by model and channel",
    ),
    (
        "reads:tools",
        "read recent tool runs, durations, and failure hotspots",
    ),
    (
        "reads:corrections",
        "read user-reported corrections in the current project",
    ),
    (
        "reads:worktrees",
        "read isolated worktree threads, diffs, and verification states",
    ),
    (
        "reads:inbox",
        "read pending human approvals, reviews, and alerts",
    ),
    (
        "sessions:read",
        "read current session metadata and workspace state",
    ),
    (
        "sessions:message",
        "send prompts or annotations into an active session",
    ),
    (
        "sessions:spawn",
        "dispatch new isolated worktree agent threads",
    ),
    (
        "tools",
        "register agent-callable tools (gated by recode-gate approvals)",
    ),
    ("schedules", "register recurring scheduled automation tasks"),
];

/// Errors produced when validating, installing, loading, or enforcing plugins.
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("invalid plugin manifest: {0}")]
    InvalidManifest(String),
    #[error("invalid plugin id `{0}`")]
    InvalidId(String),
    #[error("unknown or invalid capability `{0}`")]
    InvalidCapability(String),
    #[error("plugin `{0}` is not installed")]
    NotFound(String),
    #[error("capability `{capability}` is not granted to plugin `{plugin}`")]
    CapabilityDenied { plugin: String, capability: String },
    #[error("plugin `{0}` is disabled")]
    Disabled(String),
    #[error("plugin bundle exceeds safety limits: {0}")]
    Limit(String),
    #[error("plugin filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("plugin registry JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("plugin store error: {0}")]
    Store(String),
    #[error("pressing error: {0}")]
    Press(#[from] PressError),
}

impl Coded for PluginError {
    fn code(&self) -> &'static str {
        match self {
            Self::InvalidManifest(_) => "plugin_invalid_manifest",
            Self::InvalidId(_) => "plugin_invalid_id",
            Self::InvalidCapability(_) => "plugin_invalid_capability",
            Self::NotFound(_) => "plugin_not_found",
            Self::CapabilityDenied { .. } => "capability_not_granted",
            Self::Disabled(_) => "plugin_disabled",
            Self::Limit(_) => "plugin_limit",
            Self::Io(_) => "plugin_io",
            Self::Json(_) => "plugin_json",
            Self::Store(_) => "plugin_store",
            Self::Press(_) => "plugin_press",
        }
    }
}

/// Where a plugin's UI should mount inside the Recodeing dashboard.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginMount {
    #[default]
    RailItem,
    HomeCard,
    Route,
    InspectorTab,
}

/// UI surface declaration inside `plugin.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginUi {
    #[serde(default = "default_ui_entry")]
    pub entry: String,
    #[serde(default)]
    pub mount: PluginMount,
    #[serde(default)]
    pub default_height: Option<u32>,
}

fn default_ui_entry() -> String {
    "index.html".to_owned()
}

/// Agent-callable tool declared by a plugin (requires `tools` capability grant).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginToolDecl {
    pub name: String,
    pub description: String,
    #[serde(default = "default_tool_schema")]
    pub input_schema: Value,
    #[serde(default = "default_tool_effect")]
    pub effect: String,
}

fn default_tool_schema() -> Value {
    serde_json::json!({ "type": "object", "properties": {} })
}

fn default_tool_effect() -> String {
    "read_only".to_owned()
}

/// Recurring schedule declared by a plugin (requires `schedules` capability grant).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginScheduleDecl {
    pub name: String,
    pub cron: String,
    pub prompt: String,
}

/// Validated `plugin.json` manifest (`recode-plugin@v1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub schema: String,
    pub id: String,
    pub version: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub ui: Option<PluginUi>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub tools: Vec<PluginToolDecl>,
    #[serde(default)]
    pub schedules: Vec<PluginScheduleDecl>,
}

/// Where an installed plugin was loaded from (used by `reload`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginSource {
    LocalDir { path: PathBuf },
    Pressing { id: String, version: u32 },
}

/// Persisted record of one installed plugin and its hash-bound capability grants.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledPlugin {
    pub id: String,
    pub manifest: PluginManifest,
    pub bundle_sha256: String,
    pub source: PluginSource,
    pub enabled: bool,
    /// Capabilities approved by the owner for `approved_sha256`.
    #[serde(default)]
    pub approved_capabilities: Vec<String>,
    /// Exact bundle digest the approvals above are bound to.
    #[serde(default)]
    pub approved_sha256: Option<String>,
    pub installed_ms: i64,
    pub updated_ms: i64,
}

impl InstalledPlugin {
    /// Capabilities currently effective (approved AND bound to the active bundle digest AND still
    /// requested by the active manifest).
    pub fn effective_capabilities(&self) -> Vec<String> {
        if self.approved_sha256.as_deref() != Some(self.bundle_sha256.as_str()) {
            return Vec::new();
        }
        self.manifest
            .capabilities
            .iter()
            .filter(|cap| self.approved_capabilities.contains(cap))
            .cloned()
            .collect()
    }

    /// Capabilities requested by the active manifest that are NOT yet granted for this bundle hash.
    pub fn pending_capabilities(&self) -> Vec<String> {
        let effective = self.effective_capabilities();
        self.manifest
            .capabilities
            .iter()
            .filter(|cap| !effective.contains(cap))
            .cloned()
            .collect()
    }

    /// Whether this plugin currently holds `capability` (must be enabled AND hash-bound approved).
    pub fn has_capability(&self, capability: &str) -> bool {
        self.enabled
            && self.approved_sha256.as_deref() == Some(self.bundle_sha256.as_str())
            && self.manifest.capabilities.iter().any(|c| c == capability)
            && self.approved_capabilities.iter().any(|c| c == capability)
    }

    /// Network hosts (`https://<host>`) explicitly granted for the active bundle digest.
    pub fn allowed_network_hosts(&self) -> Vec<String> {
        self.effective_capabilities()
            .into_iter()
            .filter_map(|cap| cap.strip_prefix("network:").map(str::to_owned))
            .collect()
    }
}

/// Validates a plugin identifier (`a-z`, `0-9`, `.`, `_`, `-`, 2..=64 chars).
pub fn validate_plugin_id(id: &str) -> Result<(), PluginError> {
    let valid_chars = id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'));
    if id.len() < 2
        || id.len() > 64
        || !valid_chars
        || id.starts_with(['.', '-', '_'])
        || id.ends_with(['.', '-', '_'])
        || id.contains("..")
    {
        return Err(PluginError::InvalidId(id.to_owned()));
    }
    Ok(())
}

/// Validates and normalizes a capability token (`storage`, `reads:*`, `sessions:*`, `tools`,
/// `schedules`, or `network:<valid-hostname>`).
pub fn validate_capability(raw: &str) -> Result<String, PluginError> {
    let cap = raw.trim().to_ascii_lowercase();
    if KNOWN_CAPABILITIES.iter().any(|(name, _)| *name == cap) {
        return Ok(cap);
    }
    if let Some(host) = cap.strip_prefix("network:")
        && is_valid_network_host(host)
    {
        return Ok(format!("network:{host}"));
    }
    Err(PluginError::InvalidCapability(raw.to_owned()))
}

/// Human-readable description of a validated capability token.
pub fn describe_capability(cap: &str) -> String {
    if let Some((_, desc)) = KNOWN_CAPABILITIES.iter().find(|(name, _)| *name == cap) {
        return (*desc).to_owned();
    }
    if let Some(host) = cap.strip_prefix("network:") {
        return format!("outbound HTTPS requests to `{host}`");
    }
    format!("capability `{cap}`")
}

fn is_valid_network_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.contains("://") || host.contains('/') {
        return false;
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        return false;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    parts.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// Parses and strictly validates a `plugin.json` payload.
pub fn parse_manifest(bytes: &[u8]) -> Result<PluginManifest, PluginError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(PluginError::Limit(format!(
            "{MANIFEST_FILE} exceeds {MAX_MANIFEST_BYTES} bytes"
        )));
    }
    let mut manifest: PluginManifest = serde_json::from_slice(bytes)?;
    if manifest.schema != PLUGIN_SCHEMA {
        return Err(PluginError::InvalidManifest(format!(
            "schema must be `{PLUGIN_SCHEMA}`, got `{}`",
            manifest.schema
        )));
    }
    validate_plugin_id(&manifest.id)?;
    if manifest.version.trim().is_empty() || manifest.version.len() > 32 {
        return Err(PluginError::InvalidManifest(
            "version must be 1..=32 non-empty characters".to_owned(),
        ));
    }
    if manifest.title.trim().is_empty() || manifest.title.len() > 80 {
        return Err(PluginError::InvalidManifest(
            "title must be 1..=80 non-empty characters".to_owned(),
        ));
    }
    if manifest.capabilities.len() > MAX_CAPABILITIES {
        return Err(PluginError::Limit(format!(
            "at most {MAX_CAPABILITIES} capabilities allowed"
        )));
    }
    let mut normalized_caps = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in &manifest.capabilities {
        let cap = validate_capability(raw)?;
        if seen.insert(cap.clone()) {
            normalized_caps.push(cap);
        }
    }
    manifest.capabilities = normalized_caps;

    if let Some(ui) = &manifest.ui {
        files::validate_path(&ui.entry)
            .map_err(|e| PluginError::InvalidManifest(format!("invalid ui.entry: {e}")))?;
    }
    if manifest.tools.len() > MAX_TOOLS {
        return Err(PluginError::Limit(format!(
            "at most {MAX_TOOLS} tools allowed"
        )));
    }
    for tool in &manifest.tools {
        if tool.name.trim().is_empty()
            || tool.name.len() > 64
            || !tool
                .name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(PluginError::InvalidManifest(format!(
                "invalid tool name `{}` (use lowercase a-z, 0-9, _)",
                tool.name
            )));
        }
        if !matches!(
            tool.effect.as_str(),
            "read_only" | "idempotent" | "non_idempotent"
        ) {
            return Err(PluginError::InvalidManifest(format!(
                "invalid tool effect `{}`",
                tool.effect
            )));
        }
    }
    if manifest.schedules.len() > MAX_SCHEDULES {
        return Err(PluginError::Limit(format!(
            "at most {MAX_SCHEDULES} schedules allowed"
        )));
    }
    for sched in &manifest.schedules {
        if sched.name.trim().is_empty()
            || sched.cron.trim().is_empty()
            || sched.prompt.trim().is_empty()
        {
            return Err(PluginError::InvalidManifest(
                "schedule name, cron, and prompt must be non-empty".to_owned(),
            ));
        }
    }
    Ok(manifest)
}

/// Computes a deterministic SHA-256 hex digest over sorted `(rel_path, sha256(bytes))` entries.
pub fn compute_bundle_sha256(entries: &BTreeMap<String, Vec<u8>>) -> String {
    let mut top = Sha256::new();
    for (path, bytes) in entries {
        let file_hash = Sha256::digest(bytes);
        top.update(path.as_bytes());
        top.update(b"\0");
        top.update(file_hash);
        top.update(b"\n");
    }
    hex::encode(top.finalize())
}
