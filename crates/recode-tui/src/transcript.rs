//! The conversation: no box, two columns of padding, a shaded block for each of the person's
//! messages, marks for thinking, tools and notices, light markdown for replies, and a scrollbar
//! when it overflows.

use crate::chrome::welcome_header;
use crate::markdown::markdown_lines;
use crate::palette::Palette;
use crate::sanitize::sanitize_terminal_text;
use crate::state::{AppState, DiffView, EntryKind, ToolStatus};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Columns left empty before the conversation, and kept for the scrollbar after it.
const LEFT_PAD: u16 = 2;
const SCROLLBAR_WIDTH: u16 = 1;
const USER_MARK: &str = " ❯ ";
const USER_CONTINUATION: &str = "   ";
const THINKING_TITLE: &str = "◆ Thinking";
const TOOL_MARK: &str = "● ";
/// A failed tool says so in its mark, not only in its colour.
const TOOL_FAILED_MARK: &str = "✗ ";
const OUTPUT_MARK: &str = "  ⎿ ";
const OUTPUT_CONTINUATION: &str = "    ";

/// Every row of the conversation, before wrapping.
pub(crate) fn transcript_lines(state: &AppState, p: &Palette) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut previous: Option<&EntryKind> = None;
    for entry in &state.entries {
        if matches!(entry.kind, EntryKind::Thinking) && !state.status.show_thinking {
            continue;
        }
        let spaced = match entry.kind {
            EntryKind::User | EntryKind::Thinking => true,
            EntryKind::Assistant => !matches!(previous, Some(EntryKind::Assistant)),
            EntryKind::ToolCall { .. } | EntryKind::Notice { .. } | EntryKind::Meter => false,
        };
        if spaced && !lines.is_empty() {
            lines.push(Line::default());
        }
        let text = sanitize_terminal_text(&entry.text);
        match &entry.kind {
            EntryKind::User => push_user(&mut lines, &text, p),
            EntryKind::Thinking => push_thinking(&mut lines, &text, p),
            EntryKind::Assistant => lines.extend(markdown_lines(&text, p)),
            EntryKind::ToolCall {
                name,
                status,
                detail,
                diff,
            } => {
                push_tool(&mut lines, name, *status, detail.as_deref(), p);
                push_output(&mut lines, &text, p);
                if let Some(diff) = diff {
                    push_diff(&mut lines, diff, p);
                }
            }
            EntryKind::Notice { is_error } => push_notice(&mut lines, &text, *is_error, p),
            EntryKind::Meter => push_meter(&mut lines, &text, p),
        }
        previous = Some(&entry.kind);
    }
    lines
}

/// The person's message: a shaded block with a blank shaded row above and below.
fn push_user(lines: &mut Vec<Line<'static>>, text: &str, p: &Palette) {
    let shade = Style::default().bg(p.card);
    lines.push(Line::default().style(shade));
    for (idx, part) in text.split('\n').enumerate() {
        let mark = if idx == 0 {
            Span::styled(
                USER_MARK,
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
            )
        } else {
            Span::raw(USER_CONTINUATION)
        };
        lines.push(
            Line::from(vec![
                mark,
                Span::styled(part.to_owned(), Style::default().fg(p.text)),
            ])
            .style(shade),
        );
    }
    lines.push(Line::default().style(shade));
}

fn push_thinking(lines: &mut Vec<Line<'static>>, text: &str, p: &Palette) {
    lines.push(Line::from(Span::styled(
        THINKING_TITLE,
        Style::default().fg(p.dim),
    )));
    let body = Style::default().fg(p.dim).add_modifier(Modifier::ITALIC);
    for part in text.split('\n') {
        lines.push(Line::from(Span::styled(format!("  {part}"), body)));
    }
}

