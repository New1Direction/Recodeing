//! A small line styler for the markdown a model writes: headings, bold, inline code, bullets and
//! fenced code. Anything else is shown as plain text.

use crate::palette::Palette;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

const FENCE: &str = "```";
const CODE_BAR: &str = "│ ";
const BOLD_MARK: &str = "**";
const CODE_MARK: char = '`';

/// Style `text` line by line. A fence opens or closes on a line that starts with three
/// backticks; a fence that never closes (a reply still streaming) keeps the rest as code.
pub(crate) fn markdown_lines(text: &str, p: &Palette) -> Vec<Line<'static>> {
    let mut in_fence = false;
    text.split('\n')
        .map(|line| {
            let trimmed = line.trim_start();
            if let Some(lang) = trimmed.strip_prefix(FENCE) {
                in_fence = !in_fence;
                let label = format!("{CODE_BAR}{}", lang.trim_matches('`').trim());
                return Line::from(Span::styled(
                    label.trim_end().to_owned(),
                    Style::default().fg(p.dim),
                ));
            }
            if in_fence {
                return Line::from(vec![
                    Span::styled(CODE_BAR, Style::default().fg(p.dim)),
                    Span::styled(line.to_owned(), Style::default().fg(p.muted)),
                ]);
            }
            if let Some(title) = heading(trimmed) {
                return Line::from(Span::styled(
                    title.to_owned(),
                    Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                ));
            }
            let indent = &line[..line.len() - trimmed.len()];
            if let Some(item) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
            {
                let mut spans = vec![Span::styled(
                    format!("{indent}· "),
                    Style::default().fg(p.muted),
                )];
                spans.extend(inline(item, p));
                return Line::from(spans);
            }
            Line::from(inline(line, p))
        })
        .collect()
}

/// The title of a `#` to `######` heading, or `None`.
fn heading(line: &str) -> Option<&str> {
    let hashes = line.chars().take_while(|ch| *ch == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    line[hashes..].strip_prefix(' ').map(str::trim)
}

/// `**bold**` and `` `code` `` inside a line; a marker without its pair stays as it is.
fn inline(text: &str, p: &Palette) -> Vec<Span<'static>> {
    let plain_style = Style::default().fg(p.text);
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    let flush = |plain: &mut String, spans: &mut Vec<Span<'static>>| {
        if !plain.is_empty() {
            spans.push(Span::styled(std::mem::take(plain), plain_style));
        }
    };
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix(BOLD_MARK)
            && let Some(end) = after.find(BOLD_MARK).filter(|end| *end > 0)
        {
            flush(&mut plain, &mut spans);
            spans.push(Span::styled(
                after[..end].to_owned(),
                plain_style.add_modifier(Modifier::BOLD),
            ));
            rest = &after[end + BOLD_MARK.len()..];
            continue;
        }
        if let Some(after) = rest.strip_prefix(CODE_MARK)
            && let Some(end) = after.find(CODE_MARK).filter(|end| *end > 0)
        {
            flush(&mut plain, &mut spans);
            spans.push(Span::styled(
                after[..end].to_owned(),
                Style::default().fg(p.secondary),
            ));
            rest = &after[end + CODE_MARK.len_utf8()..];
            continue;
        }
        let mut chars = rest.chars();
        match chars.next() {
            Some(ch) => {
                plain.push(ch);
                rest = chars.as_str();
            }
            None => break,
        }
    }
    flush(&mut plain, &mut spans);
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::Palette;
    use ratatui::style::Modifier;
    use ratatui::text::Line;
    use recode_core::theme::ThemePack;

    fn palette() -> Palette {
        Palette::from_theme(&ThemePack::builtin_default())
    }

    fn text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn a_heading_drops_its_hashes_and_is_bold_accent() {
        let p = palette();
        let lines = markdown_lines("## Plan", &p);
        assert_eq!(lines.len(), 1);
        assert_eq!(text(&lines[0]), "Plan");
        let span = &lines[0].spans[0];
        assert_eq!(span.style.fg, Some(p.accent));
        assert!(span.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn bold_and_code_spans_lose_their_markers() {
        let p = palette();
        let lines = markdown_lines("a **b** `c`", &p);
        assert_eq!(text(&lines[0]), "a b c");
        let bold = lines[0].spans.iter().find(|s| s.content == "b").expect("b");
        assert!(bold.style.add_modifier.contains(Modifier::BOLD));
        let code = lines[0].spans.iter().find(|s| s.content == "c").expect("c");
        assert_eq!(code.style.fg, Some(p.secondary));
    }

    #[test]
    fn an_unpaired_marker_stays_literal() {
        let lines = markdown_lines("a **b", &palette());
        assert_eq!(text(&lines[0]), "a **b");
    }

    #[test]
    fn a_bullet_becomes_a_middle_dot() {
        let lines = markdown_lines("  - x\n* y", &palette());
        assert_eq!(text(&lines[0]), "  · x");
        assert_eq!(text(&lines[1]), "· y");
    }

    #[test]
    fn an_unclosed_fence_draws_the_rest_as_code() {
        let lines = markdown_lines("```rust\nlet a = 1;\nlet b = 2;", &palette());
        assert_eq!(lines.len(), 3);
        assert!(text(&lines[1]).starts_with("│ "), "{}", text(&lines[1]));
        assert!(text(&lines[2]).starts_with("│ "), "{}", text(&lines[2]));
        assert!(text(&lines[1]).contains("let a = 1;"));
    }

    #[test]
    fn markers_inside_code_are_left_alone() {
        let lines = markdown_lines("```\n**not bold**\n```", &palette());
        assert_eq!(text(&lines[1]), "│ **not bold**");
    }
}
