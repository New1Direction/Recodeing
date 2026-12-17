//! The conversation: no box, two columns of padding, a shaded block for each of the person's
//! messages, marks for thinking, tools and notices, light markdown for replies, and a scrollbar
//! when it overflows.

use crate::chrome::welcome_header;
use crate::markdown::markdown_lines;
use crate::palette::Palette;
use crate::sanitize::sanitize_terminal_text;
use crate::state::{AppState, DiffView, EntryKind, ToolStatus, TranscriptEntry};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState};
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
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
#[cfg(test)]
pub(crate) fn transcript_lines(state: &AppState, p: &Palette) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (unit, spaced) in display_units(state, false) {
        if spaced && !lines.is_empty() {
            lines.push(Line::default());
        }
        match unit {
            Unit::Entry(idx) => push_entry(&mut lines, &state.entries[idx], p),
            Unit::Steps(members) => {
                let entries: Vec<&TranscriptEntry> =
                    members.iter().map(|&idx| &state.entries[idx]).collect();
                push_steps(&mut lines, &entries, p);
            }
        }
    }
    lines
}

/// What the conversation shows as one block.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Unit {
    /// One entry, drawn in full.
    Entry(usize),
    /// A run of finished steps, folded into one line.
    Steps(Vec<usize>),
}

/// The blocks the conversation shows, in order, each with whether a blank row goes above it.
/// Hidden thinking is left out. Unless every step is shown, finished steps next to each other
/// (with only hidden thinking between them) fold into one block; a step still running is drawn on
/// its own, so the person sees what the agent is doing now.
fn display_units(state: &AppState, has_header: bool) -> Vec<(Unit, bool)> {
    let mut units: Vec<(Unit, bool)> = Vec::new();
    let mut previous: Option<&EntryKind> = None;
    let mut has_prior_lines = has_header;
    for (idx, entry) in state.entries.iter().enumerate() {
        if matches!(entry.kind, EntryKind::Thinking) && !state.status.show_thinking {
            continue;
        }
        let finished_step = !state.show_steps
            && matches!(
                entry.kind,
                EntryKind::ToolCall {
                    status: ToolStatus::Done | ToolStatus::Error,
                    ..
                }
            );
        if finished_step
            && matches!(previous, Some(EntryKind::ToolCall { .. }))
            && let Some((Unit::Steps(members), _)) = units.last_mut()
        {
            members.push(idx);
            continue;
        }
        let spaced = has_prior_lines
            && match entry.kind {
                EntryKind::User | EntryKind::Thinking => true,
                EntryKind::Assistant => !matches!(previous, Some(EntryKind::Assistant)),
                EntryKind::ToolCall { .. } | EntryKind::Notice { .. } | EntryKind::Meter => false,
            };
        let unit = if finished_step {
            Unit::Steps(vec![idx])
        } else {
            Unit::Entry(idx)
        };
        units.push((unit, spaced));
        has_prior_lines = true;
        previous = Some(&entry.kind);
    }
    units
}

/// One entry, in full.
fn push_entry(lines: &mut Vec<Line<'static>>, entry: &TranscriptEntry, p: &Palette) {
    let text = sanitize_terminal_text(&entry.text);
    match &entry.kind {
        EntryKind::User => push_user(lines, &text, p),
        EntryKind::Thinking => push_thinking(lines, &text, p),
        EntryKind::Assistant => lines.extend(markdown_lines(&text, p)),
        EntryKind::ToolCall {
            name,
            status,
            detail,
            diff,
        } => {
            push_tool(lines, name, *status, detail.as_deref(), p);
            push_output(lines, &text, p);
            if let Some(diff) = diff {
                push_diff(lines, diff, p);
            }
        }
        EntryKind::Notice { is_error } => push_notice(lines, &text, *is_error, p),
        EntryKind::Meter => push_meter(lines, &text, p),
    }
}

/// Finished steps in one line: what the agent read, ran and changed, how many steps failed, and
/// the key that shows them all.
fn push_steps(lines: &mut Vec<Line<'static>>, entries: &[&TranscriptEntry], p: &Palette) {
    let summary = steps_summary(entries);
    let mut spans = vec![
        Span::styled(TOOL_MARK, Style::default().fg(p.accent)),
        Span::styled(summary.text, Style::default().fg(p.text)),
    ];
    if summary.failed > 0 {
        spans.push(Span::styled(
            format!(
                " · {} {} failed",
                summary.failed,
                if summary.failed == 1 { "step" } else { "steps" }
            ),
            Style::default().fg(p.danger),
        ));
    }
    spans.push(Span::styled("  ctrl+o to show", Style::default().fg(p.dim)));
    lines.push(Line::from(spans));
}

