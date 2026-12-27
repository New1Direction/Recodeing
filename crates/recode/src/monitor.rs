//! Live monitor, disk inspector, and status bar collector (`recode top` / `recode status`).

use crate::worktrees;
use anyhow::{Context, Result};
use clap::Args;
use recode_core::dollars::{Digits, dollars};
use recode_core::paths::Dirs;

#[derive(Debug, Args)]
pub(crate) struct TopArgs {
    /// Filter active agents and worktrees to a specific project folder.
    #[arg(long)]
    pub(crate) project: Option<PathBuf>,
    /// Refresh cadence in milliseconds.
    #[arg(long, default_value_t = 1000)]
    pub(crate) interval_ms: u64,
    /// Print a single plain-text snapshot and exit without entering fullscreen TUI.
    #[arg(long)]
    pub(crate) once: bool,
}

#[derive(Debug, Args)]
pub(crate) struct StatusArgs {
    /// Filter active agents and worktrees to a specific project folder.
    #[arg(long)]
    pub(crate) project: Option<PathBuf>,
    /// Output Waybar / Omarchy / SketchyBar custom module JSON.
    #[arg(long, conflicts_with = "json")]
    pub(crate) bar: bool,
    /// Output full monitor snapshot as JSON.
    #[arg(long, conflicts_with = "bar")]
    pub(crate) json: bool,
}
use recode_core::theme::ThemePack;
use recode_ext::{settings, themes};
use recode_tui::monitor::{
    MonitorAgentRow, MonitorBotRow, MonitorChannelSpendRow, MonitorCostSummary, MonitorFailureRow,
    MonitorStorageBucket, MonitorToolRow, MonitorView, MonitorWorktreeRow, render_plain_text,
    render_waybar_json, run_live,
};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TELEMETRY_STATUS: &str = "off (none built in)";
const MAX_AGENTS_SHOW: usize = 20;
const MAX_TOOLS_SHOW: usize = 20;
const STORAGE_CACHE_TTL: Duration = Duration::from_secs(10);

type StorageCachePayload = (Vec<MonitorStorageBucket>, Vec<MonitorWorktreeRow>, u64);

struct CachedStorage {
    key: (PathBuf, Option<PathBuf>),
    captured_at: Instant,
    payload: StorageCachePayload,
}

