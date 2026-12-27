//! Text from outside, made safe to show in a terminal, and shell quoting for the commands the program
//! prints for people to paste.

/// Prevent model and tool text from controlling or reordering the terminal display.
pub(crate) fn terminal_safe(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if (ch.is_control() && ch != '\n' && ch != '\t')
                || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                '\u{fffd}'
            } else {
                ch
            }
        })
        .collect()
}

/// Keep single-line paths and errors from exposing recognized credentials or altering the display.
pub(crate) fn terminal_safe_field(text: &str) -> String {
    let (redacted, _) = recode_tape::redact::redact_string(text);
    if recode_tape::redact::redact_string(&redacted).0 != redacted {
        return "[text withheld]".into();
    }
    terminal_safe(&redacted)
        .chars()
        .map(|ch| if ch.is_control() { '\u{fffd}' } else { ch })
        .collect()
}

// Keep JSON semantically unchanged while preventing terminal controls and text-direction
// characters from taking effect if a person views the machine-readable output directly.
pub(crate) fn json_terminal_safe(json: &str) -> String {
    let mut safe = String::with_capacity(json.len());
    for ch in json.chars() {
        if (ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
            || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            safe.push_str("\\u");
            safe.push_str(&format!("{:04x}", u32::from(ch)));
        } else {
            safe.push(ch);
        }
    }
    safe
}

pub(crate) fn terminal_command_preview(command: &str) -> String {
    const MAX_BYTES: usize = 2 * 1024;
    let safe = terminal_safe(command);
    let mut end = safe.len().min(MAX_BYTES);
    while !safe.is_char_boundary(end) {
        end -= 1;
    }
    let marker = if end < safe.len() {
        " [command shortened]"
    } else {
        ""
    };
    format!("{:?}{marker}", &safe[..end])
}

/// Bound tool feedback without letting outside content control the terminal.
pub(crate) fn terminal_tool_preview(text: &str) -> String {
    const MAX_BYTES: usize = 8 * 1024;
    let safe = terminal_safe(text);
    let mut end = safe.len().min(MAX_BYTES);
    while !safe.is_char_boundary(end) {
        end -= 1;
    }
    let mut preview = safe[..end].to_owned();
    if end < safe.len() {
        preview.push_str("\n[tool output shortened; inspect the file or tool result for the rest]");
    }
    preview
}

pub(crate) fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

pub(crate) fn shell_command_path_is_displayable(text: &str) -> bool {
    !text.chars().any(char::is_control) && terminal_safe(text) == text
}