/// The words for a run of finished steps, and how many of them failed.
#[derive(Debug, PartialEq, Eq)]
struct StepsSummary {
    text: String,
    failed: usize,
}

fn steps_summary(entries: &[&TranscriptEntry]) -> StepsSummary {
    let mut read: Vec<String> = Vec::new();
    let mut commands = 0usize;
    let mut searches = 0usize;
    let mut recalled = false;
    let mut edited: Vec<(String, u32, u32)> = Vec::new();
    let mut other: Vec<(String, usize)> = Vec::new();
    let mut failed = 0usize;
    for entry in entries {
        let EntryKind::ToolCall {
            name,
            status,
            detail,
            diff,
        } = &entry.kind
        else {
            continue;
        };
        if matches!(status, ToolStatus::Error) {
            failed += 1;
            continue;
        }
        let shown = |d: &Option<String>| d.as_deref().map(sanitize_terminal_text);
        match name.as_str() {
            "read_file" => {
                if let Some(path) = shown(detail)
                    && !read.contains(&path)
                {
                    read.push(path);
                }
            }
            "execute_command" | "vm_exec" => commands += 1,
            "list_files" | "find_files" | "search_code" | "list_symbols" | "code_impact" => {
                searches += 1
            }
            name if name.starts_with("recall_") => recalled = true,
            "patch" | "write_file" | "edit_file" | "move_file" | "delete_file" => {
                let (path, added, removed) = match diff {
                    Some(diff) => (sanitize_terminal_text(&diff.path), diff.added, diff.removed),
                    None => (shown(detail).unwrap_or_else(|| "a file".to_owned()), 0, 0),
                };
                match edited.iter_mut().find(|(p, _, _)| *p == path) {
                    Some(slot) => {
                        slot.1 += added;
                        slot.2 += removed;
                    }
                    None => edited.push((path, added, removed)),
                }
            }
            name => match other.iter_mut().find(|(n, _)| n == name) {
                Some(slot) => slot.1 += 1,
                None => other.push((sanitize_terminal_text(name), 1)),
            },
        }
    }
    let mut parts: Vec<String> = Vec::new();
    match read.len() {
        0 => {}
        1..=3 => parts.push(format!("read {}", read.join(", "))),
        n => parts.push(format!("read {n} files")),
    }
    if searches > 0 {
        parts.push(if searches == 1 {
            "searched the project".to_owned()
        } else {
            format!("searched the project {searches} times")
        });
    }
    if recalled {
        parts.push("checked earlier conversations".to_owned());
    }
    if commands > 0 {
        parts.push(if commands == 1 {
            "ran a command".to_owned()
        } else {
            format!("ran {commands} commands")
        });
    }
    match edited.len() {
        0 => {}
        1..=3 => {
            let files: Vec<String> = edited
                .iter()
                .map(|(path, added, removed)| {
                    if *added == 0 && *removed == 0 {
                        path.clone()
                    } else {
                        format!("{path} (+{added} -{removed})")
                    }
                })
                .collect();
            parts.push(format!("edited {}", files.join(", ")));
        }
        n => {
            let added: u32 = edited.iter().map(|e| e.1).sum();
            let removed: u32 = edited.iter().map(|e| e.2).sum();
            parts.push(format!("edited {n} files (+{added} -{removed})"));
        }
    }
    for (name, count) in other {
        parts.push(if count == 1 {
            format!("used {name}")
        } else {
            format!("used {name} {count} times")
        });
    }
    let mut text = if parts.is_empty() {
        if failed == 1 {
            "1 step".to_owned()
        } else {
            format!("{failed} steps")
        }
    } else {
        parts.join(", ")
    };
    if let Some(first) = text.get(..1) {
        text = first.to_uppercase() + &text[1..];
    }
    StepsSummary { text, failed }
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

struct CachedEntryRows {
    fingerprint: u64,
    rows: Vec<Line<'static>>,
}

#[derive(Default)]
struct TranscriptWrapCache {
    width: u16,
    show_thinking: bool,
    show_steps: bool,
    palette: Option<Palette>,
    entries: Vec<CachedEntryRows>,
}

thread_local! {
    static WRAP_CACHE: RefCell<TranscriptWrapCache> = RefCell::new(TranscriptWrapCache::default());
}

fn entry_fingerprint(entry: &TranscriptEntry, spaced: bool) -> u64 {
    let mut h = DefaultHasher::new();
    spaced.hash(&mut h);
    entry.text.hash(&mut h);
    match &entry.kind {
        EntryKind::User => 1u8.hash(&mut h),
        EntryKind::Thinking => 2u8.hash(&mut h),
        EntryKind::Assistant => 3u8.hash(&mut h),
        EntryKind::ToolCall {
            name,
            status,
            detail,
            diff,
        } => {
            4u8.hash(&mut h);
            name.hash(&mut h);
            let status_code: u8 = match status {
                ToolStatus::Running => 0,
                ToolStatus::Done => 1,
                ToolStatus::Error => 2,
            };
            status_code.hash(&mut h);
            detail.hash(&mut h);
            if let Some(d) = diff {
                true.hash(&mut h);
                d.path.hash(&mut h);
                d.added.hash(&mut h);
                d.removed.hash(&mut h);
                d.lines.hash(&mut h);
            } else {
                false.hash(&mut h);
            }
        }
        EntryKind::Notice { is_error } => {
            5u8.hash(&mut h);
            is_error.hash(&mut h);
        }
        EntryKind::Meter => 6u8.hash(&mut h),
    }
    h.finish()
}

fn render_unit_wrapped(
    state: &AppState,
    unit: &Unit,
    spaced: bool,
    width: u16,
    p: &Palette,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if spaced {
        lines.push(Line::default());
    }
    match unit {
        Unit::Entry(idx) => push_entry(&mut lines, &state.entries[*idx], p),
        Unit::Steps(members) => {
            let entries: Vec<&TranscriptEntry> =
                members.iter().map(|&idx| &state.entries[idx]).collect();
            push_steps(&mut lines, &entries, p);
        }
    }
    wrap_lines(lines, width)
}

fn unit_fingerprint(state: &AppState, unit: &Unit, spaced: bool) -> u64 {
    match unit {
        Unit::Entry(idx) => entry_fingerprint(&state.entries[*idx], spaced),
        Unit::Steps(members) => {
            let mut h = DefaultHasher::new();
            7u8.hash(&mut h);
            spaced.hash(&mut h);
            for &idx in members {
                entry_fingerprint(&state.entries[idx], false).hash(&mut h);
            }
            h.finish()
        }
    }
}

/// Update the thread-local per-entry wrap cache and return only the visible viewport rows plus
/// total wrapped row count, avoiding O(H) markdown/grapheme re-wrapping and full-history clones.
fn visible_transcript_rows(
    state: &AppState,
    p: &Palette,
    width: u16,
    height: u16,
) -> (Vec<Line<'static>>, usize, usize, usize) {
    let header_rows = if state.has_conversation() {
        Vec::new()
    } else {
        wrap_lines(welcome_header(state, p, width, height), width)
    };
    let visible_units: Vec<(Unit, bool, u64)> = display_units(state, !header_rows.is_empty())
        .into_iter()
        .map(|(unit, spaced)| {
            let fp = unit_fingerprint(state, &unit, spaced);
            (unit, spaced, fp)
        })
        .collect();

    WRAP_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.width != width
            || cache.show_thinking != state.status.show_thinking
            || cache.show_steps != state.show_steps
            || cache.palette != Some(*p)
        {
            cache.width = width;
            cache.show_thinking = state.status.show_thinking;
            cache.show_steps = state.show_steps;
            cache.palette = Some(*p);
            cache.entries.clear();
        }
        cache.entries.truncate(visible_units.len());
        let mut total = header_rows.len();
        for (pos, (unit, spaced, fp)) in visible_units.iter().enumerate() {
            let (spaced, fp) = (*spaced, *fp);
            let hit = cache.entries.get(pos).is_some_and(|c| c.fingerprint == fp);
            if !hit {
                let rows = render_unit_wrapped(state, unit, spaced, width, p);
                if pos < cache.entries.len() {
                    cache.entries[pos] = CachedEntryRows {
                        fingerprint: fp,
                        rows,
                    };
                } else {
                    cache.entries.push(CachedEntryRows {
                        fingerprint: fp,
                        rows,
                    });
                }
            }
            total += cache.entries[pos].rows.len();
        }

        let viewport = usize::from(height);
        let max_scroll = total.saturating_sub(viewport);
        let scroll = max_scroll.saturating_sub(usize::from(state.scroll_from_bottom));
        let end = (scroll + viewport).min(total);

        let mut window = Vec::with_capacity(end.saturating_sub(scroll));
        let mut cursor = 0usize;
        for slice in std::iter::once(header_rows.as_slice())
            .chain(cache.entries.iter().map(|c| c.rows.as_slice()))
        {
            let slice_end = cursor + slice.len();
            if slice_end > scroll && cursor < end {
                let lo = scroll.saturating_sub(cursor);
                let hi = (end - cursor).min(slice.len());
                window.extend(slice[lo..hi].iter().cloned());
            }
            cursor = slice_end;
            if cursor >= end {
                break;
            }
        }
        (window, total, max_scroll, scroll)
    })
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
    let (visible_rows, _total, max_scroll, scroll) =
        visible_transcript_rows(state, p, inner.width, inner.height);
    frame.render_widget(Paragraph::new(visible_rows), inner);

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

