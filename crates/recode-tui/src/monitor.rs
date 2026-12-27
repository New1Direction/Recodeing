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
use serde_json::json;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

mod view;
pub use view::*;

fn count_or_unknown(count: Option<u64>) -> String {
    count.map_or_else(|| "unknown".to_owned(), |count| count.to_string())
}

/// A cost for a status bar. Waybar reads its text as markup, where the `<` of `<$0.0001` opens a tag.
fn cost_for_a_bar(label: &str) -> String {
    label.replace('<', "under ")
}

/// Render an Omarchy / Waybar / SketchyBar JSON status payload (`"return-type": "json"`).
pub fn render_waybar_json(view: &MonitorView) -> serde_json::Value {
    let active_total = view
        .active_runs
        .saturating_add(view.active_bots.unwrap_or(0));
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
        let _ = write!(text, " · {}", cost_for_a_bar(&view.cost.total_cost_label));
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
        count_or_unknown(view.active_bots),
        view.open_tool_calls,
        cost_for_a_bar(&view.cost.total_cost_label),
        cost_for_a_bar(&view.cost.recent_1h_cost_label),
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
        count_or_unknown(view.active_bots),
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
            format!(
                "{} agents · {} bots  ",
                view.active_runs,
                count_or_unknown(view.active_bots)
            ),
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
mod tests;