fn storage_cache() -> &'static Mutex<Option<CachedStorage>> {
    static CACHE: OnceLock<Mutex<Option<CachedStorage>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn collect_storage_and_worktrees(
    dirs: &Dirs,
    project_filter: Option<&Path>,
    recent_workspaces: &[String],
    allow_cache: bool,
) -> StorageCachePayload {
    let key = (dirs.data.clone(), project_filter.map(|p| p.to_path_buf()));
    if allow_cache
        && let Ok(guard) = storage_cache().lock()
        && let Some(cached) = guard.as_ref()
        && cached.key == key
        && cached.captured_at.elapsed() < STORAGE_CACHE_TTL
    {
        return cached.payload.clone();
    }

    let recode_db_bytes = sqlite_family_bytes(&dirs.db_file());
    let data_split = worktrees::measure_data_dir_split(&dirs.data, worktrees::MAX_WALK_ENTRIES);
    let sqlite_bytes = recode_db_bytes.saturating_add(data_split.bots.bytes);
    let other_data_bytes = data_split
        .total
        .bytes
        .saturating_sub(sqlite_bytes)
        .saturating_sub(data_split.pressings.bytes);

    let cache_measure = worktrees::measure_tree(&dirs.cache, worktrees::MAX_WALK_ENTRIES);
    let mac_log_path = dirs.home.join("Library/Logs/Recodeing.log");
    let mac_log_bytes = std::fs::symlink_metadata(&mac_log_path)
        .ok()
        .filter(|md| !md.file_type().is_symlink() && md.is_file())
        .map_or(0, |md| md.len());
    let cache_and_logs_bytes = cache_measure.bytes.saturating_add(mac_log_bytes);

    let projects = project_candidates(project_filter, recent_workspaces);
    let mut worktrees = Vec::new();
    let mut worktrees_bytes = 0u64;
    let mut worktrees_truncated = false;
    for proj in &projects {
        for wt in worktrees::scan_managed_worktrees(proj) {
            worktrees_bytes = worktrees_bytes.saturating_add(wt.bytes);
            worktrees_truncated |= wt.truncated;
            worktrees.push(MonitorWorktreeRow {
                name: wt.name,
                project: wt.project,
                branch: wt.branch.unwrap_or_else(|| "detached".to_string()),
                bytes: wt.bytes,
                truncated: wt.truncated,
                age_days: wt.age_days,
                dirty: wt.dirty,
                merged: wt.merged,
            });
        }
    }
    worktrees.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));

    let pressings_dir = dirs.data.join("pressings");
    let mut storage = vec![
        MonitorStorageBucket {
            label: "Worktrees".to_string(),
            path: projects
                .first()
                .map(|p| p.join(".recode/worktrees").display().to_string())
                .unwrap_or_else(|| ".recode/worktrees".to_string()),
            bytes: worktrees_bytes,
            truncated: worktrees_truncated,
            note: format!(
                "{} managed across {} repo(s)",
                worktrees.len(),
                projects.len()
            ),
        },
        MonitorStorageBucket {
            label: "SQLite DBs".to_string(),
            path: dirs.db_file().display().to_string(),
            bytes: sqlite_bytes,
            truncated: data_split.bots.truncated,
            note: "recode.db + bots.db (+WAL)".to_string(),
        },
        MonitorStorageBucket {
            label: "Data & Tapes".to_string(),
            path: dirs.data.display().to_string(),
            bytes: other_data_bytes,
            truncated: data_split.total.truncated,
            note: "tapes, preferences, auth".to_string(),
        },
        MonitorStorageBucket {
            label: "Pressings".to_string(),
            path: pressings_dir.display().to_string(),
            bytes: data_split.pressings.bytes,
            truncated: data_split.pressings.truncated,
            note: "published agent pages".to_string(),
        },
        MonitorStorageBucket {
            label: "Cache & Logs".to_string(),
            path: dirs.cache.display().to_string(),
            bytes: cache_and_logs_bytes,
            truncated: cache_measure.truncated,
            note: "cache + desktop logs".to_string(),
        },
    ];
    storage.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.label.cmp(&b.label)));
    let total_storage_bytes = storage
        .iter()
        .fold(0u64, |acc, b| acc.saturating_add(b.bytes));

    let payload = (storage, worktrees, total_storage_bytes);
    if let Ok(mut guard) = storage_cache().lock() {
        *guard = Some(CachedStorage {
            key,
            captured_at: Instant::now(),
            payload: payload.clone(),
        });
    }
    payload
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn sqlite_family_bytes(db_path: &Path) -> u64 {
    let base = db_path.display().to_string();
    let candidates = [
        db_path.to_path_buf(),
        PathBuf::from(format!("{base}-wal")),
        PathBuf::from(format!("{base}-shm")),
        PathBuf::from(format!("{base}-journal")),
    ];
    candidates
        .into_iter()
        .filter_map(|p| std::fs::symlink_metadata(p).ok())
        .filter(|md| !md.file_type().is_symlink() && md.is_file())
        .map(|md| md.len())
        .fold(0u64, u64::saturating_add)
}

fn format_tokens_label(input: Option<i64>, output: Option<i64>) -> String {
    match (input, output) {
        (None, None) => "—".to_string(),
        _ => {
            let fmt = |v: Option<i64>| match v {
                Some(n) if n >= 10_000 => format!("{}k", n / 1000),
                Some(n) => n.to_string(),
                None => "—".to_string(),
            };
            format!("{}/{}", fmt(input), fmt(output))
        }
    }
}

/// A cost for the monitor's columns. One below zero is no cost, so it is not known either.
fn format_cost_label(micro_usd: Option<i64>) -> String {
    micro_usd
        .and_then(|micros| u64::try_from(micros).ok())
        .map_or_else(|| "—".to_string(), |micros| dollars(micros, Digits::Four))
}

