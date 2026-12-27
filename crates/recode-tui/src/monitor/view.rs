//! What the monitor shows, as data. `recode status --json` prints it.

use serde::Serialize;

/// Compact row for an active or recent take in `recode top`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MonitorAgentRow {
    pub take_id: String,
    pub title: String,
    pub project: String,
    pub model: String,
    pub state: String,
    pub updated_ms: i64,
    pub tokens_label: String,
    pub cost_label: String,
    pub cache_hit_label: String,
}

/// Compact spend and prompt-cache row per model call channel (`main`, `helper`, etc.).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MonitorChannelSpendRow {
    pub channel: String,
    pub calls: u64,
    pub cost_label: String,
    pub cache_hit_label: String,
}

/// Aggregated spend and cache hit summary for `recode top` and status bars.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MonitorCostSummary {
    pub total_cost_label: String,
    pub recent_1h_cost_label: String,
    pub cache_hit_pct: Option<u8>,
    pub cache_hit_label: String,
    pub by_channel: Vec<MonitorChannelSpendRow>,
}

impl Default for MonitorCostSummary {
    fn default() -> Self {
        Self {
            total_cost_label: "—".to_string(),
            recent_1h_cost_label: "—".to_string(),
            cache_hit_pct: None,
            cache_hit_label: "—".to_string(),
            by_channel: Vec::new(),
        }
    }
}

/// Active bot run row in `recode top`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MonitorBotRow {
    pub bot_name: String,
    pub kind: String,
    pub state: String,
    pub project: String,
    pub pid: Option<i64>,
    pub started_at_ms: i64,
    pub note: String,
}

/// Recent or open tool invocation row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MonitorToolRow {
    pub tool: String,
    pub outcome: String,
    pub duration_ms: Option<i64>,
    pub take_id: String,
    pub intent_ms: i64,
}

/// Repeat failure hotspot row aggregated per tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MonitorFailureRow {
    pub tool: String,
    pub failures: u64,
    pub total_calls: u64,
    pub last_failed_ms: i64,
}

/// Named local storage bucket so ballooning directories stand out immediately.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MonitorStorageBucket {
    pub label: String,
    pub path: String,
    pub bytes: u64,
    pub truncated: bool,
    pub note: String,
}

/// Managed worktree row shown in storage/worktrees pane.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MonitorWorktreeRow {
    pub name: String,
    pub project: String,
    pub branch: String,
    pub bytes: u64,
    pub truncated: bool,
    pub age_days: Option<u64>,
    pub dirty: bool,
    pub merged: bool,
}

/// Complete view model shared by `recode top`, `recode status`, and `recode status --bar`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MonitorView {
    pub generated_ms: i64,
    pub theme_id: String,
    pub telemetry: String,
    pub active_runs: u64,
    /// `None` when there are bots that could not be read.
    pub active_bots: Option<u64>,
    pub open_tool_calls: u64,
    pub total_tool_failures: u64,
    pub agents: Vec<MonitorAgentRow>,
    pub bots: Vec<MonitorBotRow>,
    pub recent_tools: Vec<MonitorToolRow>,
    pub failure_hotspots: Vec<MonitorFailureRow>,
    pub storage: Vec<MonitorStorageBucket>,
    pub worktrees: Vec<MonitorWorktreeRow>,
    pub total_storage_bytes: u64,
    pub cost: MonitorCostSummary,
}

/// Format byte sizes in compact binary units (B / KiB / MiB / GiB).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}