#[cfg(test)]
mod cache_tests {
    use super::*;
    use crate::state::StatusInfo;

    #[test]
    fn cached_viewport_rows_match_full_wrap_and_speed_up_redraws() {
        let status = StatusInfo {
            model: "test-model".into(),
            provider: "mock".into(),
            mode: "smart".into(),
            gate_mode: "ask".into(),
            take_id: "tk_01".into(),
            context_used: None,
            context_window: None,
            total_input_tokens: 0,
            total_output_tokens: 0,
            running: true,
            show_thinking: false,
            spinner_tick: 0,
            project: None,
            booth: None,
            network: None,
            unplugged: false,
        };
        let mut state = AppState::new(status, Vec::new());
        for i in 0..120 {
            state.entries.push(TranscriptEntry {
                kind: EntryKind::User,
                text: format!(
                    "Question {i}: check performance of wrapping long lines in transcript"
                ),
            });
            state.entries.push(TranscriptEntry {
                kind: EntryKind::Assistant,
                text: format!(
                    "Answer {i}: **bold** and `inline_code` with unicode café — line wrapping across columns for cache verification."
                ),
            });
        }
        let palette = Palette::from_theme(&state.theme);
        let width = 64u16;
        let height = 24u16;

        let t0 = std::time::Instant::now();
        let full = wrap_lines(transcript_lines(&state, &palette), width);
        let full_us = t0.elapsed().as_micros();

        let (first_window, total, max_scroll, scroll) =
            visible_transcript_rows(&state, &palette, width, height);
        assert_eq!(total, full.len());
        assert_eq!(first_window, full[scroll..scroll + usize::from(height)]);

        // Streaming append to last entry should hit cache on all 239 prior entries.
        if let Some(last) = state.entries.last_mut() {
            last.text.push_str(" more streamed text.");
        }
        let t1 = std::time::Instant::now();
        let (second_window, total2, _, scroll2) =
            visible_transcript_rows(&state, &palette, width, height);
        let cached_us = t1.elapsed().as_micros();
        let full2 = wrap_lines(transcript_lines(&state, &palette), width);
        assert_eq!(total2, full2.len());
        assert_eq!(second_window, full2[scroll2..scroll2 + usize::from(height)]);
        assert!(max_scroll > 0);
        eprintln!(
            "TUI transcript wrap cache (240 entries): uncached={full_us}us cached_stream_delta={cached_us}us speedup={:.2}x",
            full_us as f64 / cached_us.max(1) as f64
        );
    }
}

