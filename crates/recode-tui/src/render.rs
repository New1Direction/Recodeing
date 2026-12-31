//! Ratatui rendering for the status bar, transcript pane, input box, and approval modal.

use crate::chrome::{draw_activity, draw_hints, draw_prompt, draw_top_line};
use crate::palette::Palette;
use crate::sanitize::{redact_and_sanitize, sanitize_terminal_text};
use crate::state::{AppState, ModalPrompt, PaneFocus};
use crate::transcript::{draw_transcript, wrap_lines};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};
use recode_core::checklist::{Checklist, ChecklistStatus};
use recode_core::theme::parse_hex_rgb;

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

/// Below this size the prompt loses its border and label, and the top line carries the gate.
const COMPACT_BELOW: (u16, u16) = (40, 12);

fn is_compact(area: Rect) -> bool {
    area.width < COMPACT_BELOW.0 || area.height < COMPACT_BELOW.1
}

pub(crate) fn compute_layout(area: Rect, state: &AppState) -> LayoutGeometry {
    let compact = is_compact(area);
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

    let show_slash_hint = area.height >= 8
        && (!state.matching_slash_commands().is_empty() || !state.matching_at_files().is_empty());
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

    let modal = state.modal.as_ref().and_then(|modal| {
        modal_layout(area, modal, &Palette::from_theme(&state.theme)).map(|(rect, _)| rect)
    });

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

    let compact = is_compact(area);
    let geom = compute_layout(area, state);
    let p = Palette::from_theme(&state.theme);

    frame.render_widget(
        Block::default().style(Style::default().bg(p.bg).fg(p.text)),
        area,
    );
    draw_top_line(frame, geom.status, state, &p, compact);
    if geom.checklist.is_some() {
        draw_checklist_pane(frame, &geom, state);
    }
    draw_transcript(frame, geom.transcript, state, &p);
    if let Some(hint_area) = geom.slash_hint {
        let slash_matches = state.matching_slash_commands();
        if !slash_matches.is_empty() {
            draw_slash_hint_bar(frame, hint_area, &slash_matches, state);
        } else {
            let at_matches = state.matching_at_files();
            draw_at_file_hint_bar(frame, hint_area, &at_matches, state);
        }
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
        theme_color(&c.dim, Color::DarkGray)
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

/// The popup's widest and tallest size, and the screen it needs.
const MODAL_MAX_WIDTH: u16 = 76;
const MODAL_MAX_HEIGHT: u16 = 20;
const MODAL_MIN_HEIGHT: u16 = 6;
const MODAL_MIN_SCREEN: (u16, u16) = (12, 6);
/// Borders and padding around the popup's text: two rows, four columns.
const MODAL_FRAME_ROWS: usize = 2;
const MODAL_FRAME_COLS: u16 = 4;
const MODAL_KEYS: &str = "Enter confirm │ ↑↓ select │ Esc deny";

/// The popup's rows, wrapped to `text_width` and fitted into `max_rows`. When they do not fit,
/// the detail gives way first, so the title, every option and the keys always show. Options that
/// are too many even then scroll, and leave the detail's first rows in sight.
fn modal_lines(
    modal: &ModalPrompt,
    p: &Palette,
    text_width: u16,
    max_rows: usize,
) -> Vec<Line<'static>> {
    let question = &modal.question;
    let title = wrap_lines(
        vec![Line::from(Span::styled(
            redact_and_sanitize(&question.title),
            Style::default()
                .fg(p.secondary)
                .add_modifier(Modifier::BOLD),
        ))],
        text_width,
    );
    let detail = question
        .detail
        .as_deref()
        .map(|detail| {
            let rows = redact_and_sanitize(detail)
                .lines()
                .map(|line| Line::from(Span::styled(line.to_owned(), Style::default().fg(p.text))))
                .collect();
            wrap_lines(rows, text_width)
        })
        .unwrap_or_default();
    let keys = wrap_lines(
        vec![Line::from(Span::styled(
            MODAL_KEYS,
            Style::default().fg(p.muted),
        ))],
        text_width,
    );

    let total_opts = question.options.len();
    let max_opt_rows = max_rows.saturating_sub(title.len() + keys.len() + 2).max(1);
    let (win_start, win_end) = if total_opts > max_opt_rows {
        let max_opt_rows = max_opt_rows - detail.len().min(max_opt_rows / 5);
        let half = max_opt_rows / 2;
        let start = modal
            .selected
            .saturating_sub(half)
            .min(total_opts.saturating_sub(max_opt_rows));
        (start, (start + max_opt_rows).min(total_opts))
    } else {
        (0, total_opts)
    };

    let options = wrap_lines(
        question
            .options
            .iter()
            .enumerate()
            .skip(win_start)
            .take(win_end.saturating_sub(win_start))
            .map(|(idx, option)| {
                let selected = idx == modal.selected;
                let marker = if selected { "> " } else { "  " };
                let style = if selected {
                    Style::default()
                        .fg(p.accent_ink)
                        .bg(p.accent)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(p.text)
                };
                Line::from(Span::styled(
                    format!("{marker}{}. {}", idx + 1, redact_and_sanitize(option)),
                    style,
                ))
            })
            .collect(),
        text_width,
    );

    // Two blank rows: one after the detail, one before the keys.
    let fixed = title.len() + options.len() + keys.len() + 2;
    let detail_room = max_rows.saturating_sub(fixed);
    let mut lines = title;
    if detail.len() > detail_room {
        lines.extend(detail.into_iter().take(detail_room.saturating_sub(1)));
        if detail_room > 0 {
            lines.push(Line::from(Span::styled("…", Style::default().fg(p.muted))));
        }
    } else {
        lines.extend(detail);
    }
    lines.push(Line::default());
    lines.extend(options);
    lines.push(Line::default());
    lines.extend(keys);
    lines
}

/// The popup, centred and only as tall as its wrapped rows, with those rows. `None` when the
/// screen is too small for one.
fn modal_layout(
    area: Rect,
    modal: &ModalPrompt,
    p: &Palette,
) -> Option<(Rect, Vec<Line<'static>>)> {
    if area.width < MODAL_MIN_SCREEN.0 || area.height < MODAL_MIN_SCREEN.1 {
        return None;
    }
    let width = area.width.saturating_sub(4).clamp(10, MODAL_MAX_WIDTH);
    let tallest = area
        .height
        .saturating_sub(2)
        .clamp(MODAL_MIN_HEIGHT, MODAL_MAX_HEIGHT);
    let lines = modal_lines(
        modal,
        p,
        width.saturating_sub(MODAL_FRAME_COLS).max(1),
        usize::from(tallest).saturating_sub(MODAL_FRAME_ROWS),
    );
    let height = u16::try_from(lines.len() + MODAL_FRAME_ROWS)
        .unwrap_or(u16::MAX)
        .clamp(MODAL_MIN_HEIGHT, tallest);
    let rect = Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    };
    Some((rect, lines))
}

