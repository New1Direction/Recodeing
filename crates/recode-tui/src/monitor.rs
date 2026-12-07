//! Live multi-agent, failure-hotspot, disk-usage, and bar status views (`recode top` / `recode status`).

use crate::TuiError;
use crate::render::theme_color;
use crate::runtime::TerminalGuard;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Wrap};
use recode_core::theme::ThemePack;
use serde::Serialize;
use serde_json::json;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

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
    pub active_bots: u64,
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

/// Render an Omarchy / Waybar / SketchyBar JSON status payload (`"return-type": "json"`).
pub fn render_waybar_json(view: &MonitorView) -> serde_json::Value {
    let active_total = view.active_runs.saturating_add(view.active_bots);
    let disk = format_bytes(view.total_storage_bytes);

    let base_text = if active_total > 0 {
        format!("recode {active_total} active · {disk}")
    } else if view.total_tool_failures > 0 {
        format!("recode !{} err · {disk}", view.total_tool_failures)
    } else {
        format!("recode idle · {disk}")
    };
    let mut text = base_text;
    if view.cost.total_cost_label != "—" {
        let _ = write!(text, " · {}", view.cost.total_cost_label);
    }
    if view.cost.cache_hit_pct.is_some() {
        let _ = write!(text, " · {} cache", view.cost.cache_hit_label);
    }

    let alt = if active_total > 0 {
        "active"
    } else if view.total_tool_failures > 0 {
        "error"
    } else {
        "idle"
    };

    let mut classes = Vec::new();
    classes.push(if active_total > 0 { "active" } else { "idle" });
    if view.total_tool_failures > 0 {
        classes.push("error");
    }

    let top_bucket = view
        .storage
        .first()
        .map(|b| format!("{} ({})", b.label, format_bytes(b.bytes)))
        .unwrap_or_else(|| "none".to_string());

    let tooltip = format!(
        "Recodeing ({})\nRuns: {} active | Bots: {} active | Tools in-flight: {}\nSpend: {} (1h: {}) | Cache hit: {}\nTool errors: {} | Telemetry: {}\nStorage: {} (top: {})",
        view.theme_id,
        view.active_runs,
        view.active_bots,
        view.open_tool_calls,
        view.cost.total_cost_label,
        view.cost.recent_1h_cost_label,
        view.cost.cache_hit_label,
        view.total_tool_failures,
        view.telemetry,
        disk,
        top_bucket
    );

    json!({
        "text": text,
        "alt": alt,
        "tooltip": tooltip,
        "class": classes,
    })
}

