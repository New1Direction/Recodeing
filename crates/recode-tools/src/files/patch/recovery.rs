//! Actionable recovery diagnostics for stale, multi-hunk, and overlapping `patch` edits.
//!
//! # Limits
//! - Multi-hunk error aggregation caps output at 3,800 bytes to keep tool results compact.
//! - Overlap diagnostics report the first conflicting pair after sorting spans by byte offset.

use super::{Replacement, cancelled, format_numbered_line_range, locate_replacement};
use crate::command::ExecutionOptions;

const MAX_RECOVERY_BYTES: usize = 3800;

/// Format a stale-target error while preserving the underlying current-region diagnostic.
pub(super) fn stale_candidate_error(direct: bool, detail: &str) -> String {
    let detail = clip_utf8(detail.trim(), MAX_RECOVERY_BYTES);
    if direct {
        format!(
            "a patch target changed externally since read_file; {detail}\nUpdate old_text to match the current text above or run patch(dry_run=true)."
        )
    } else {
        format!(
            "a patch target changed externally; review_id invalidated: {detail}\nRun patch(dry_run=true) with the current text above to obtain a fresh review_id."
        )
    }
}

/// Failure locating one or more replacement hunks.
pub(super) struct LocateFailure(pub(super) String);

/// Locate every replacement in `original`, collecting all mismatch diagnostics in one pass and
/// reporting exact conflicting indices, line ranges, and merged text on overlap.
pub(super) fn locate_all_replacements(
    original: &str,
    replacements: &[Replacement],
    label: &str,
    options: &ExecutionOptions,
) -> Result<Vec<(usize, usize, String)>, LocateFailure> {
    let total = replacements.len();
    let mut tagged: Vec<(usize, usize, String, usize)> = Vec::with_capacity(total);
    let mut errors: Vec<String> = Vec::new();
    let mut err_bytes = 0usize;

    for (index, replacement) in replacements.iter().enumerate() {
        if cancelled(options) {
            return Err(LocateFailure("patch cancelled before writing".into()));
        }
        match locate_replacement(original, replacement, label) {
            Ok(found) => {
                for (start, end, adjusted) in found {
                    tagged.push((start, end, adjusted, index + 1));
                }
            }
            Err(error) => {
                let entry = match total {
                    1 => error,
                    n => format!("replacement {} of {n}: {error}", index + 1),
                };
                if errors.is_empty() || err_bytes + entry.len() <= MAX_RECOVERY_BYTES {
                    err_bytes += entry.len();
                    errors.push(entry);
                } else {
                    errors.push("...[additional replacement mismatches omitted at 4 KiB]".into());
                    break;
                }
            }
        }
    }

    if !errors.is_empty() {
        return Err(LocateFailure(errors.join("\n\n")));
    }

    tagged.sort_by_key(|item| (item.0, item.1));
    for pair in tagged.windows(2) {
        let left = &pair[0];
        let right = &pair[1];
        if left.1 > right.0 {
            return Err(LocateFailure(format_overlap_error(
                original, label, left, right,
            )));
        }
    }

    Ok(tagged
        .into_iter()
        .map(|(start, end, adjusted, _)| (start, end, adjusted))
        .collect())
}

fn format_overlap_error(
    original: &str,
    label: &str,
    left: &(usize, usize, String, usize),
    right: &(usize, usize, String, usize),
) -> String {
    let (s1, e1) = byte_span_to_lines(original, left.0, left.1);
    let (s2, e2) = byte_span_to_lines(original, right.0, right.1);
    let lo = s1.min(s2);
    let hi = e1.max(e2);
    let snippet = format_numbered_line_range(original, lo, hi, label)
        .unwrap_or_else(|_| "[region unavailable]".to_owned());
    let (first_idx, first_span, second_idx, second_span) = if left.3 <= right.3 {
        (left.3, (s1, e1), right.3, (s2, e2))
    } else {
        (right.3, (s2, e2), left.3, (s1, e1))
    };
    format!(
        "replacement ranges overlap in {label}: replacement {first_idx} (lines {}-{}) overlaps replacement {second_idx} (lines {}-{}); merge them into one replacement over lines {lo}-{hi}:\n{snippet}",
        first_span.0, first_span.1, second_span.0, second_span.1
    )
}

fn byte_span_to_lines(text: &str, start: usize, end: usize) -> (usize, usize) {
    let safe_start = start.min(text.len());
    let safe_end = end.min(text.len()).max(safe_start);
    let start_line = text.as_bytes()[..safe_start]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1;
    let effective_end = if safe_end > safe_start && text.as_bytes()[safe_end - 1] == b'\n' {
        safe_end - 1
    } else {
        safe_end
    };
    let end_line = text.as_bytes()[..effective_end]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1;
    (start_line, end_line.max(start_line))
}

fn clip_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
