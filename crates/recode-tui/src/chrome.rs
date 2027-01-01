//! The frame around the conversation: the top line, the welcome card, the activity line, the
//! prompt box and the key hints.

use crate::palette::Palette;
use crate::sanitize::{redact_and_sanitize, sanitize_terminal_text};
use crate::state::{AppState, PaneFocus, StatusInfo};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding, Paragraph, Wrap};
use recode_core::work_mode::WorkMode;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const WORDMARK: &str = "RECODEING";
const DEFAULT_TIPS: &str = "Type a task · Ctrl-P model · / commands · @ file · ! shell";
const DEFAULT_PLACEHOLDER: &str = "Ask Recodeing to do something";
const DEFAULT_PROMPT_PREFIX: &str = "❯ ";
const HINTS: &[(&str, &str)] = &[
    ("Ctrl-P", "model"),
    ("Ctrl-Y", "copy"),
    ("Shift+Tab", "mode"),
    ("/", "commands"),
    ("@", "file"),
    ("!", "shell"),
    ("Ctrl-C", "cancel"),
];
/// What the welcome card says in unplugged mode.
const UNPLUGGED_NOTE: &str = "Unplugged: the model gets one tool and a meter, and may edit its own context. Permissions, the sandbox and the spend limit still apply.";
/// The theme's ASCII art shows only when the welcome area is at least this big.
const ART_MIN_WIDTH: u16 = 52;
const ART_MIN_HEIGHT: u16 = 14;

/// The plain name shown for a stored mode id (`rush`, `smart`, `deep`, `plan`).
pub(crate) fn mode_label(mode: &str) -> &'static str {
    WorkMode::from_name(mode).map_or("Standard", WorkMode::label)
}

/// A token count in a few characters: `950`, `9.5K`, `500K`, `1M`, `1.2M`.
pub(crate) fn compact_tokens(n: u64) -> String {
    fn tenths(tenths: u64, suffix: &str) -> String {
        if tenths.is_multiple_of(10) {
            format!("{}{suffix}", tenths / 10)
        } else {
            format!("{}.{}{suffix}", tenths / 10, tenths % 10)
        }
    }
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => tenths(n / 100, "K"),
        10_000..=999_999 => format!("{}K", n / 1_000),
        _ => tenths(n / 100_000, "M"),
    }
}

/// `model · Mode · gate x`: the words the prompt label and the welcome card share.
fn session_summary(status: &StatusInfo) -> String {
    let mut summary = sanitize_terminal_text(&status.model);
    if status.mode != "smart" && !status.mode.is_empty() {
        summary.push_str(" · ");
        summary.push_str(mode_label(&status.mode));
    }
    if let Some(gate) = gate_words(status.gate_in_force()) {
        summary.push_str(" · ");
        summary.push_str(&gate);
    }
    summary
}

/// The permission mode in plain words, or `None` for the default (`workspace`), which needs no
/// mention: the agent works inside the project and asks before anything outside it.
pub(crate) fn gate_words(gate: &str) -> Option<String> {
    match gate {
        "workspace" | "" => None,
        other => Some(format!("{} mode", sanitize_terminal_text(other))),
    }
}

/// The model name keeps at least this many cells before the label drops it.
const MIN_MODEL_CELLS: usize = 6;

/// The word the prompt label and the top line use for unplugged mode.
pub(crate) const UNPLUGGED_TAG: &str = "unplugged";

/// `gate x`, plus `· net y` when the booth network is open and `· unplugged` in unplugged mode:
/// what must stay on screen.
pub(crate) fn safety_label(status: &StatusInfo) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(gate) = gate_words(status.gate_in_force()) {
        parts.push(gate);
    }
    if let Some(network) = &status.network {
        parts.push(format!("net {}", sanitize_terminal_text(network)));
    }
    if status.unplugged {
        parts.push(UNPLUGGED_TAG.to_owned());
    }
    parts.join(" · ")
}