/// Render a clean plain-text report for `recode top --once` and `recode status`.
pub fn render_plain_text(view: &MonitorView) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Recodeing Monitor  |  Active: {} agents, {} bots  |  In-flight tools: {}  |  Failures: {}  |  Spend: {} (1h: {})  |  Cache: {}  |  Telemetry: OFF ({})  |  Disk: {}",
        view.active_runs,
        view.active_bots,
        view.open_tool_calls,
        view.total_tool_failures,
        view.cost.total_cost_label,
        view.cost.recent_1h_cost_label,
        view.cost.cache_hit_label,
        view.telemetry,
        format_bytes(view.total_storage_bytes)
    );

    out.push_str("\nAgents & Bots:\n");
    if view.agents.is_empty() && view.bots.is_empty() {
        out.push_str("  (no recorded sessions or active bots)\n");
    } else {
        for a in &view.agents {
            let _ = writeln!(
                out,
                "  [{}] {} ({}) model={} tok={} cost={} cache={} dir={}",
                a.state,
                a.take_id,
                a.title,
                a.model,
                a.tokens_label,
                a.cost_label,
                a.cache_hit_label,
                a.project
            );
        }
        for b in &view.bots {
            let pid_str = b.pid.map_or_else(|| "—".into(), |p| p.to_string());
            let _ = writeln!(
                out,
                "  [bot:{}] {} kind={} pid={} dir={} {}",
                b.state, b.bot_name, b.kind, pid_str, b.project, b.note
            );
        }
    }

    if !view.cost.by_channel.is_empty() {
        out.push_str("\nSpend by Channel:\n");
        for ch in &view.cost.by_channel {
            let _ = writeln!(
                out,
                "  {:<14} {:>4} calls  cost={:<9} cache={}",
                ch.channel, ch.calls, ch.cost_label, ch.cache_hit_label
            );
        }
    }

    out.push_str("\nRecent Tools:\n");
    if view.recent_tools.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for t in view.recent_tools.iter().take(12) {
            let dur = t
                .duration_ms
                .map_or_else(|| "—".into(), |ms| format!("{ms}ms"));
            let _ = writeln!(
                out,
                "  {:<18} {:<8} {:>7}  {}",
                t.tool, t.outcome, dur, t.take_id
            );
        }
    }

    out.push_str("\nRepeat Failure Hotspots:\n");
    if view.failure_hotspots.is_empty() {
        out.push_str("  (no failed tool calls recorded)\n");
    } else {
        for f in &view.failure_hotspots {
            let _ = writeln!(
                out,
                "  {:<18} {}/{} failed",
                f.tool, f.failures, f.total_calls
            );
        }
    }

    out.push_str("\nStorage Breakdown:\n");
    for s in &view.storage {
        let size = format_bytes(s.bytes);
        let size_disp = if s.truncated {
            format!("{size}+")
        } else {
            size
        };
        let _ = writeln!(
            out,
            "  {:<16} {:>10}  {}  ({})",
            s.label, size_disp, s.path, s.note
        );
    }

    if !view.worktrees.is_empty() {
        out.push_str("\nManaged Worktrees:\n");
        for w in &view.worktrees {
            let age = w.age_days.map_or_else(|| "—".into(), |d| format!("{d}d"));
            let flags = match (w.dirty, w.merged) {
                (true, true) => "dirty,merged",
                (true, false) => "dirty",
                (false, true) => "merged",
                (false, false) => "clean",
            };
            let _ = writeln!(
                out,
                "  {:<18} {:>9} {:>4} {:<12} {} ({})",
                w.name,
                format_bytes(w.bytes),
                age,
                flags,
                w.branch,
                w.project
            );
        }
    }

    out
}

fn pane_block<'a>(title: &'a str, active: bool, theme: &ThemePack) -> Block<'a> {
    let border_hex = if active {
        &theme.colors.accent
    } else {
        &theme.colors.border
    };
    let border_color = theme_color(border_hex, Color::DarkGray);
    let title_color = if active {
        theme_color(&theme.colors.accent, Color::Cyan)
    } else {
        theme_color(&theme.colors.text, Color::White)
    };
    let panel_bg = theme_color(&theme.colors.panel, Color::Reset);
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(panel_bg))
        .title(Span::styled(
            format!(" {title} "),
            Style::default()
                .fg(title_color)
                .add_modifier(Modifier::BOLD),
        ))
}

fn state_color(state: &str, theme: &ThemePack) -> Color {
    let lower = state.to_ascii_lowercase();
    if lower.contains("err") || lower.contains("fail") {
        theme_color(&theme.colors.danger, Color::Red)
    } else if matches!(
        lower.as_str(),
        "running" | "starting" | "in-flight" | "waiting"
    ) {
        theme_color(&theme.colors.accent, Color::Cyan)
    } else if matches!(lower.as_str(), "ok" | "applied" | "clean") {
        theme_color(&theme.colors.secondary, Color::Green)
    } else {
        theme_color(&theme.colors.muted, Color::Gray)
    }
}

