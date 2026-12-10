//! The Markdown transcript of a take: for people to read, never imported.
//!
//! Its header's tokens and cost count the take's own requests and its overdubs' (the dashboard's
//! Oracle and Librarian); its cost also counts requests journaled nowhere else (helpers,
//! summaries, Second Ear reviews).
//!
//! # Limits
//!
//! - Requests journaled nowhere else keep only their cost, so their tokens are not in the header.
//! - The overdubs' totals are read after the export, not in the same snapshot.

use super::TakeExport;
use crate::claims::SettledClaim;
use crate::takes::Totals;
use crate::time::rfc3339_utc;
use recode_core::{Block, ImageSource, Message, MessageKind, Part, Role, Usage};
use std::fmt::Write as _;

/// The longest tool input shown on a tool-call line, in characters.
const INPUT_PREVIEW_CHARS: usize = 200;
/// The longest piece of tool output shown on a tool-result line, in characters.
const OUTPUT_PREVIEW_CHARS: usize = 120;

/// `1234567` as `1,234,567`.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Micro-dollars as dollars: at least two decimals, at most six, no trailing zeros beyond two.
fn usd(micro: u64) -> String {
    let mut fraction = format!("{:06}", micro % 1_000_000);
    while fraction.len() > 2 && fraction.ends_with('0') {
        fraction.pop();
    }
    format!("${}.{fraction}", grouped(micro / 1_000_000))
}

/// The first `limit` characters of `text` on one line, with `…` if anything was cut.
fn preview(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    let mut last_was_space = true;
    let mut cut = false;
    for c in text.chars() {
        let c = if c.is_whitespace() || c.is_control() {
            ' '
        } else {
            c
        };
        if c == ' ' && last_was_space {
            continue;
        }
        if count == limit {
            cut = true;
            break;
        }
        out.push(c);
        count += 1;
        last_was_space = c == ' ';
    }
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    if cut {
        out.push('…');
    }
    out
}

/// `text` as a Markdown code span. The fence is one backtick longer than the longest run of
/// backticks inside, which is the CommonMark rule for quoting text that contains backticks.
fn code(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    if longest == 0 {
        format!("{fence}{text}{fence}")
    } else {
        format!("{fence} {text} {fence}")
    }
}

/// Text safe to put in a table cell.
fn cell(text: &str) -> String {
    preview(text, usize::MAX).replace('|', "\\|")
}

/// A name that came from a model, a provider or a file (a tool name, a call id, a model id, a
/// media type, a file name, a URL) on one line. These sit in headings and one-line list items;
/// a line break inside one would start a line of its own, which could pass for a heading.
fn inline(text: &str) -> String {
    preview(text, usize::MAX)
}

fn speaker(message: &Message) -> String {
    match (message.role, message.meta.kind) {
        (_, MessageKind::BounceSummary) => "Bounce summary".to_string(),
        (_, MessageKind::ToolResults) => "Tool results".to_string(),
        (_, MessageKind::Harness) | (Role::System, _) => "Harness".to_string(),
        (_, MessageKind::Pedal) => "Pedal".to_string(),
        (_, MessageKind::HelperReport) => "Helper report".to_string(),
        (Role::User, MessageKind::PunchIn) => "You (punch-in)".to_string(),
        (Role::User, MessageKind::LineUp) => "You (line-up)".to_string(),
        (Role::User, _) => "You".to_string(),
        (Role::Assistant, _) => match &message.origin {
            Some(origin) => format!("Assistant ({})", inline(&origin.model)),
            None => "Assistant".to_string(),
        },
    }
}

fn image_note(source: &ImageSource) -> String {
    match source {
        ImageSource::Base64 { media_type, .. } => format!("*[image: {}]*", inline(media_type)),
        ImageSource::Url { url } => format!("*[image: {}]*", inline(url)),
    }
}