#[cfg(test)]
mod steps_tests {
    use super::*;
    use crate::state::StatusInfo;

    fn status() -> StatusInfo {
        StatusInfo {
            model: "m".into(),
            provider: "mock".into(),
            mode: "smart".into(),
            gate_mode: "workspace".into(),
            take_id: "tk_01".into(),
            context_used: None,
            context_window: None,
            total_input_tokens: 0,
            total_output_tokens: 0,
            running: false,
            show_thinking: false,
            spinner_tick: 0,
            project: None,
            booth: None,
            network: None,
            unplugged: false,
        }
    }

    fn step(name: &str, status: ToolStatus, detail: Option<&str>, text: &str) -> TranscriptEntry {
        TranscriptEntry {
            kind: EntryKind::ToolCall {
                name: name.into(),
                status,
                detail: detail.map(str::to_owned),
                diff: None,
            },
            text: text.into(),
        }
    }

    fn edit(path: &str, added: u32, removed: u32) -> TranscriptEntry {
        TranscriptEntry {
            kind: EntryKind::ToolCall {
                name: "patch".into(),
                status: ToolStatus::Done,
                detail: None,
                diff: Some(DiffView {
                    path: path.into(),
                    lines: vec!["-a".into(), "+b".into()],
                    added,
                    removed,
                }),
            },
            text: "Applied 1 edit(s)".into(),
        }
    }

