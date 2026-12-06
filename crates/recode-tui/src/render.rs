//! Ratatui rendering for the status bar, transcript pane, input box, and approval modal.

use crate::sanitize::{redact_and_sanitize, sanitize_terminal_text};
use crate::state::{AppState, EntryKind, ToolStatus};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use recode_core::theme::parse_hex_rgb;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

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
    let input_height = if area.height < 6 {
        1
    } else if compact {
        2
    } else {
        3
    };

    let slash_matches = state.matching_slash_commands();
    let show_slash_hint = area.height >= 8 && !slash_matches.is_empty();

    if show_slash_hint {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(1),
                Constraint::Length(input_height),
            ])
            .split(area);

        draw_status_bar(frame, chunks[0], state);
        draw_transcript(frame, chunks[1], state, compact);
        draw_slash_hint_bar(frame, chunks[2], &slash_matches, state);
        draw_input(frame, chunks[3], state, compact);
    } else {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(input_height),
            ])
            .split(area);

        draw_status_bar(frame, chunks[0], state);
        draw_transcript(frame, chunks[1], state, compact);
        draw_input(frame, chunks[2], state, compact);
    }

    if let Some(modal) = &state.modal {
        draw_modal(frame, area, modal, state);
    }
}

fn draw_status_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let s = &state.status;
    let c = &state.theme.colors;
    let working = format!("{} Working", state.spinner_frame());
    let activity = if s.running { working.as_str() } else { "Idle" };
    let meter = match (s.context_used, s.context_window) {
        (Some(used), Some(win)) => format!("ctx {used}/{win}"),
        _ => format!("in:{} out:{}", s.total_input_tokens, s.total_output_tokens),
    };
    let take_part = if s.take_id.is_empty() {
        String::new()
    } else {
        format!(" | {}", sanitize_terminal_text(&s.take_id))
    };
    let badge_part = match &state.theme.ui.tui_status_badge {
        Some(badge) if !badge.is_empty() => format!(" [{}]", sanitize_terminal_text(badge)),
        _ => String::new(),
    };
    let mode_label = match s.mode.as_str() {
        "deep" => "Deep",
        "plan" => "Plan",
        "rush" => "Rush",
        _ => "Smart",
    };
    let line_text = sanitize_terminal_text(&format!(
        " Recode{} | [{}] | {} | gate:{} | {}{} | {}",
        badge_part, mode_label, s.model, s.gate_mode, meter, take_part, activity
    ));
    let bar = Paragraph::new(Line::from(Span::styled(
        line_text,
        Style::default()
            .fg(theme_color(&c.accent_ink, Color::Black))
            .bg(theme_color(&c.accent, Color::Cyan))
            .add_modifier(Modifier::BOLD),
    )));
    frame.render_widget(bar, area);
}

fn build_transcript_lines(
    state: &AppState,
    inner_width: u16,
    inner_height: u16,
) -> Vec<Line<'static>> {
    let c = &state.theme.colors;
    let accent = theme_color(&c.accent, Color::Cyan);
    let secondary = theme_color(&c.secondary, Color::Magenta);
    let muted = theme_color(&c.muted, Color::DarkGray);
    let danger = theme_color(&c.danger, Color::Red);
    let text_fg = theme_color(&c.text, Color::Reset);

    let mut lines = Vec::new();
    if state.entries.is_empty() {
        if inner_height >= 14
            && inner_width >= 52
            && let Some(ascii) = &state.theme.ascii
        {
            for art_line in sanitize_terminal_text(&ascii.art).lines() {
                lines.push(Line::from(Span::styled(
                    art_line.to_owned(),
                    Style::default().fg(accent),
                )));
            }
            if let Some(caption) = &ascii.caption {
                lines.push(Line::from(Span::styled(
                    sanitize_terminal_text(caption),
                    Style::default().fg(muted),
                )));
            }
            lines.push(Line::from(""));
        }
        if inner_height >= 8 && inner_width >= 44 {
            let mode_label = match state.status.mode.as_str() {
                "deep" => "Deep",
                "plan" => "Plan",
                "rush" => "Rush",
                _ => "Smart",
            };
            lines.push(Line::from(vec![
                Span::styled("Model ", Style::default().fg(muted)),
                Span::styled(
                    sanitize_terminal_text(&state.status.model),
                    Style::default().fg(text_fg).add_modifier(Modifier::BOLD),
                ),
                Span::styled("  ·  Mode ", Style::default().fg(muted)),
                Span::styled(
                    mode_label,
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                ),
            ]));
            lines.push(Line::from(Span::styled(
                "Type a task · / commands · @file · !shell · Shift+Tab mode · Up/Down history",
                Style::default().fg(muted),
            )));
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(
            "Enter a prompt below, /help for commands, or /quit to exit.",
            Style::default().fg(muted),
        )));
        return lines;
    }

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
    let lines = build_transcript_lines(state, inner.width, inner.height);

    let wrapped = wrap_lines(lines, inner.width);
    let total_lines = wrapped.len();
    let paragraph = Paragraph::new(wrapped);
    let max_scroll = total_lines.saturating_sub(usize::from(inner.height));
    let scroll_y = max_scroll
        .saturating_sub(usize::from(state.scroll_from_bottom))
        .min(usize::from(u16::MAX)) as u16;
    frame.render_widget(paragraph.scroll((scroll_y, 0)), inner);
}

fn draw_input(frame: &mut Frame<'_>, area: Rect, state: &AppState, compact: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let custom_prefix = state
        .theme
        .ui
        .tui_prompt_prefix
        .as_deref()
        .map(sanitize_terminal_text)
        .filter(|s| !s.is_empty());
    let prefix = custom_prefix.as_deref().unwrap_or("> ");
    let clean_input = redact_and_sanitize(&state.input);
    let display = format!("{prefix}{clean_input}");

    let border_fg = theme_color(&state.theme.colors.border, Color::Gray);
    let inner = if compact {
        area
    } else {
        let title = if state.status.running {
            "Input (working; Ctrl-C cancels)"
        } else {
            "Prompt"
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_fg))
            .title(title);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    };
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let paragraph = Paragraph::new(display).wrap(Wrap { trim: false });
    frame.render_widget(paragraph, inner);

    if state.modal.is_none() {
        let cursor_slice = state
            .input
            .get(..state.cursor.min(state.input.len()))
            .unwrap_or(&state.input);
        let clean_prefix = redact_and_sanitize(cursor_slice);
        let width_cells = prefix.width() + clean_prefix.width();
        let w = usize::from(inner.width.max(1));
        let row_offset = (width_cells / w) as u16;
        let col_offset = (width_cells % w) as u16;
        if row_offset < inner.height {
            frame.set_cursor_position((inner.x + col_offset, inner.y + row_offset));
        }
    }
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