fn tool_result_line(call_id: &str, is_error: bool, parts: &[Part]) -> String {
    let mut text = String::new();
    let mut images = 0;
    for part in parts {
        match part {
            Part::Text { text: piece } => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(piece);
            }
            Part::Image { .. } => images += 1,
        }
    }
    let mut line = format!(
        "- **Tool result** for {}: {}, {} characters",
        code(&inline(call_id)),
        if is_error { "error" } else { "ok" },
        grouped(text.chars().count() as u64)
    );
    if images > 0 {
        let _ = write!(
            line,
            ", {images} image{}",
            if images == 1 { "" } else { "s" }
        );
    }
    let shown = preview(&text, OUTPUT_PREVIEW_CHARS);
    if !shown.is_empty() {
        let _ = write!(line, ": {}", code(&shown));
    }
    line
}

/// What the conversation spent: its own requests, its overdubs' (the dashboard's Oracle and
/// Librarian) and its requests journaled nowhere else (helpers, summaries, Second Ear reviews),
/// which keep only their cost. A figure none of them reported stays unknown.
fn spent(own: &Totals, overdubs: &Totals, settled: &[SettledClaim]) -> Totals {
    let add = |a: Option<u64>, b: Option<u64>| match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
    };
    let settled_known = settled
        .iter()
        .filter_map(|claim| claim.cost_micro_usd)
        .reduce(u64::saturating_add);
    let settled_unknown = settled
        .iter()
        .filter(|claim| claim.cost_micro_usd.is_none())
        .count() as u64;
    Totals {
        usage: Usage {
            input: add(own.usage.input, overdubs.usage.input),
            output: add(own.usage.output, overdubs.usage.output),
            cache_read: add(own.usage.cache_read, overdubs.usage.cache_read),
            cache_write: add(own.usage.cache_write, overdubs.usage.cache_write),
            reasoning: add(own.usage.reasoning, overdubs.usage.reasoning),
            // A take keeps what searches cost, not how many there were.
            web_searches: None,
        },
        known_cost_micro_usd: add(
            add(own.known_cost_micro_usd, overdubs.known_cost_micro_usd),
            settled_known,
        ),
        unpriced_calls: own
            .unpriced_calls
            .saturating_add(overdubs.unpriced_calls)
            .saturating_add(settled_unknown),
    }
}

