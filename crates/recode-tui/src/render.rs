//! Ratatui rendering for the status bar, transcript pane, input box, and approval modal.

use crate::chrome::{draw_activity, draw_hints, draw_prompt, draw_top_line, draw_welcome};
use crate::palette::Palette;
use crate::sanitize::{redact_and_sanitize, sanitize_terminal_text};
use crate::state::{AppState, EntryKind, PaneFocus, ToolStatus};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use recode_core::checklist::{Checklist, ChecklistStatus};
use recode_core::theme::parse_hex_rgb;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Debug)]
pub(crate) struct ChecklistDisplayRow {
    pub(crate) item_id: Option<String>,
    pub(crate) item_index: Option<usize>,
    pub(crate) line: Line<'static>,
}

#[derive(Clone, Debug)]
pub(crate) struct LayoutGeometry {
    pub(crate) status: Rect,
    pub(crate) checklist: Option<Rect>,
    pub(crate) checklist_rows: Vec<(String, Rect)>,
    pub(crate) transcript: Rect,
    pub(crate) slash_hint: Option<Rect>,
    /// The spinner line above the prompt, while a turn runs.
    pub(crate) activity: Option<Rect>,
    pub(crate) input: Rect,
    /// The key hints under the prompt.
    pub(crate) hints: Option<Rect>,
    pub(crate) modal: Option<Rect>,
    checklist_inner: Option<Rect>,
    checklist_start_row: usize,
    checklist_visible_rows: usize,
    checklist_footer_rows: usize,
    checklist_display_rows: Vec<ChecklistDisplayRow>,
}

/// The spinner line shows only on screens at least this tall.
const ACTIVITY_MIN_HEIGHT: u16 = 10;
/// The key hints show only on screens at least this big.
const HINTS_MIN_HEIGHT: u16 = 12;
const HINTS_MIN_WIDTH: u16 = 40;

pub(crate) fn compute_layout(area: Rect, state: &AppState) -> LayoutGeometry {
    let compact = area.height < 12 || area.width < 40;
    let input_height = if area.height < 6 {
        1
    } else if compact {
        2
    } else {
        3
    };

    let top_bottom = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(area);
    let status = top_bottom[0];
    let body = top_bottom[1];

    let show_left =
        state.show_checklist && state.checklist.is_some() && body.width >= 60 && body.height >= 7;

    let (checklist, right_area) = if show_left {
        let left_w = ((u32::from(body.width) * 36) / 100).clamp(28, 52) as u16;
        let horiz = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(left_w), Constraint::Min(24)])
            .split(body);
        (Some(horiz[0]), horiz[1])
    } else {
        (None, body)
    };

    let show_slash_hint = area.height >= 8 && !state.matching_slash_commands().is_empty();
    let show_activity = state.status.running && area.height >= ACTIVITY_MIN_HEIGHT;
    let show_hints = area.height >= HINTS_MIN_HEIGHT && area.width >= HINTS_MIN_WIDTH;
    let mut constraints = vec![Constraint::Min(1)];
    if show_slash_hint {
        constraints.push(Constraint::Length(1));
    }
    if show_activity {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Length(input_height));
    if show_hints {
        constraints.push(Constraint::Length(1));
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(right_area);
    let mut rows = chunks.iter().copied();
    let transcript = rows.next().unwrap_or(right_area);
    let slash_hint = show_slash_hint.then(|| rows.next()).flatten();
    let activity = show_activity.then(|| rows.next()).flatten();
    let input = rows.next().unwrap_or(right_area);
    let hints = show_hints.then(|| rows.next()).flatten();

    let modal = if state.modal.is_some() && area.width >= 12 && area.height >= 6 {
        let width = area.width.saturating_sub(4).clamp(10, 76);
        let height = area.height.saturating_sub(2).clamp(6, 20);
        Some(Rect {
            x: area.x + area.width.saturating_sub(width) / 2,
            y: area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        })
    } else {
        None
    };

    let mut checklist_inner = None;
    let mut checklist_display_rows = Vec::new();
    let mut checklist_start_row = 0usize;
    let mut checklist_visible_rows = 0usize;
    let mut checklist_footer_rows = 0usize;
    let mut checklist_rows = Vec::new();

    if let (Some(cl_area), Some(cl)) = (checklist, state.checklist.as_ref()) {
        let inner = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .inner(cl_area);
        if inner.width > 0 && inner.height > 1 {
            checklist_inner = Some(inner);
            checklist_footer_rows = if inner.height >= 6 { 2 } else { 0 };
            // Row 0 inside inner is the progress summary bar.
            checklist_visible_rows = usize::from(
                inner
                    .height
                    .saturating_sub(1 + checklist_footer_rows as u16),
            );
            checklist_display_rows = build_checklist_rows(cl, state, inner.width);

            if checklist_visible_rows > 0 && !checklist_display_rows.is_empty() {
                let selected_display = checklist_display_rows
                    .iter()
                    .position(|r| r.item_index == Some(state.checklist_selected))
                    .unwrap_or(0);
                if checklist_display_rows.len() > checklist_visible_rows {
                    let half = checklist_visible_rows / 2;
                    let max_start = checklist_display_rows.len() - checklist_visible_rows;
                    checklist_start_row = selected_display.saturating_sub(half).min(max_start);
                }
                for (vis_idx, row) in checklist_display_rows
                    .iter()
                    .skip(checklist_start_row)
                    .take(checklist_visible_rows)
                    .enumerate()
                {
                    if let Some(id) = &row.item_id {
                        checklist_rows.push((
                            id.clone(),
                            Rect {
                                x: inner.x,
                                y: inner.y + 1 + vis_idx as u16,
                                width: inner.width,
                                height: 1,
                            },
                        ));
                    }
                }
            }
        }
    }

    LayoutGeometry {
        status,
        checklist,
        checklist_rows,
        transcript,
        slash_hint,
        activity,
        input,
        hints,
        modal,
        checklist_inner,
        checklist_start_row,
        checklist_visible_rows,
        checklist_footer_rows,
        checklist_display_rows,
    }
}