/// A label as spans: the unplugged tag, when it ends the label, in the accent colour.
fn label_spans(label: String, unplugged: bool, rest: Style, p: &Palette) -> Vec<Span<'static>> {
    if unplugged && let Some(head) = label.strip_suffix(UNPLUGGED_TAG) {
        return vec![
            Span::styled(head.to_owned(), rest),
            Span::styled(
                UNPLUGGED_TAG,
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
            ),
        ];
    }
    vec![Span::styled(label, rest)]
}

/// The label on the prompt box's bottom border, within `max` cells. The gate and an open booth
/// network are never cut while anything else is left to give way: first the model name
/// shortens, then the model and mode go.
pub(crate) fn prompt_label(status: &StatusInfo, max: usize) -> String {
    let safety = safety_label(status);
    let model = sanitize_terminal_text(&status.model);
    let mut after_model = String::new();
    if status.mode != "smart" && !status.mode.is_empty() {
        after_model.push_str(" · ");
        after_model.push_str(mode_label(&status.mode));
    }
    if !safety.is_empty() {
        after_model.push_str(" · ");
        after_model.push_str(&safety);
    }
    let full = format!("{model}{after_model}");
    if full.width() <= max {
        return full;
    }
    let model_room = max.saturating_sub(after_model.width());
    if model_room >= MIN_MODEL_CELLS {
        return format!("{}{after_model}", keep_head(&model, model_room));
    }
    if safety.is_empty() {
        return keep_head(&model, max);
    }
    keep_head(&safety, max)
}

/// The end of `text` within `max` cells; a cut is marked with a leading `…`.
pub(crate) fn keep_tail(text: &str, max: usize) -> String {
    if text.width() <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut kept = Vec::new();
    let mut used = 1;
    for grapheme in text.graphemes(true).rev() {
        if used + grapheme.width() > max {
            break;
        }
        used += grapheme.width();
        kept.push(grapheme);
    }
    kept.reverse();
    format!("…{}", kept.concat())
}

/// The start of `text` within `max` cells; a cut is marked with a trailing `…`.
pub(crate) fn keep_head(text: &str, max: usize) -> String {
    if text.width() <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut kept = String::new();
    let mut used = 1;
    for grapheme in text.graphemes(true) {
        if used + grapheme.width() > max {
            break;
        }
        used += grapheme.width();
        kept.push_str(grapheme);
    }
    kept.push('…');
    kept
}

/// The rightmost `width` cells of `area`'s first row.
fn right_part(area: Rect, width: usize) -> Rect {
    let width = u16::try_from(width).unwrap_or(u16::MAX).min(area.width);
    Rect {
        x: area.x + area.width - width,
        width,
        height: 1,
        ..area
    }
}

/// `recode`, the theme badge and the project on the left; the context size on the right when
/// both halves of it are known.
/// On a small screen the prompt has no label, so the top line carries the gate and an open
/// network instead, before the context size.
pub(crate) fn draw_top_line(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    p: &Palette,
    compact: bool,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let status = &state.status;
    let wordmark = " recode ";
    let badge = state
        .theme
        .ui
        .tui_status_badge
        .as_deref()
        .map(sanitize_terminal_text)
        .filter(|badge| !badge.is_empty())
        .map(|badge| format!("{badge} "));
    let brand = wordmark.width() + badge.as_deref().map_or(0, UnicodeWidthStr::width);
    let context = match (status.context_used, status.context_window) {
        (Some(used), Some(window)) => Some(format!(
            "{} / {}",
            compact_tokens(used),
            compact_tokens(window)
        )),
        _ => None,
    };
    let width = usize::from(area.width);
    let (right, show_brand) =
        top_right(compact.then(|| safety_label(status)), context, width, brand);

    if show_brand {
        let mut spans = vec![Span::styled(
            wordmark,
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
        )];
        if let Some(badge) = badge {
            spans.push(Span::styled(badge, Style::default().fg(p.dim)));
        }
        if let Some(project) = &status.project {
            let room = width.saturating_sub(brand + right.width() + 1);
            spans.push(Span::styled(
                keep_tail(&sanitize_terminal_text(project), room),
                Style::default().fg(p.muted),
            ));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }
    if !right.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(right.clone(), Style::default().fg(p.text))),
            right_part(area, right.width()),
        );
    }
}