pub(super) fn markdown(export: &TakeExport, overdubs: &Totals) -> String {
    let take = &export.take;
    let mut out = String::new();
    let title = take.title.as_deref().unwrap_or("Untitled take");
    let _ = writeln!(out, "# {}\n", preview(title, usize::MAX));

    let mut rows: Vec<(&str, String)> = vec![
        ("Take", code(take.id.as_str())),
        ("Created", rfc3339_utc(take.created_ms)),
        ("Updated", rfc3339_utc(take.updated_ms)),
        ("Directory", code(&take.cwd)),
        ("Project", code(&take.project_root)),
        ("Gain", take.gain.to_string()),
        ("Model", code(&take.model.to_string())),
    ];
    if let Some(parent) = &take.parent {
        let mut from = format!("{} of {}", take.kind, code(parent.take.as_str()));
        if let Some(message) = &parent.message {
            let _ = write!(from, ", from message {}", code(message.as_str()));
        }
        rows.push(("Kind", from));
    }
    if !take.tags.is_empty() {
        rows.push(("Tags", take.tags.join(", ")));
    }
    rows.push(("Messages", grouped(export.messages.len() as u64)));

    let totals = spent(&take.totals, overdubs, &export.settled_claims);
    let usage = &totals.usage;
    let tokens: Vec<String> = [
        ("input", usage.input),
        ("output", usage.output),
        ("cache read", usage.cache_read),
        ("cache write", usage.cache_write),
        ("reasoning", usage.reasoning),
    ]
    .into_iter()
    .filter_map(|(name, count)| count.map(|count| format!("{name} {}", grouped(count))))
    .collect();
    rows.push((
        "Tokens",
        if tokens.is_empty() {
            "unknown".to_string()
        } else {
            tokens.join(", ")
        },
    ));
    let unpriced = totals.unpriced_calls;
    rows.push((
        "Cost",
        match (totals.cost_micro_usd(), totals.known_cost_micro_usd) {
            (Some(cost), _) => usd(cost),
            (None, Some(known)) => format!(
                "unknown: at least {}, and {unpriced} request{} with no known cost",
                usd(known),
                if unpriced == 1 { "" } else { "s" }
            ),
            (None, None) => "unknown".to_string(),
        },
    ));

    out.push_str("| | |\n| --- | --- |\n");
    for (name, value) in rows {
        let _ = writeln!(out, "| {name} | {} |", cell(&value));
    }

    for entry in &export.messages {
        let message = &entry.message;
        let _ = writeln!(
            out,
            "\n## {}. {} · {}\n",
            entry.seq,
            speaker(message),
            rfc3339_utc(message.meta.created_ms)
        );
        if let Some(bounce) = export
            .bounces
            .iter()
            .find(|bounce| bounce.summary_seq == entry.seq)
        {
            let kept = if bounce.from_seq < bounce.summary_seq {
                format!(", then messages {} onward", bounce.from_seq)
            } else {
                String::new()
            };
            let _ = writeln!(
                out,
                "> Bounce {}: from here the model was sent this summary{kept} instead of the earlier conversation.\n",
                bounce.n
            );
        }

        let mut lines: Vec<String> = Vec::new();
        let mut reasoning = false;
        for block in &message.blocks {
            match block {
                Block::Text { text } => {
                    if !text.trim().is_empty() {
                        lines.push(text.trim_end().to_string());
                    }
                }
                Block::Thinking { .. } => reasoning = true,
                Block::ToolCall { id, name, input } => {
                    let input = preview(&input.to_string(), INPUT_PREVIEW_CHARS);
                    lines.push(format!(
                        "- **Tool call** {} ({}): {}",
                        code(&inline(name)),
                        code(&inline(id)),
                        code(&input)
                    ));
                }
                Block::ToolResult {
                    call_id,
                    is_error,
                    parts,
                } => lines.push(tool_result_line(call_id, *is_error, parts)),
                Block::Image { source } => lines.push(image_note(source)),
                Block::Document {
                    media_type, name, ..
                } => lines.push(match name {
                    Some(name) => {
                        format!("*[document: {} ({})]*", inline(name), inline(media_type))
                    }
                    None => format!("*[document: {}]*", inline(media_type)),
                }),
                Block::Opaque { family, .. } => {
                    lines.push(format!("*[{} block not shown]*", inline(family)));
                }
            }
        }
        if reasoning {
            lines.push("*Reasoning not shown.*".to_string());
        }
        if lines.is_empty() {
            lines.push("*(empty)*".to_string());
        }
        // List items sit together; anything else gets a blank line around it.
        let mut previous_was_item = false;
        for (index, line) in lines.iter().enumerate() {
            let is_item = line.starts_with("- **Tool ");
            if index > 0 && !(is_item && previous_was_item) {
                out.push('\n');
            }
            out.push_str(line);
            out.push('\n');
            previous_was_item = is_item;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_grouped() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }

    #[test]
    fn dollars_keep_two_to_six_decimals() {
        assert_eq!(usd(0), "$0.00");
        assert_eq!(usd(1_500_000), "$1.50");
        assert_eq!(usd(12_345), "$0.012345");
        assert_eq!(usd(10_800), "$0.0108");
        assert_eq!(usd(1_234_000_000), "$1,234.00");
    }

    #[test]
    fn previews_are_one_line_and_cut_with_an_ellipsis() {
        assert_eq!(preview("  a\n\n b\tc  ", 100), "a b c");
        assert_eq!(preview("abcdef", 3), "abc…");
        assert_eq!(preview("abc", 3), "abc");
        assert_eq!(preview("", 3), "");
    }

    #[test]
    fn code_spans_survive_backticks() {
        assert_eq!(code("ls"), "`ls`");
        assert_eq!(code("a `b` c"), "`` a `b` c ``");
        assert_eq!(code("```"), "```` ``` ````");
    }

    #[test]
    fn a_helper_report_is_not_labeled_as_the_person() {
        let report = Message::user("Background helper bg1 (code) finished.")
            .with_kind(MessageKind::HelperReport);
        assert_eq!(speaker(&report), "Helper report");
    }
}