pub(crate) fn theme_color(hex: &str, fallback: Color) -> Color {
    match parse_hex_rgb(hex) {
        Some((r, g, b)) => Color::Rgb(r, g, b),
        None => fallback,
    }
}

pub fn draw(frame: &mut Frame<'_>, state: &AppState) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }

    let compact = area.height < 12 || area.width < 40;
    let geom = compute_layout(area, state);
    let p = Palette::from_theme(&state.theme);

    frame.render_widget(
        Block::default().style(Style::default().bg(p.bg).fg(p.text)),
        area,
    );
    draw_top_line(frame, geom.status, state, &p);
    if geom.checklist.is_some() {
        draw_checklist_pane(frame, &geom, state);
    }
    if state.has_conversation() {
        draw_transcript(frame, geom.transcript, state, compact);
    } else {
        draw_welcome(frame, geom.transcript, state, &p);
    }
    if let Some(hint_area) = geom.slash_hint {
        let slash_matches = state.matching_slash_commands();
        draw_slash_hint_bar(frame, hint_area, &slash_matches, state);
    }
    if let Some(activity) = geom.activity {
        draw_activity(frame, activity, state, &p);
    }
    draw_prompt(frame, geom.input, state, &p, compact);
    if let Some(hints) = geom.hints {
        draw_hints(frame, hints, &p);
    }

    if let Some(modal) = &state.modal {
        draw_modal(frame, area, modal, state);
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn build_checklist_rows(
    cl: &Checklist,
    state: &AppState,
    inner_width: u16,
) -> Vec<ChecklistDisplayRow> {
    let c = &state.theme.colors;
    let accent = theme_color(&c.accent, Color::Cyan);
    let accent_ink = theme_color(&c.accent_ink, Color::Black);
    let secondary = theme_color(&c.secondary, Color::Yellow);
    let muted = theme_color(&c.muted, Color::DarkGray);
    let danger = theme_color(&c.danger, Color::Red);
    let text_fg = theme_color(&c.text, Color::Reset);

    let max_w = usize::from(inner_width.max(4));
    let mut rows = Vec::new();
    let mut last_section: Option<&str> = None;

    for (idx, item) in cl.items.iter().enumerate() {
        if let Some(sec) = item.section.as_deref()
            && last_section != Some(sec)
        {
            last_section = Some(sec);
            let label = truncate_chars(&sanitize_terminal_text(sec), max_w);
            rows.push(ChecklistDisplayRow {
                item_id: None,
                item_index: None,
                line: Line::from(Span::styled(
                    label,
                    Style::default().fg(secondary).add_modifier(Modifier::BOLD),
                )),
            });
        }

        let selected = idx == state.checklist_selected;
        let icon = item.status.icon();
        let id_prefix = format!("{icon} #{:<2} ", item.id);
        let title_budget = max_w.saturating_sub(id_prefix.chars().count() + 1);
        let clean_title = truncate_chars(&redact_and_sanitize(&item.title), title_budget);

        let icon_color = match item.status {
            ChecklistStatus::Pass => accent,
            ChecklistStatus::Fail => danger,
            ChecklistStatus::Running => secondary,
            ChecklistStatus::Skip => muted,
            ChecklistStatus::Pending => text_fg,
        };
        let row_text = format!(
            "{}{id_prefix}{clean_title}",
            if selected { "▸" } else { " " }
        );
        let style = if selected && state.focus == PaneFocus::Checklist {
            Style::default()
                .fg(accent_ink)
                .bg(accent)
                .add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(icon_color)
        };

        rows.push(ChecklistDisplayRow {
            item_id: Some(item.id.clone()),
            item_index: Some(idx),
            line: Line::from(Span::styled(row_text, style)),
        });
    }

    if rows.is_empty() {
        rows.push(ChecklistDisplayRow {
            item_id: None,
            item_index: None,
            line: Line::from(Span::styled(
                "(no `- [ ]` checklist items)",
                Style::default().fg(muted),
            )),
        });
    }
    rows
}

fn draw_checklist_pane(frame: &mut Frame<'_>, geom: &LayoutGeometry, state: &AppState) {
    let (Some(area), Some(cl)) = (geom.checklist, state.checklist.as_ref()) else {
        return;
    };
    let c = &state.theme.colors;
    let accent = theme_color(&c.accent, Color::Cyan);
    let muted = theme_color(&c.muted, Color::DarkGray);
    let border_fg = if state.focus == PaneFocus::Checklist {
        accent
    } else {
        theme_color(&c.border, Color::Gray)
    };
    let clean_title = truncate_chars(
        &sanitize_terminal_text(&cl.title),
        usize::from(area.width.saturating_sub(6)),
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_fg))
        .title(format!("QA: {clean_title}"));
    frame.render_widget(block, area);

    let Some(inner) = geom.checklist_inner else {
        return;
    };

    // Row 0: progress summary bar
    let summary = cl.summary();
    let bar_cells = 8usize;
    let filled = (usize::from(summary.percent_done) * bar_cells + 50) / 100;
    let filled = filled.min(bar_cells);
    let bar = format!(
        "[{}{}] {}/{} ({}%)",
        "█".repeat(filled),
        "░".repeat(bar_cells - filled),
        summary.passed,
        summary.total,
        summary.percent_done
    );
    let summary_text = truncate_chars(
        &format!(
            "{bar} ✓{} ✗{} ◐{}",
            summary.passed, summary.failed, summary.running
        ),
        usize::from(inner.width),
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            summary_text,
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ))),
        Rect {
            x: inner.x,
            y: inner.y,
            width: inner.width,
            height: 1,
        },
    );

    if geom.checklist_visible_rows > 0 {
        let lines: Vec<Line<'static>> = geom
            .checklist_display_rows
            .iter()
            .skip(geom.checklist_start_row)
            .take(geom.checklist_visible_rows)
            .map(|r| r.line.clone())
            .collect();
        frame.render_widget(
            Paragraph::new(lines),
            Rect {
                x: inner.x,
                y: inner.y + 1,
                width: inner.width,
                height: geom.checklist_visible_rows as u16,
            },
        );
    }

    if geom.checklist_footer_rows >= 2 {
        let footer_y = inner.y + 1 + geom.checklist_visible_rows as u16;
        let selected_ev = cl
            .items
            .get(state.checklist_selected)
            .and_then(|it| it.evidence.as_deref())
            .map(|ev| format!("> {}", redact_and_sanitize(ev)))
            .unwrap_or_else(|| "Ctrl-B/Tab focus · Enter: ask agent".to_string());
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    truncate_chars(&selected_ev, usize::from(inner.width)),
                    Style::default().fg(muted),
                )),
                Line::from(Span::styled(
                    truncate_chars(
                        "j/k Space x:pass !:fail r:run -:skip",
                        usize::from(inner.width),
                    ),
                    Style::default().fg(muted),
                )),
            ]),
            Rect {
                x: inner.x,
                y: footer_y,
                width: inner.width,
                height: 2,
            },
        );
    }
}