/// The top line's right side within `width` cells, and whether the wordmark (`brand` cells) still
/// fits beside it. Each part shows whole or not at all, first to last: the gate, an open network
/// and unplugged mode (`safety`, on a small screen), then the context size, then the wordmark.
/// Only a safety label wider than the whole line is cut, at its end.
fn top_right(
    safety: Option<String>,
    context: Option<String>,
    width: usize,
    brand: usize,
) -> (String, bool) {
    let with_space = |text: String| {
        if text.is_empty() {
            text
        } else {
            format!("{text} ")
        }
    };
    let full = with_space(
        [safety.clone(), context]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · "),
    );
    let safety = safety.unwrap_or_default();
    let safety_only = with_space(safety.clone());
    for right in [&full, &safety_only] {
        if right.width() + brand <= width {
            return (right.clone(), true);
        }
        if right.width() <= width {
            return (right.clone(), false);
        }
    }
    // The padding space goes before any of the label does.
    (keep_head(&safety, width), false)
}

/// What the conversation area starts with before the first message: who is answering, under
/// which rules, and how to start. The notices follow it as ordinary transcript lines, so the
/// whole card scrolls like the conversation does.
pub(crate) fn welcome_header(
    state: &AppState,
    p: &Palette,
    width: u16,
    height: u16,
) -> Vec<Line<'static>> {
    let mut lines = vec![Line::default()];
    if height >= ART_MIN_HEIGHT
        && width >= ART_MIN_WIDTH
        && let Some(ascii) = &state.theme.ascii
    {
        for art_line in sanitize_terminal_text(&ascii.art).lines() {
            lines.push(Line::from(Span::styled(
                art_line.to_owned(),
                Style::default().fg(p.accent),
            )));
        }
        if let Some(caption) = &ascii.caption {
            lines.push(Line::from(Span::styled(
                sanitize_terminal_text(caption),
                Style::default().fg(p.muted),
            )));
        }
        lines.push(Line::default());
    }

    lines.push(Line::from(vec![
        Span::styled(
            WORDMARK,
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("  {VERSION}"), Style::default().fg(p.dim)),
    ]));
    let status = &state.status;
    let mut session = session_summary(status);
    match status.booth.as_deref() {
        // The default: commands run sandboxed. Only a weaker booth is worth a word.
        None | Some("required") => {}
        Some("off") => session.push_str(" · commands not sandboxed"),
        Some(booth) => {
            session.push_str(" · sandbox ");
            session.push_str(&sanitize_terminal_text(booth));
        }
    }
    if let Some(network) = &status.network {
        session.push_str(" · network ");
        session.push_str(&sanitize_terminal_text(network));
    }
    lines.push(Line::from(Span::styled(
        session,
        Style::default().fg(p.muted),
    )));
    if status.unplugged {
        lines.push(Line::from(Span::styled(
            UNPLUGGED_NOTE,
            Style::default().fg(p.accent),
        )));
    }
    let tips = state
        .theme
        .ui
        .empty_title
        .as_deref()
        .map(sanitize_terminal_text)
        .filter(|tips| !tips.is_empty())
        .unwrap_or_else(|| DEFAULT_TIPS.to_owned());
    lines.push(Line::from(Span::styled(tips, Style::default().fg(p.dim))));
    lines.push(Line::default());

    lines
}

/// While a turn runs: a spinner and the time taken on the left, output tokens and how to stop on
/// the right.
pub(crate) fn draw_activity(frame: &mut Frame<'_>, area: Rect, state: &AppState, p: &Palette) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let mut left = vec![
        Span::styled(
            format!(" {} ", state.spinner_frame()),
            Style::default().fg(p.accent),
        ),
        Span::styled("Working…", Style::default().fg(p.text)),
    ];
    if let Some(elapsed) = state.turn_elapsed() {
        left.push(Span::styled(
            format!(" {}s", elapsed.as_secs()),
            Style::default().fg(p.muted),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(left)), area);

    let mut right = String::new();
    if state.status.total_output_tokens > 0 {
        right.push('↓');
        right.push_str(&compact_tokens(state.status.total_output_tokens));
        right.push_str(" · ");
    }
    right.push_str("Ctrl-C stop ");
    frame.render_widget(
        Paragraph::new(Span::styled(right.clone(), Style::default().fg(p.muted))),
        right_part(area, right.width()),
    );
}