/// Draw the 2x2 live monitor layout cleanly at any non-zero terminal size.
pub(crate) fn draw_monitor(
    frame: &mut Frame<'_>,
    view: &MonitorView,
    theme: &ThemePack,
    focused: usize,
) {
    let area = frame.area();
    if area.width < 12 || area.height < 8 {
        return;
    }

    let bg = theme_color(&theme.colors.bg, Color::Reset);
    let text = theme_color(&theme.colors.text, Color::White);
    let muted = theme_color(&theme.colors.muted, Color::Gray);
    let accent = theme_color(&theme.colors.accent, Color::Cyan);
    let secondary = theme_color(&theme.colors.secondary, Color::Green);
    let danger = theme_color(&theme.colors.danger, Color::Red);

    frame.render_widget(Block::default().style(Style::default().bg(bg)), area);

    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(4),
            Constraint::Length(1),
        ])
        .split(area);

    // Header bar
    let header_line = Line::from(vec![
        Span::styled(
            "Recodeing Top ",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("({})  ", view.theme_id), Style::default().fg(muted)),
        Span::styled("Active: ", Style::default().fg(muted)),
        Span::styled(
            format!("{} agents · {} bots  ", view.active_runs, view.active_bots),
            Style::default().fg(text).add_modifier(Modifier::BOLD),
        ),
        Span::styled("Tools: ", Style::default().fg(muted)),
        Span::styled(
            format!("{} open  ", view.open_tool_calls),
            Style::default().fg(text),
        ),
        Span::styled("Failures: ", Style::default().fg(muted)),
        Span::styled(
            format!("{}  ", view.total_tool_failures),
            Style::default().fg(if view.total_tool_failures > 0 {
                danger
            } else {
                secondary
            }),
        ),
        Span::styled("Telemetry: ", Style::default().fg(muted)),
        Span::styled("OFF  ", Style::default().fg(secondary)),
        Span::styled("Spend: ", Style::default().fg(muted)),
        Span::styled(
            format!("{}  ", view.cost.total_cost_label),
            Style::default().fg(text).add_modifier(Modifier::BOLD),
        ),
        Span::styled("Cache: ", Style::default().fg(muted)),
        Span::styled(
            format!("{}  ", view.cost.cache_hit_label),
            Style::default().fg(match view.cost.cache_hit_pct {
                Some(pct) if pct >= 60 => secondary,
                Some(pct) if pct >= 30 => accent,
                Some(_) => danger,
                None => muted,
            }),
        ),
        Span::styled("Disk: ", Style::default().fg(muted)),
        Span::styled(
            format_bytes(view.total_storage_bytes),
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ),
    ]);
    let header = Paragraph::new(header_line)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(
                    Style::default().fg(theme_color(&theme.colors.border, Color::DarkGray)),
                )
                .style(Style::default().bg(theme_color(&theme.colors.rail, Color::Reset))),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(header, root[0]);

    // 2x2 grid
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(root[1]);
    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(rows[0]);
    let bot_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(rows[1]);

    draw_agents_pane(frame, top_cols[0], view, theme, focused == 0);
    draw_tools_pane(frame, top_cols[1], view, theme, focused == 1);
    draw_failures_pane(frame, bot_cols[0], view, theme, focused == 2);
    draw_storage_pane(frame, bot_cols[1], view, theme, focused == 3);

    let footer = Paragraph::new(Line::from(vec![
        Span::styled(
            " [q] quit  [r] refresh  [Tab/1-4] focus pane  ",
            Style::default().fg(muted),
        ),
        Span::styled(
            format!("Telemetry: {}", view.telemetry),
            Style::default().fg(secondary),
        ),
    ]));
    frame.render_widget(footer, root[2]);
}