fn format_cache_hit(
    input: Option<i64>,
    cache_read: Option<i64>,
    cache_write: Option<i64>,
) -> (Option<u8>, String) {
    let Some(read) = cache_read else {
        return (None, "—".to_string());
    };
    let read = read.max(0);
    let uncached = input.unwrap_or(0).max(0);
    let write = cache_write.unwrap_or(0).max(0);
    let denom = i128::from(uncached) + i128::from(read) + i128::from(write);
    if denom <= 0 {
        return (None, "—".to_string());
    }
    let pct = ((i128::from(read) * 100) / denom).clamp(0, 100) as u8;
    (Some(pct), format!("{pct}%"))
}

fn resolve_monitor_theme(
    dirs: &Dirs,
    project: Option<&Path>,
    configured_theme: Option<&str>,
) -> ThemePack {
    let set = themes::discover(dirs, project);
    if let Some(id) = configured_theme {
        return set.resolve(Some(id));
    }
    if set.get("omarchy").is_some() {
        return set.resolve(Some("omarchy"));
    }
    set.resolve(None)
}

fn project_candidates(project_filter: Option<&Path>, recent_workspaces: &[String]) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    let mut push_dir = |path: &Path| {
        if let Ok(canon) = path.canonicalize()
            && canon.is_dir()
        {
            seen.insert(canon);
        }
    };

    if let Some(proj) = project_filter {
        push_dir(proj);
    } else {
        if let Ok(cwd) = std::env::current_dir() {
            push_dir(&cwd);
        }
        for raw in recent_workspaces {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                push_dir(Path::new(trimmed));
            }
        }
    }

    seen.into_iter().collect()
}

pub(crate) fn collect_monitor_view(project_filter: Option<&Path>) -> Result<MonitorView> {
    collect_monitor_view_inner(project_filter, false)
}

fn collect_monitor_view_inner(
    project_filter: Option<&Path>,
    allow_storage_cache: bool,
) -> Result<MonitorView> {
    let dirs = Dirs::from_env().context("cannot resolve Recodeing directories")?;
    collect_monitor_view_for(&dirs, project_filter, allow_storage_cache)
}

/// The bots at work, those of `project` alone when one is given.
#[derive(Default)]
struct BotsNow {
    /// `None` when there are bots that this build cannot read.
    active: Option<u64>,
    rows: Vec<MonitorBotRow>,
    failed_tasks: u64,
}

#[cfg(feature = "dashboard")]
fn bots_now(database: &Path, project: Option<&str>) -> BotsNow {
    // A database that cannot be read is unknown, not empty.
    let Ok(found) = recode_bots::db::monitor_snapshot(database, MAX_AGENTS_SHOW) else {
        return BotsNow::default();
    };
    let failed_tasks = found.as_ref().map_or(0, |bots| bots.failed_tasks);
    let runs = found.map(|bots| bots.active_runs).unwrap_or_default();
    let rows: Vec<_> = runs
        .into_iter()
        .filter(|run| project.is_none_or(|project| run.project_path == project))
        .map(|run| MonitorBotRow {
            bot_name: run.bot_name,
            kind: run.kind,
            state: run.state,
            project: run.project_path,
            pid: run.pid,
            started_at_ms: run.started_at_ms,
            note: run.note.unwrap_or_default(),
        })
        .collect();
    let active = u64::try_from(rows.len()).ok();
    BotsNow {
        active,
        rows,
        failed_tasks,
    }
}

#[cfg(not(feature = "dashboard"))]
fn bots_now(database: &Path, _project: Option<&str>) -> BotsNow {
    BotsNow {
        active: (!database.exists()).then_some(0),
        ..BotsNow::default()
    }
}

