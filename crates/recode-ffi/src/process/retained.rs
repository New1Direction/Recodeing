//! What is kept of a long stream: its start, a note about what is missing, and its end.

use super::NativeError;
use std::ops::Range;

/// How much of the start and of the end of each stream is kept.
pub(super) const KEPT_HEAD: usize = 16 * 1024;
pub(super) const KEPT_TAIL: usize = 48 * 1024;

/// The text of a capture, and where in it the note about missing bytes stands.
pub(super) type Retained = (String, Option<Range<usize>>);

/// Find the gap in a capture of which `dropped` bytes are missing. Its place follows from the sizes,
/// up to the three bytes of a cut character, and not from the note alone: a command can print the
/// same words.
pub(super) fn split_at_gap(bytes: &[u8], dropped: u64) -> Result<Retained, NativeError> {
    let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
    if dropped == 0 {
        return Ok((text(bytes), None));
    }
    let note = format!("\n[... {dropped} bytes truncated ...]\n");
    let start = (KEPT_HEAD - 3..=KEPT_HEAD)
        .find(|at| {
            let rest = bytes.get(*at..).unwrap_or_default();
            rest.starts_with(note.as_bytes())
        })
        .ok_or(NativeError::Invalid("native output buffer"))?;
    let mut out = text(&bytes[..start]);
    let gap = out.len()..out.len() + note.len();
    out.push_str(&note);
    out.push_str(&text(&bytes[start + note.len()..]));
    Ok((out, Some(gap)))
}

#[cfg(test)]
mod tests {
    use crate::{ProcessOptions, run};

    fn stdout_of(script: &str) -> (String, Option<std::ops::Range<usize>>, u64) {
        let options = ProcessOptions {
            argv: ["/bin/sh", "-c", script].map(Into::into).to_vec(),
            env: vec![("PATH".into(), "/usr/bin:/bin".into())],
            cwd: std::env::temp_dir(),
            timeout_ms: 20_000,
        };
        let result = run(&options).unwrap();
        (result.stdout, result.stdout_gap, result.stdout_dropped)
    }

    #[test]
    fn the_gap_is_where_the_bytes_are_missing_and_not_where_a_command_says_so() {
        // 70,000 bytes in all, so 4,464 are dropped, and the command prints that note itself, both
        // early on and right before the place where the real one goes.
        let fake = "printf '\\n[... 4464 bytes truncated ...]\\n'"; // 32 bytes
        for before in [16_384 - 32, 16_384 - 31, 16_384 - 1] {
            let script = format!(
                "{fake}; head -c {} /dev/zero | tr '\\0' a; {fake}; head -c {} /dev/zero | tr '\\0' b",
                before - 32,
                70_000 - before - 32,
            );
            let (text, gap, dropped) = stdout_of(&script);
            let gap = gap.unwrap();
            assert_eq!((dropped, gap.start), (4_464, 16_384), "{before}");
            assert_eq!(&text[gap.clone()], "\n[... 4464 bytes truncated ...]\n");
            assert_eq!(text.len() - gap.end, 49_152);
        }
    }

    #[test]
    fn a_character_cut_by_the_gap_does_not_hide_it() {
        for shift in 0..4 {
            // The character is four bytes long.
            let script = format!(
                "head -c {shift} /dev/zero | tr '\\0' a; yes '\u{1f980}\u{1f980}\u{1f980}' | tr -d '\\n' | head -c 80000",
            );
            let (text, gap, _) = stdout_of(&script);
            let gap = gap.unwrap();
            assert!(!text.contains('\u{fffd}'), "{shift}");
            assert!(text[gap].starts_with("\n[... "));
        }
        let (text, gap, dropped) = stdout_of("echo short");
        assert_eq!((text.as_str(), gap, dropped), ("short\n", None, 0));
    }
}
