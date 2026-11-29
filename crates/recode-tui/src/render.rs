//! Ratatui rendering for the status bar, transcript pane, input box, and approval modal.

use crate::sanitize::{redact_and_sanitize, sanitize_terminal_text};
use crate::state::{AppState, EntryKind, ToolStatus};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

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

    if let Some(modal) = &state.modal {
        draw_modal(frame, area, modal);
    }
}

fn draw_status_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let s = &state.status;
    let activity = if s.running { "Working..." } else { "Idle" };
    let meter = match (s.context_used, s.context_window) {
        (Some(used), Some(win)) => format!("ctx {used}/{win}"),
        _ => format!("in:{} out:{}", s.total_input_tokens, s.total_output_tokens),
    };
    let take_part = if s.take_id.is_empty() {
        String::new()
    } else {
        format!(" | {}", sanitize_terminal_text(&s.take_id))
    };
    let line_text = sanitize_terminal_text(&format!(
        " Recode | {} | gate:{} | {}{} | {}",
        s.model, s.gate_mode, meter, take_part, activity
    ));
    let bar = Paragraph::new(Line::from(Span::styled(
        line_text,
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    frame.render_widget(bar, area);
}

fn build_transcript_lines(state: &AppState) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if state.entries.is_empty() {
        lines.push(Line::from(Span::styled(
            "Enter a prompt below, /help for commands, or /quit to exit.",
            Style::default().fg(Color::DarkGray),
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
                            Style::default()
                                .fg(Color::Cyan)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(first.to_owned()),
                    ]));
                }
                for cont in iter {
                    lines.push(Line::from(Span::raw(format!("     {cont}"))));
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
                        Style::default()
                            .fg(Color::DarkGray)
                            .add_modifier(Modifier::ITALIC),
                    )));
                }
            }
            EntryKind::Assistant => {
                for part in entry.text.split('\n') {
                    lines.push(Line::from(Span::raw(part.to_owned())));
                }
            }
            EntryKind::ToolCall {
                name,
                status,
                detail,
                diff,
            } => {
                let (label, color) = match status {
                    ToolStatus::Running => ("running", Color::Yellow),
                    ToolStatus::Done => ("ok", Color::Green),
                    ToolStatus::Error => ("error", Color::Red),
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
                        Style::default().fg(Color::Gray),
                    )));
                }
                if let Some(diff_view) = diff {
                    lines.push(Line::from(Span::styled(
                        format!(
                            "  diff {} (+{}/-{})",
                            diff_view.path, diff_view.added, diff_view.removed
                        ),
                        Style::default().fg(Color::Magenta),
                    )));
                    for dline in &diff_view.lines {
                        let style = if dline.starts_with('+') && !dline.starts_with("+++") {
                            Style::default().fg(Color::Green)
                        } else if dline.starts_with('-') && !dline.starts_with("---") {
                            Style::default().fg(Color::Red)
                        } else if dline.starts_with("@@") {
                            Style::default().fg(Color::Cyan)
                        } else {
                            Style::default().fg(Color::DarkGray)
                        };
                        lines.push(Line::from(Span::styled(format!("  {dline}"), style)));
                    }
                }
            }
            EntryKind::Notice { is_error } => {
                let color = if *is_error { Color::Red } else { Color::Yellow };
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
    let lines = build_transcript_lines(state);
    let inner = if compact {
        area
    } else {
        let block = Block::default().borders(Borders::ALL).title("Transcript");
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    };
    if inner.width == 0 || inner.height == 0 {
        return;
    }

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
    let prefix = "> ";
    let clean_input = redact_and_sanitize(&state.input);
    let display = format!("{prefix}{clean_input}");

    let inner = if compact {
        area
    } else {
        let title = if state.status.running {
            "Input (working; Ctrl-C cancels)"
        } else {
            "Prompt"
        };
        let block = Block::default().borders(Borders::ALL).title(title);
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

fn draw_modal(frame: &mut Frame<'_>, area: Rect, modal: &crate::state::ModalPrompt) {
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

    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .title("Action Required")
        .style(Style::default().fg(Color::Yellow));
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
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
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