fn build_transcript_lines(state: &AppState) -> Vec<Line<'static>> {
    let c = &state.theme.colors;
    let accent = theme_color(&c.accent, Color::Cyan);
    let secondary = theme_color(&c.secondary, Color::Magenta);
    let muted = theme_color(&c.muted, Color::DarkGray);
    let danger = theme_color(&c.danger, Color::Red);
    let text_fg = theme_color(&c.text, Color::Reset);

    let mut lines = Vec::new();
    for entry in &state.entries {
        match &entry.kind {
            EntryKind::User => {
                let mut iter = entry.text.lines();
                if let Some(first) = iter.next() {
                    lines.push(Line::from(vec![
                        Span::styled(
                            "You: ",
                            Style::default().fg(accent).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(first.to_owned(), Style::default().fg(text_fg)),
                    ]));
                }
                for cont in iter {
                    lines.push(Line::from(Span::styled(
                        format!("     {cont}"),
                        Style::default().fg(text_fg),
                    )));
                }
            }
            EntryKind::Thinking => {
                if !state.status.show_thinking {
                    continue;
                }
                for (i, part) in entry.text.split('\n').enumerate() {
                    let prefix = if i == 0 { "[thinking] " } else { "           " };
                    lines.push(Line::from(Span::styled(
                        format!("{prefix}{part}"),
                        Style::default().fg(muted).add_modifier(Modifier::ITALIC),
                    )));
                }
            }
            EntryKind::Assistant => {
                for part in entry.text.split('\n') {
                    lines.push(Line::from(Span::styled(
                        part.to_owned(),
                        Style::default().fg(text_fg),
                    )));
                }
            }
            EntryKind::ToolCall {
                name,
                status,
                detail,
                diff,
            } => {
                let (label, color) = match status {
                    ToolStatus::Running => ("running", secondary),
                    ToolStatus::Done => ("ok", accent),
                    ToolStatus::Error => ("error", danger),
                };
                let mut spans = vec![Span::styled(
                    format!("[tool {name} ({label})]"),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                )];
                if let Some(d) = detail {
                    spans.push(Span::raw(format!(" {d}")));
                }
                lines.push(Line::from(spans));
                if !entry.text.is_empty() {
                    lines.push(Line::from(Span::styled(
                        format!("  {}", entry.text),
                        Style::default().fg(muted),
                    )));
                }
                if let Some(diff_view) = diff {
                    lines.push(Line::from(Span::styled(
                        format!(
                            "  diff {} (+{}/-{})",
                            diff_view.path, diff_view.added, diff_view.removed
                        ),
                        Style::default().fg(secondary),
                    )));
                    for dline in &diff_view.lines {
                        let style = if dline.starts_with('+') && !dline.starts_with("+++") {
                            Style::default().fg(accent)
                        } else if dline.starts_with('-') && !dline.starts_with("---") {
                            Style::default().fg(danger)
                        } else if dline.starts_with("@@") {
                            Style::default().fg(secondary)
                        } else {
                            Style::default().fg(muted)
                        };
                        lines.push(Line::from(Span::styled(format!("  {dline}"), style)));
                    }
                }
            }
            EntryKind::Notice { is_error } => {
                let color = if *is_error { danger } else { secondary };
                for part in entry.text.split('\n') {
                    lines.push(Line::from(Span::styled(
                        format!("[notice] {part}"),
                        Style::default().fg(color),
                    )));
                }
            }
        }
    }
    lines
}

