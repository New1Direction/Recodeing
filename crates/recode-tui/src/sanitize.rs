//! How text is made fit for the screen: sanitization, credential redaction and short paths.

use std::path::Path;

/// A path as shown on screen: the home folder becomes `~`, anything else is left as it is.
pub(crate) fn display_path(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn is_bidi_or_format_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// Strip ANSI CSI, OSC, and other ESC sequences, C0/C1 control characters (keeping `\n`,
/// expanding `\t` to 4 spaces), and Unicode bidirectional override characters while preserving
/// valid UTF-8, CJK, combining marks, and emoji.
pub fn sanitize_terminal_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                // CSI: ESC [ params intermediate* final(0x40..=0x7E)
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC or string terminator sequence: ESC ] ... BEL or ESC \
                Some(']') | Some('P') | Some('X') | Some('^') | Some('_') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // Two-character ESC sequence.
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        match ch {
            '\n' => out.push('\n'),
            '\r' => {}
            '\t' => out.push_str("    "),
            c if c.is_control() || is_bidi_or_format_control(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// Redact recognized credentials before sanitizing text for terminal display.
pub fn redact_and_sanitize(input: &str) -> String {
    let (redacted, _) = recode_tape::redact::redact_string(input);
    sanitize_terminal_text(&redacted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_osc_csi_and_bidi_while_keeping_unicode() {
        let hostile =
            "\x1b]2;PWNED\x07\x1b[2J\x1b[31mRED\x1b[0m\u{202e}RTL\u{061c}ALM 中文🚀e\u{0301}\n";
        let clean = sanitize_terminal_text(hostile);
        assert_eq!(clean, "REDRTLALM 中文🚀e\u{0301}\n");
        assert!(!clean.contains('\x1b'));
        assert!(!clean.contains('\u{202e}'));
        assert!(!clean.contains('\u{061c}'));
    }

    #[test]
    fn strips_unterminated_escape_sequences_cleanly() {
        assert_eq!(sanitize_terminal_text("safe\x1b]2;unterminated"), "safe");
        assert_eq!(sanitize_terminal_text("safe\x1b[31;1"), "safe");
        assert_eq!(sanitize_terminal_text("safe\x1b"), "safe");
    }
}