fn draw_agents_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &MonitorView,
    theme: &ThemePack,
    focused: bool,
) {
    let text = theme_color(&theme.colors.text, Color::White);
    let muted = theme_color(&theme.colors.muted, Color::Gray);
    let mut lines: Vec<Line<'_>> = Vec::new();

    for b in &view.bots {
        lines.push(Line::from(vec![
            Span::styled(
                format!("bot/{:<8} ", b.state),
                Style::default()
                    .fg(state_color(&b.state, theme))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{} ", b.bot_name), Style::default().fg(text)),
            Span::styled(format!("({})", b.project), Style::default().fg(muted)),
        ]));
    }
    for a in &view.agents {
        lines.push(Line::from(vec![
            Span::styled(
                format!("{:<9} ", a.state),
                Style::default()
                    .fg(state_color(&a.state, theme))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{} ", a.title), Style::default().fg(text)),
            Span::styled(
                format!(
                    "[{}] tok={} cost={} cache={}",
                    a.model, a.tokens_label, a.cost_label, a.cache_hit_label
                ),
                Style::default().fg(muted),
            ),
        ]));
    }
    if !view.cost.by_channel.is_empty() {
        lines.push(Line::from(Span::styled(
            "Spend by channel:",
            Style::default().fg(muted).add_modifier(Modifier::BOLD),
        )));
        for ch in view.cost.by_channel.iter().take(4) {
            lines.push(Line::from(vec![
                Span::styled(format!("  {:<12} ", ch.channel), Style::default().fg(text)),
                Span::styled(
                    format!(
                        "{} calls · {} · cache={}",
                        ch.calls, ch.cost_label, ch.cache_hit_label
                    ),
                    Style::default().fg(muted),
                ),
            ]));
        }
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "No active or saved sessions found.",
            Style::default().fg(muted),
        )));
    }

    let widget = Paragraph::new(lines)
        .block(pane_block(
            "[1] Agents & Bots (Who's working)",
            focused,
            theme,
        ))
        .wrap(Wrap { trim: true });
    frame.render_widget(widget, area);
}

fn draw_tools_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &MonitorView,
    theme: &ThemePack,
    focused: bool,
) {
    let text = theme_color(&theme.colors.text, Color::White);
    let muted = theme_color(&theme.colors.muted, Color::Gray);
    let mut lines: Vec<Line<'_>> = Vec::new();

    for t in &view.recent_tools {
        let dur = t
            .duration_ms
            .map_or_else(|| "—".to_string(), |ms| format!("{ms}ms"));
        lines.push(Line::from(vec![
            Span::styled(
                format!("{:<9} ", t.outcome),
                Style::default()
                    .fg(state_color(&t.outcome, theme))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{:<16} ", t.tool), Style::default().fg(text)),
            Span::styled(
                format!("{dur:>6}  {}", t.take_id),
                Style::default().fg(muted),
            ),
        ]));
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "No tool calls recorded yet.",
            Style::default().fg(muted),
        )));
    }

    let widget = Paragraph::new(lines)
        .block(pane_block("[2] Live Tool Calls", focused, theme))
        .wrap(Wrap { trim: true });
    frame.render_widget(widget, area);
}

fn draw_failures_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &MonitorView,
    theme: &ThemePack,
    focused: bool,
) {
    let text = theme_color(&theme.colors.text, Color::White);
    let muted = theme_color(&theme.colors.muted, Color::Gray);
    let danger = theme_color(&theme.colors.danger, Color::Red);
    let mut lines: Vec<Line<'_>> = Vec::new();

    for f in &view.failure_hotspots {
        let pct = f
            .failures
            .saturating_mul(100)
            .checked_div(f.total_calls)
            .unwrap_or(0);
        lines.push(Line::from(vec![
            Span::styled(
                format!("{:<16} ", f.tool),
                Style::default().fg(text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{}/{} failed ({pct}%)", f.failures, f.total_calls),
                Style::default().fg(danger),
            ),
        ]));
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "Zero repeat failures across recorded tool calls.",
            Style::default().fg(muted),
        )));
    }

    let widget = Paragraph::new(lines)
        .block(pane_block("[3] Repeat Failure Hotspots", focused, theme))
        .wrap(Wrap { trim: true });
    frame.render_widget(widget, area);
}