fn collect_monitor_view_for(
    dirs: &Dirs,
    project_filter: Option<&Path>,
    allow_storage_cache: bool,
) -> Result<MonitorView> {
    let loaded_settings = settings::load(dirs, None, None).ok();
    let ui_settings = loaded_settings.as_ref().map(|l| &l.merged_untrusted().ui);
    let configured_theme = ui_settings.and_then(|ui| ui.theme.as_deref());
    let theme = resolve_monitor_theme(dirs, project_filter, configured_theme);
    let recent_workspaces = ui_settings
        .map(|ui| ui.recent_workspaces.as_slice())
        .unwrap_or(&[]);

    let filter_canon = project_filter
        .and_then(|p| p.canonicalize().ok())
        .map(|p| p.display().to_string());

    let store_snap = recode_store::monitor_snapshot(&dirs.db_file(), MAX_AGENTS_SHOW)?;
    let bots_db_path = dirs.data.join("bots").join("bots.db");
    let bots_now = bots_now(&bots_db_path, filter_canon.as_deref());

    let mut agents = Vec::new();
    let mut matching_take_ids = HashSet::new();
    let mut active_runs = 0u64;
    let mut open_tool_calls = 0u64;
    let mut total_tool_failures = 0u64;
    let mut recent_tools = Vec::new();
    let mut failure_hotspots = Vec::new();
    let mut cost = MonitorCostSummary::default();

    if let Some(snap) = store_snap {
        active_runs = snap.active_runs;
        open_tool_calls = snap.open_tool_calls;

        let (cache_hit_pct, cache_hit_label) = format_cache_hit(
            snap.cost.total_input_tokens,
            snap.cost.total_cache_read_tokens,
            snap.cost.total_cache_write_tokens,
        );
        let by_channel = snap
            .cost
            .by_channel
            .into_iter()
            .map(|ch| {
                let (_, ch_cache) =
                    format_cache_hit(ch.input_tokens, ch.cache_read_tokens, ch.cache_write_tokens);
                MonitorChannelSpendRow {
                    channel: ch.channel,
                    calls: ch.calls,
                    cost_label: format_cost_label(ch.cost_micro_usd),
                    cache_hit_label: ch_cache,
                }
            })
            .collect();
        cost = MonitorCostSummary {
            total_cost_label: format_cost_label(snap.cost.total_cost_micro_usd),
            recent_1h_cost_label: format_cost_label(snap.cost.recent_1h_cost_micro_usd),
            cache_hit_pct,
            cache_hit_label,
            by_channel,
        };

        for a in snap.agents {
            if let Some(ref target) = filter_canon
                && a.project_root != *target
            {
                continue;
            }
            matching_take_ids.insert(a.take_id.clone());
            let (_, agent_cache) =
                format_cache_hit(a.input_tokens, a.cache_read_tokens, a.cache_write_tokens);
            agents.push(MonitorAgentRow {
                take_id: a.take_id,
                title: a.title.unwrap_or_else(|| "Untitled session".to_string()),
                project: a.project_root,
                model: a.model,
                state: a.active_run_state.unwrap_or(a.state),
                updated_ms: a.updated_ms,
                tokens_label: format_tokens_label(a.input_tokens, a.output_tokens),
                cost_label: format_cost_label(a.known_cost_micro_usd),
                cache_hit_label: agent_cache,
            });
        }

        for t in snap.recent_tools.into_iter().take(MAX_TOOLS_SHOW) {
            if filter_canon.is_some() && !matching_take_ids.contains(&t.take_id) {
                continue;
            }
            recent_tools.push(MonitorToolRow {
                tool: t.tool,
                outcome: t.outcome.unwrap_or_else(|| "in-flight".to_string()),
                duration_ms: t.duration_ms,
                take_id: t.take_id,
                intent_ms: t.intent_ms,
            });
        }

        for f in snap.failure_hotspots {
            total_tool_failures = total_tool_failures.saturating_add(f.failures);
            failure_hotspots.push(MonitorFailureRow {
                tool: f.tool,
                failures: f.failures,
                total_calls: f.total_calls,
                last_failed_ms: f.last_failed_ms,
            });
        }
    }

    total_tool_failures = total_tool_failures.saturating_add(bots_now.failed_tasks);

    // Storage breakdown (single-pass data walk + cached in live mode so 1s polls don't re-walk disk)
    let (storage, worktrees, total_storage_bytes) =
        collect_storage_and_worktrees(dirs, project_filter, recent_workspaces, allow_storage_cache);

    Ok(MonitorView {
        generated_ms: now_ms(),
        theme_id: theme.id,
        telemetry: TELEMETRY_STATUS.to_string(),
        active_runs,
        active_bots: bots_now.active,
        open_tool_calls,
        total_tool_failures,
        agents,
        bots: bots_now.rows,
        recent_tools,
        failure_hotspots,
        storage,
        worktrees,
        total_storage_bytes,
        cost,
    })
}

