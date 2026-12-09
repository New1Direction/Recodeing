//! The one way a helper's output leaves for the parent model: redacted, then cut to that helper's
//! limit. The search helper, read-only helpers (alone or in a batch, native or external CLI) and
//! editable helpers' summaries all go through [`bounded`], whatever way their turn ended.
//!
//! Limits
//!
//! - Redaction is pattern-based (`recode_tape::redact`): a secret in a shape it does not know
//!   passes through.
//! - The limit counts UTF-8 bytes after redaction, so a redacted report can keep more of its text.
//! - Text past the limit is dropped and not kept anywhere; only its size is reported.
//! - Each helper keeps its own limit: 8 KiB for the search helper, 16 KiB for the others.

use crate::AgentError;

/// A helper's output as the parent may see it.
pub(crate) struct Bounded {
    /// Redacted, trimmed and cut to the limit, with the marker when one was given and text was cut.
    pub(crate) text: String,
    /// UTF-8 bytes of the redacted output that were cut.
    pub(crate) omitted_bytes: usize,
}

/// `output` redacted, trimmed and cut to at most `limit` bytes. With a `marker`, cut output ends
/// with a new line and the marker, inside the limit.
pub(crate) fn bounded(
    output: &str,
    limit: usize,
    marker: Option<&str>,
) -> Result<Bounded, AgentError> {
    let clean = crate::clean_text(output.trim())?;
    if clean.len() <= limit {
        return Ok(Bounded {
            text: clean,
            omitted_bytes: 0,
        });
    }
    let room = marker.map_or(0, |marker| marker.len() + 1);
    let mut end = limit.saturating_sub(room);
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    let mut text = clean[..end].to_string();
    if let Some(marker) = marker {
        text.push('\n');
        text.push_str(marker);
    }
    Ok(Bounded {
        omitted_bytes: clean.len() - end,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_output_is_kept_whole_and_trimmed() {
        let out = bounded("  a report \n", 100, Some("[cut]")).unwrap();
        assert_eq!((out.text.as_str(), out.omitted_bytes), ("a report", 0));
    }

    #[test]
    fn long_output_is_cut_inside_the_limit_with_its_marker() {
        let out = bounded(&"é".repeat(100), 51, Some("[cut]")).unwrap();
        assert!(out.text.len() <= 51, "{}", out.text.len());
        assert!(out.text.ends_with("\n[cut]"));
        assert_eq!(out.omitted_bytes, 200 - (out.text.len() - 6));
        let plain = bounded(&"a".repeat(100), 10, None).unwrap();
        assert_eq!((plain.text.len(), plain.omitted_bytes), (10, 90));
    }

    #[test]
    fn output_is_redacted_before_it_is_measured() {
        let key = format!("sk-{}", "A".repeat(40));
        let out = bounded(&format!("key {key} end"), 10_000, None).unwrap();
        assert!(!out.text.contains(&key), "{}", out.text);
        assert!(out.text.ends_with(" end"));
    }
}