fn draw_storage_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &MonitorView,
    theme: &ThemePack,
    focused: bool,
) {
    let text = theme_color(&theme.colors.text, Color::White);
    let muted = theme_color(&theme.colors.muted, Color::Gray);
    let accent = theme_color(&theme.colors.accent, Color::Cyan);
    let danger = theme_color(&theme.colors.danger, Color::Red);
    let mut lines: Vec<Line<'_>> = Vec::new();

    for s in &view.storage {
        let size = format_bytes(s.bytes);
        let size_disp = if s.truncated {
            format!("{size}+")
        } else {
            size
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{:<14} ", s.label), Style::default().fg(text)),
            Span::styled(format!("{size_disp:>10}  "), Style::default().fg(accent)),
            Span::styled(s.note.clone(), Style::default().fg(muted)),
        ]));
    }

    if !view.worktrees.is_empty() {
        lines.push(Line::from(Span::styled(
            "Managed Worktrees:",
            Style::default().fg(muted).add_modifier(Modifier::BOLD),
        )));
        for w in view.worktrees.iter().take(6) {
            let age = w.age_days.map_or_else(|| "—".into(), |d| format!("{d}d"));
            lines.push(Line::from(vec![
                Span::styled(format!("  {:<15} ", w.name), Style::default().fg(text)),
                Span::styled(
                    format!("{:>9} {age:>3} ", format_bytes(w.bytes)),
                    Style::default().fg(if w.dirty { danger } else { accent }),
                ),
                Span::styled(
                    if w.dirty { "dirty" } else { "clean" },
                    Style::default().fg(if w.dirty { danger } else { muted }),
                ),
            ]));
        }
    }

    let widget = Paragraph::new(lines)
        .block(pane_block(
            "[4] Storage & Worktrees (What's ballooning)",
            focused,
            theme,
        ))
        .wrap(Wrap { trim: true });
    frame.render_widget(widget, area);
}