fn draw_modal(frame: &mut Frame<'_>, area: Rect, modal: &ModalPrompt, state: &AppState) {
    let p = Palette::from_theme(&state.theme);
    let Some((popup, lines)) = modal_layout(area, modal, &p) else {
        return;
    };

    frame.render_widget(Clear, popup);
    let modal_title = state.local_picker_title().unwrap_or(" Action required ");
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(p.dim))
        .padding(Padding::horizontal(1))
        .title(Span::styled(
            modal_title,
            Style::default()
                .fg(p.secondary)
                .add_modifier(Modifier::BOLD),
        ))
        .style(Style::default().bg(p.panel).fg(p.text));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_slash_hint_bar(
    frame: &mut Frame<'_>,
    area: Rect,
    matches: &[(String, String)],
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
            cmd.clone(),
            if idx == 0 {
                Style::default().fg(accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(muted)
            },
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_at_file_hint_bar(frame: &mut Frame<'_>, area: Rect, matches: &[String], state: &AppState) {
    if area.width == 0 || area.height == 0 || matches.is_empty() {
        return;
    }
    let c = &state.theme.colors;
    let accent = theme_color(&c.accent, Color::Cyan);
    let muted = theme_color(&c.muted, Color::DarkGray);
    let selected = state.at_selected_index(matches.len());
    let win_size = 4usize.min(matches.len());
    let start = selected
        .saturating_sub(win_size / 2)
        .min(matches.len().saturating_sub(win_size));
    let mut spans = vec![Span::styled(
        " @file (↑↓ Tab): ",
        Style::default().fg(muted),
    )];
    for (offset, path) in matches.iter().skip(start).take(win_size).enumerate() {
        if offset > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(muted)));
        }
        let is_sel = start + offset == selected;
        spans.push(Span::styled(
            format!("@{path}"),
            if is_sel {
                Style::default().fg(accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(muted)
            },
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}