/// The prompt: the only box on screen, labelled with the model, mode, gate and an open network.
/// On a small screen it loses its border and label.
pub(crate) fn draw_prompt(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    p: &Palette,
    compact: bool,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let prefix = state
        .theme
        .ui
        .tui_prompt_prefix
        .as_deref()
        .map(sanitize_terminal_text)
        .filter(|prefix| !prefix.is_empty())
        .unwrap_or_else(|| DEFAULT_PROMPT_PREFIX.to_owned());

    let inner = if compact {
        area
    } else {
        // Two corners, two spaces around the label and one rule cell before the corner.
        let room = usize::from(area.width).saturating_sub(5);
        let label = prompt_label(&state.status, room);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(p.dim))
            .padding(Padding::horizontal(1))
            .title_bottom({
                let mut spans = vec![Span::styled(" ", Style::default().fg(p.muted))];
                spans.extend(label_spans(
                    label,
                    state.status.unplugged,
                    Style::default().fg(p.muted),
                    p,
                ));
                spans.push(Span::styled(" ", Style::default().fg(p.muted)));
                Line::from(spans).right_aligned()
            });
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    };
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let input = redact_and_sanitize(&state.input);
    let mut spans = vec![Span::styled(
        prefix.clone(),
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
    )];
    if input.is_empty() {
        let placeholder = state
            .theme
            .ui
            .composer_placeholder
            .as_deref()
            .map(sanitize_terminal_text)
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| DEFAULT_PLACEHOLDER.to_owned());
        spans.push(Span::styled(placeholder, Style::default().fg(p.dim)));
    } else {
        spans.push(Span::styled(input, Style::default().fg(p.text)));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).wrap(Wrap { trim: false }),
        inner,
    );

    if state.modal.is_none() && state.focus == PaneFocus::Agent {
        let cursor_slice = state
            .input
            .get(..state.cursor.min(state.input.len()))
            .unwrap_or(&state.input);
        let width_cells = prefix.width() + redact_and_sanitize(cursor_slice).width();
        let w = usize::from(inner.width.max(1));
        let row_offset = u16::try_from(width_cells / w).unwrap_or(u16::MAX);
        let col_offset = u16::try_from(width_cells % w).unwrap_or(0);
        if row_offset < inner.height {
            frame.set_cursor_position((inner.x + col_offset, inner.y + row_offset));
        }
    }
}

/// The keys worth knowing, under the prompt: as many as fit whole.
pub(crate) fn draw_hints(frame: &mut Frame<'_>, area: Rect, p: &Palette) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    const BETWEEN: &str = " │ ";
    let mut spans = vec![Span::raw(" ")];
    let mut room = usize::from(area.width).saturating_sub(1);
    for (idx, (key, word)) in HINTS.iter().enumerate() {
        let before = if idx > 0 { BETWEEN.width() } else { 0 };
        let needed = before + key.width() + 1 + word.width();
        if needed > room {
            break;
        }
        room -= needed;
        if idx > 0 {
            spans.push(Span::styled(BETWEEN, Style::default().fg(p.border)));
        }
        spans.push(Span::styled(
            *key,
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {word}"),
            Style::default().fg(p.muted),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_tokens_fits_a_count_in_a_few_characters() {
        assert_eq!(compact_tokens(950), "950");
        assert_eq!(compact_tokens(9_500), "9.5K");
        assert_eq!(compact_tokens(500_000), "500K");
        assert_eq!(compact_tokens(1_000_000), "1M");
        assert_eq!(compact_tokens(1_250_000), "1.2M");
    }

    #[test]
    fn keep_tail_and_keep_head_cut_to_the_width_and_mark_the_cut() {
        assert_eq!(keep_tail("~/a/b/c", 20), "~/a/b/c");
        assert_eq!(keep_tail("~/a/b/c", 4), "…b/c");
        assert_eq!(keep_head("model · Smart", 6), "model…");
        assert_eq!(keep_tail("abc", 0), "");
        assert_eq!(keep_head("abc", 0), "");
    }
}