/// Run the interactive fullscreen `recode top` monitor loop until quit (`q`, `Esc`, `Ctrl-C`).
pub fn run_live<F>(mut fetch: F, theme: &ThemePack, interval: Duration) -> Result<(), TuiError>
where
    F: FnMut() -> MonitorView,
{
    let mut guard = TerminalGuard::enter()?;
    let mut view = fetch();
    let mut last_refresh = Instant::now();
    let mut focused = 0usize;
    let poll_step = Duration::from_millis(100);

    loop {
        guard
            .terminal
            .draw(|frame| draw_monitor(frame, &view, theme, focused))?;

        if event::poll(poll_step)?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            match key.code {
                KeyCode::Char('q') | KeyCode::Esc => break,
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                KeyCode::Char('r') => {
                    view = fetch();
                    last_refresh = Instant::now();
                }
                KeyCode::Tab => focused = (focused + 1) % 4,
                KeyCode::Char('1') => focused = 0,
                KeyCode::Char('2') => focused = 1,
                KeyCode::Char('3') => focused = 2,
                KeyCode::Char('4') => focused = 3,
                _ => {}
            }
        }

        if last_refresh.elapsed() >= interval {
            view = fetch();
            last_refresh = Instant::now();
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn sample_view(active_runs: u64, failures: u64) -> MonitorView {
        MonitorView {
            generated_ms: 1000,
            theme_id: "omarchy".into(),
            telemetry: "off (none built in)".into(),
            active_runs,
            active_bots: 0,
            open_tool_calls: usize::from(active_runs > 0) as u64,
            total_tool_failures: failures,
            agents: vec![MonitorAgentRow {
                take_id: "tk_1".into(),
                title: "Refactor parser".into(),
                project: "/tmp/repo".into(),
                model: "claude-sonnet-5-5".into(),
                state: if active_runs > 0 {
                    "running".into()
                } else {
                    "idle".into()
                },
                updated_ms: 999,
                tokens_label: "—".into(),
                cost_label: "—".into(),
                cache_hit_label: "—".into(),
            }],
            bots: Vec::new(),
            recent_tools: vec![MonitorToolRow {
                tool: "shell".into(),
                outcome: if failures > 0 {
                    "error".into()
                } else {
                    "ok".into()
                },
                duration_ms: Some(120),
                take_id: "tk_1".into(),
                intent_ms: 900,
            }],
            failure_hotspots: if failures > 0 {
                vec![MonitorFailureRow {
                    tool: "shell".into(),
                    failures,
                    total_calls: failures + 1,
                    last_failed_ms: 900,
                }]
            } else {
                Vec::new()
            },
            storage: vec![MonitorStorageBucket {
                label: "Worktrees".into(),
                path: "/tmp/repo/.recode/worktrees".into(),
                bytes: 2 * 1024 * 1024,
                truncated: false,
                note: "1 worktree".into(),
            }],
            worktrees: vec![MonitorWorktreeRow {
                name: "thr-1".into(),
                project: "repo".into(),
                branch: "recode/thr-1".into(),
                bytes: 2 * 1024 * 1024,
                truncated: false,
                age_days: Some(3),
                dirty: false,
                merged: true,
            }],
            total_storage_bytes: 2 * 1024 * 1024,
            cost: MonitorCostSummary::default(),
        }
    }

    #[test]
    fn format_bytes_formats_binary_units() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KiB");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3.0 MiB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GiB");
    }

    #[test]
    fn waybar_json_reports_idle_active_and_error_states() {
        let idle = render_waybar_json(&sample_view(0, 0));
        assert_eq!(idle["alt"], "idle");
        assert_eq!(idle["class"], json!(["idle"]));
        assert!(idle["text"].as_str().unwrap().contains("idle"));

        let active = render_waybar_json(&sample_view(2, 0));
        assert_eq!(active["alt"], "active");
        assert_eq!(active["class"], json!(["active"]));
        assert!(active["text"].as_str().unwrap().contains("2 active"));

        let err = render_waybar_json(&sample_view(0, 3));
        assert_eq!(err["alt"], "error");
        assert_eq!(err["class"], json!(["idle", "error"]));
        assert!(err["tooltip"].as_str().unwrap().contains("Telemetry: off"));
    }

    #[test]
    fn plain_text_and_tui_backend_render_cleanly() {
        let view = sample_view(1, 2);
        let text = render_plain_text(&view);
        assert!(text.contains("Telemetry: OFF"));
        assert!(text.contains("tok=—"));
        assert!(text.contains("2/3 failed"));
        assert!(text.contains("2.0 MiB"));

        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = ThemePack::builtin_default();
        terminal
            .draw(|frame| draw_monitor(frame, &view, &theme, 0))
            .unwrap();
    }

    #[test]
    fn waybar_json_and_tui_surface_spend_and_cache_hit_metrics() {
        let mut view = sample_view(1, 0);
        view.agents[0].cost_label = "$0.1234".into();
        view.agents[0].cache_hit_label = "80%".into();
        view.cost = MonitorCostSummary {
            total_cost_label: "$0.4200".into(),
            recent_1h_cost_label: "$0.1500".into(),
            cache_hit_pct: Some(82),
            cache_hit_label: "82%".into(),
            by_channel: vec![MonitorChannelSpendRow {
                channel: "main".into(),
                calls: 6,
                cost_label: "$0.4000".into(),
                cache_hit_label: "84%".into(),
            }],
        };

        let bar = render_waybar_json(&view);
        let text = bar["text"].as_str().unwrap();
        assert!(text.contains("$0.4200"));
        assert!(text.contains("82% cache"));
        assert!(
            bar["tooltip"]
                .as_str()
                .unwrap()
                .contains("Spend: $0.4200 (1h: $0.1500) | Cache hit: 82%")
        );

        let plain = render_plain_text(&view);
        assert!(plain.contains("Spend: $0.4200 (1h: $0.1500)"));
        assert!(plain.contains("Cache: 82%"));
        assert!(plain.contains("Spend by Channel:"));
        assert!(plain.contains("main"));

        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = ThemePack::builtin_default();
        terminal
            .draw(|frame| draw_monitor(frame, &view, &theme, 0))
            .unwrap();
    }
}