pub(crate) fn run_top(project: Option<PathBuf>, interval_ms: u64, once: bool) -> Result<()> {
    let initial = collect_monitor_view_inner(project.as_deref(), false)?;
    if once {
        print!("{}", render_plain_text(&initial));
        return Ok(());
    }

    let dirs = Dirs::from_env().context("cannot resolve Recodeing directories")?;
    let loaded_settings = settings::load(&dirs, None, None).ok();
    let configured_theme = loaded_settings
        .as_ref()
        .and_then(|l| l.merged_untrusted().ui.theme.as_deref());
    let theme = resolve_monitor_theme(&dirs, project.as_deref(), configured_theme);
    let interval = Duration::from_millis(interval_ms.clamp(250, 30_000));

    let fallback = initial.clone();
    let mut initial_once = Some(initial);
    run_live(
        || {
            if let Some(first) = initial_once.take() {
                return first;
            }
            collect_monitor_view_inner(project.as_deref(), true)
                .unwrap_or_else(|_| fallback.clone())
        },
        &theme,
        interval,
    )?;
    Ok(())
}

pub(crate) fn run_status(project: Option<PathBuf>, bar: bool, json: bool) -> Result<()> {
    let view = collect_monitor_view(project.as_deref())?;
    if bar {
        println!("{}", render_waybar_json(&view));
    } else if json {
        println!("{}", serde_json::to_string_pretty(&view)?);
    } else {
        print!("{}", render_plain_text(&view));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::collect_monitor_view_for;
    use recode_core::paths::Dirs;
    use std::fs;

    #[test]
    fn collect_monitor_view_handles_empty_dirs_and_auto_picks_omarchy() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_string_lossy().into_owned();
        let dirs = Dirs::resolve(|k| (k == "RECODE_HOME").then(|| root.clone())).unwrap();
        let omarchy = dirs.home.join(".config/omarchy/current/theme");
        fs::create_dir_all(&omarchy).unwrap();
        fs::write(
            omarchy.join("colors.toml"),
            "background = \"#10151c\"\nforeground = \"#e2e8f0\"\naccent = \"#38bdf8\"\n",
        )
        .unwrap();

        let view = collect_monitor_view_for(&dirs, Some(tmp.path()), false).unwrap();
        assert_eq!(view.theme_id, "omarchy");
        assert_eq!(view.active_runs, 0);
        assert_eq!(view.active_bots, Some(0));
        assert_eq!(view.telemetry, "off (none built in)");
        assert_eq!(view.cost.total_cost_label, "—");
        assert!(!dirs.db_file().exists());
    }

    #[test]
    fn a_tiny_cost_is_not_shown_as_nothing() {
        let label = super::format_cost_label;
        assert_eq!(label(Some(20)), "<$0.0001");
        assert_eq!(label(Some(0)), "$0.0000");
        assert_eq!(label(Some(123_400)), "$0.1234");
        assert_eq!(label(None), "—");
        assert_eq!(label(Some(-1)), "—", "a cost below zero is no cost");
    }

    #[test]
    fn format_cache_hit_handles_unknown_zero_and_cached_ratios() {
        assert_eq!(
            super::format_cache_hit(None, None, None),
            (None, "—".into())
        );
        assert_eq!(
            super::format_cache_hit(Some(0), Some(0), Some(0)),
            (None, "—".into())
        );
        assert_eq!(
            super::format_cache_hit(Some(2000), Some(8000), Some(0)),
            (Some(80), "80%".into())
        );
        assert_eq!(
            super::format_cache_hit(Some(1000), Some(8000), Some(1000)),
            (Some(80), "80%".into())
        );
    }
}