fn wrap_lines(lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
    let max_w = usize::from(width.max(1));
    let mut out = Vec::new();
    for line in lines {
        if line.spans.is_empty() {
            out.push(Line::default());
            continue;
        }
        let mut cur_spans: Vec<Span<'static>> = Vec::new();
        let mut cur_w = 0usize;

        for span in line.spans {
            let style = span.style;
            let mut seg = String::new();
            for grapheme in span.content.graphemes(true) {
                let gw = grapheme.width();
                if cur_w > 0 && cur_w + gw > max_w {
                    if !seg.is_empty() {
                        cur_spans.push(Span::styled(std::mem::take(&mut seg), style));
                    }
                    out.push(Line::from(std::mem::take(&mut cur_spans)));
                    cur_w = 0;
                }
                seg.push_str(grapheme);
                cur_w += gw;
            }
            if !seg.is_empty() {
                cur_spans.push(Span::styled(seg, style));
            }
        }
        out.push(Line::from(cur_spans));
    }
    if out.is_empty() {
        out.push(Line::default());
    }
    out
}

fn draw_transcript(frame: &mut Frame<'_>, area: Rect, state: &AppState, compact: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let border_fg = theme_color(&state.theme.colors.border, Color::Gray);
    let inner = if compact {
        area
    } else {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_fg))
            .title("Transcript");
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    };
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let lines = build_transcript_lines(state);

    let wrapped = wrap_lines(lines, inner.width);
    let total_lines = wrapped.len();
    let paragraph = Paragraph::new(wrapped);
    let max_scroll = total_lines.saturating_sub(usize::from(inner.height));
    let scroll_y = max_scroll
        .saturating_sub(usize::from(state.scroll_from_bottom))
        .min(usize::from(u16::MAX)) as u16;
    frame.render_widget(paragraph.scroll((scroll_y, 0)), inner);
}