    fn text_of(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn finished_steps_fold_into_one_line_that_says_what_happened() {
        let mut state = AppState::new(status(), Vec::new());
        state.entries.push(TranscriptEntry {
            kind: EntryKind::User,
            text: "the test fails, fix it".into(),
        });
        state
            .entries
            .push(step("list_files", ToolStatus::Done, None, "\"app.py\""));
        state.entries.push(TranscriptEntry {
            kind: EntryKind::Thinking,
            text: "hidden".into(),
        });
        state.entries.push(step(
            "read_file",
            ToolStatus::Done,
            Some("app.py"),
            "1: def add",
        ));
        state.entries.push(step(
            "read_file",
            ToolStatus::Done,
            Some("test_app.py"),
            "1: from",
        ));
        state
            .entries
            .push(step("patch", ToolStatus::Error, None, "needs a review"));
        state.entries.push(edit("app.py", 1, 1));
        state.entries.push(step(
            "execute_command",
            ToolStatus::Done,
            Some("pytest"),
            "exit 0",
        ));
        state.entries.push(TranscriptEntry {
            kind: EntryKind::Assistant,
            text: "Fixed.".into(),
        });
        let p = Palette::from_theme(&state.theme);
        let shown = text_of(&transcript_lines(&state, &p));
        assert!(
            shown.contains(
                "● Read app.py, test_app.py, searched the project, ran a command, edited app.py (+1 -1) · 1 step failed  ctrl+o to show"
            ),
            "{shown}"
        );
        assert!(!shown.contains("1: def add"), "{shown}");
        assert!(!shown.contains("-a"), "the diff is folded: {shown}");
        assert!(shown.contains("Fixed."), "{shown}");

        state.show_steps = true;
        let all = text_of(&transcript_lines(&state, &p));
        assert!(all.contains("● read_file app.py"), "{all}");
        assert!(all.contains("1: def add"), "{all}");
        assert!(all.contains("✗ patch"), "{all}");
        assert!(!all.contains("ctrl+o"), "{all}");
    }

    #[test]
    fn a_running_step_shows_on_its_own_and_text_between_steps_splits_them() {
        let mut state = AppState::new(status(), Vec::new());
        state
            .entries
            .push(step("read_file", ToolStatus::Done, Some("a.rs"), "1: x"));
        state.entries.push(TranscriptEntry {
            kind: EntryKind::Assistant,
            text: "Now the tests.".into(),
        });
        state.entries.push(step(
            "execute_command",
            ToolStatus::Done,
            Some("make"),
            "exit 0",
        ));
        state.entries.push(step(
            "execute_command",
            ToolStatus::Running,
            Some("cargo test"),
            "",
        ));
        let units: Vec<Unit> = display_units(&state, false)
            .into_iter()
            .map(|(unit, _)| unit)
            .collect();
        assert_eq!(
            units,
            vec![
                Unit::Steps(vec![0]),
                Unit::Entry(1),
                Unit::Steps(vec![2]),
                Unit::Entry(3)
            ]
        );
        let p = Palette::from_theme(&state.theme);
        let shown = text_of(&transcript_lines(&state, &p));
        assert!(shown.contains("● Read a.rs"), "{shown}");
        assert!(shown.contains("● execute_command cargo test"), "{shown}");
    }

    #[test]
    fn many_files_and_unknown_tools_are_counted() {
        let entries = [
            step("read_file", ToolStatus::Done, Some("a"), ""),
            step("read_file", ToolStatus::Done, Some("b"), ""),
            step("read_file", ToolStatus::Done, Some("c"), ""),
            step("read_file", ToolStatus::Done, Some("d"), ""),
            step("web_fetch", ToolStatus::Done, None, ""),
            step("web_fetch", ToolStatus::Done, None, ""),
            step("recall_read", ToolStatus::Done, None, "{}"),
        ];
        let refs: Vec<&TranscriptEntry> = entries.iter().collect();
        assert_eq!(
            steps_summary(&refs),
            StepsSummary {
                text: "Read 4 files, checked earlier conversations, used web_fetch 2 times".into(),
                failed: 0
            }
        );
        let failed = [step("patch", ToolStatus::Error, None, "")];
        let refs: Vec<&TranscriptEntry> = failed.iter().collect();
        assert_eq!(
            steps_summary(&refs),
            StepsSummary {
                text: "1 step".into(),
                failed: 1
            }
        );
    }
}