fn push_tool(
    lines: &mut Vec<Line<'static>>,
    name: &str,
    status: ToolStatus,
    detail: Option<&str>,
    p: &Palette,
) {
    let (mark, color) = match status {
        ToolStatus::Running => (TOOL_MARK, p.secondary),
        ToolStatus::Done => (TOOL_MARK, p.accent),
        ToolStatus::Error => (TOOL_FAILED_MARK, p.danger),
    };
    let mut spans = vec![
        Span::styled(mark, Style::default().fg(color)),
        Span::styled(
            sanitize_terminal_text(name),
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(detail) = detail {
        spans.push(Span::styled(
            format!(" {}", sanitize_terminal_text(detail)),
            Style::default().fg(p.muted),
        ));
    }
    lines.push(Line::from(spans));
}

/// A tool's output under its name, every line of it: the transcript scrolls, and the end of a
/// shell command's output is usually the part that matters.
fn push_output(lines: &mut Vec<Line<'static>>, text: &str, p: &Palette) {
    let text = text.trim_end_matches('\n');
    if text.is_empty() {
        return;
    }
    for (idx, part) in text.split('\n').enumerate() {
        let mark = if idx == 0 {
            OUTPUT_MARK
        } else {
            OUTPUT_CONTINUATION
        };
        lines.push(Line::from(vec![
            Span::styled(mark, Style::default().fg(p.dim)),
            Span::styled(part.to_owned(), Style::default().fg(p.muted)),
        ]));
    }
}

fn push_diff(lines: &mut Vec<Line<'static>>, diff: &DiffView, p: &Palette) {
    lines.push(Line::from(Span::styled(
        format!(
            "{OUTPUT_CONTINUATION}diff {} (+{}/-{})",
            sanitize_terminal_text(&diff.path),
            diff.added,
            diff.removed
        ),
        Style::default().fg(p.secondary),
    )));
    for line in &diff.lines {
        let color = if line.starts_with('+') && !line.starts_with("+++") {
            p.accent
        } else if line.starts_with('-') && !line.starts_with("---") {
            p.danger
        } else if line.starts_with("@@") {
            p.secondary
        } else {
            p.muted
        };
        lines.push(Line::from(Span::styled(
            format!("{OUTPUT_CONTINUATION}{}", sanitize_terminal_text(line)),
            Style::default().fg(color),
        )));
    }
}

/// `meter step 3 · context …`: the word in the accent colour, the counts quiet.
fn push_meter(lines: &mut Vec<Line<'static>>, text: &str, p: &Palette) {
    for part in text.split('\n') {
        lines.push(Line::from(vec![
            Span::styled("meter ", Style::default().fg(p.accent)),
            Span::styled(part.to_owned(), Style::default().fg(p.muted)),
        ]));
    }
}

fn push_notice(lines: &mut Vec<Line<'static>>, text: &str, is_error: bool, p: &Palette) {
    let (mark, color) = if is_error {
        ("✗ ", p.danger)
    } else {
        ("· ", p.muted)
    };
    for part in text.split('\n') {
        lines.push(Line::from(vec![
            Span::styled(mark, Style::default().fg(color)),
            Span::styled(part.to_owned(), Style::default().fg(color)),
        ]));
    }
}

/// One grapheme of a line: which span it came from, where in that span's text, and how wide.
struct Cell {
    span: usize,
    start: usize,
    end: usize,
    width: usize,
    space: bool,
}

/// Wrap each line to `width` cells, breaking between words. A word longer than half the row
/// breaks where the row ends instead, so nothing is pushed far to the next row. A line's own
/// style carries onto every row it makes, and a row with a background is padded to the full
/// width so a shaded block stays a block.
pub(crate) fn wrap_lines(lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
    let max_w = usize::from(width.max(1));
    let mut out = Vec::new();
    for line in lines {
        let line_style = line.style;
        let shaded = line_style.bg.is_some();
        let spans: Vec<(String, Style)> = line
            .spans
            .into_iter()
            .map(|span| {
                let style = if shaded {
                    line_style.patch(span.style)
                } else {
                    span.style
                };
                (span.content.into_owned(), style)
            })
            .collect();
        for (row, used) in break_rows(line_cells(&spans), max_w) {
            let mut row_spans = spans_of(&row, &spans);
            if shaded && used < max_w {
                row_spans.push(Span::styled(" ".repeat(max_w - used), line_style));
            }
            out.push(Line::from(row_spans).style(line_style));
        }
    }
    out
}

fn line_cells(spans: &[(String, Style)]) -> Vec<Cell> {
    let mut cells = Vec::new();
    for (span, (text, _)) in spans.iter().enumerate() {
        for (start, grapheme) in text.grapheme_indices(true) {
            cells.push(Cell {
                span,
                start,
                end: start + grapheme.len(),
                width: grapheme.width(),
                space: grapheme == " ",
            });
        }
    }
    cells
}

fn cells_width(cells: &[Cell]) -> usize {
    cells.iter().map(|cell| cell.width).sum()
}

/// Split one line's cells into rows of at most `max_w` cells.
fn break_rows(cells: Vec<Cell>, max_w: usize) -> Vec<(Vec<Cell>, usize)> {
    let mut rows = Vec::new();
    let mut row: Vec<Cell> = Vec::new();
    let mut used = 0usize;
    let mut last_space: Option<usize> = None;
    for cell in cells {
        if used > 0 && used + cell.width > max_w {
            if cell.space {
                rows.push((std::mem::take(&mut row), used));
                used = 0;
                last_space = None;
                continue;
            }
            let tail_w = last_space.map(|at| cells_width(&row[at + 1..]));
            match (last_space, tail_w) {
                (Some(at), Some(tail_w)) if at > 0 && tail_w <= max_w / 2 => {
                    let tail = row.split_off(at + 1);
                    row.pop();
                    let head_w = cells_width(&row);
                    rows.push((std::mem::replace(&mut row, tail), head_w));
                    used = tail_w;
                }
                _ => {
                    rows.push((std::mem::take(&mut row), used));
                    used = 0;
                }
            }
            last_space = None;
            if used > 0 && used + cell.width > max_w {
                rows.push((std::mem::take(&mut row), used));
                used = 0;
            }
        }
        if cell.space {
            last_space = Some(row.len());
        }
        used += cell.width;
        row.push(cell);
    }
    rows.push((row, used));
    rows
}

/// The spans of one row: runs of cells from the same span, cut from that span's text.
fn spans_of(row: &[Cell], spans: &[(String, Style)]) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut run: Option<(usize, usize, usize)> = None;
    for cell in row {
        run = match run {
            Some((span, start, end)) if span == cell.span && end == cell.start => {
                Some((span, start, cell.end))
            }
            Some((span, start, end)) => {
                let (text, style) = &spans[span];
                out.push(Span::styled(text[start..end].to_owned(), *style));
                Some((cell.span, cell.start, cell.end))
            }
            None => Some((cell.span, cell.start, cell.end)),
        };
    }
    if let Some((span, start, end)) = run {
        let (text, style) = &spans[span];
        out.push(Span::styled(text[start..end].to_owned(), *style));
    }
    out
}

/// The conversation, scrolled to the bottom unless the person scrolled up.
pub(crate) fn draw_transcript(frame: &mut Frame<'_>, area: Rect, state: &AppState, p: &Palette) {
    let inner = Rect {
        x: area.x.saturating_add(LEFT_PAD.min(area.width)),
        width: area.width.saturating_sub(LEFT_PAD + SCROLLBAR_WIDTH),
        ..area
    };
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let mut lines = if state.has_conversation() {
        Vec::new()
    } else {
        welcome_header(state, p, inner.width, inner.height)
    };
    lines.extend(transcript_lines(state, p));
    let rows = wrap_lines(lines, inner.width);
    let total = rows.len();
    let max_scroll = total.saturating_sub(usize::from(inner.height));
    let scroll = max_scroll.saturating_sub(usize::from(state.scroll_from_bottom));
    let scroll_y = u16::try_from(scroll).unwrap_or(u16::MAX);
    frame.render_widget(Paragraph::new(rows).scroll((scroll_y, 0)), inner);

    if max_scroll > 0 {
        let mut scrollbar = ScrollbarState::new(max_scroll).position(scroll);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(None)
                .thumb_style(Style::default().fg(p.dim)),
            area,
            &mut scrollbar,
        );
    }
}