fn draw_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    modal: &crate::state::ModalPrompt,
    state: &AppState,
) {
    if area.width < 12 || area.height < 6 {
        return;
    }
    let width = area.width.saturating_sub(4).clamp(10, 76);
    let height = area.height.saturating_sub(2).clamp(6, 20);
    let popup = Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    };

    let c = &state.theme.colors;
    let accent = theme_color(&c.accent, Color::Yellow);
    let accent_ink = theme_color(&c.accent_ink, Color::Black);
    let secondary = theme_color(&c.secondary, Color::Yellow);

    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title("Action Required")
        .style(Style::default().fg(secondary));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        redact_and_sanitize(&modal.question.title),
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    )));
    if let Some(detail) = &modal.question.detail {
        let max_detail_lines = usize::from(inner.height.saturating_sub(5)).max(1);
        for dline in redact_and_sanitize(detail).lines().take(max_detail_lines) {
            lines.push(Line::from(Span::raw(dline.to_owned())));
        }
    }
    lines.push(Line::from(""));
    for (idx, option) in modal.question.options.iter().enumerate() {
        let selected = idx == modal.selected;
        let marker = if selected { "> " } else { "  " };
        let style = if selected {
            Style::default()
                .fg(accent_ink)
                .bg(accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme_color(&c.text, Color::White))
        };
        lines.push(Line::from(Span::styled(
            format!("{marker}{}. {}", idx + 1, redact_and_sanitize(option)),
            style,
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Enter: confirm | Up/Down: select | Esc: deny",
        Style::default().fg(Color::DarkGray),
    )));

    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    frame.render_widget(paragraph, inner);
}

fn draw_slash_hint_bar(
    frame: &mut Frame<'_>,
    area: Rect,
    matches: &[(&'static str, &'static str)],
    state: &AppState,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let c = &state.theme.colors;
    let accent = theme_color(&c.accent, Color::Cyan);
    let muted = theme_color(&c.muted, Color::DarkGray);
    let mut spans = vec![Span::styled(" Tab: ", Style::default().fg(muted))];
    for (idx, (cmd, _desc)) in matches.iter().take(4).enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(muted)));
        }
        spans.push(Span::styled(
            *cmd,
            if idx == 0 {
                Style::default().fg(accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(muted)
            },
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}
