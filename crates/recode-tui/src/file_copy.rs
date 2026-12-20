//! Fuzzy `@file` mention picker and `/copy` / `Ctrl-Y` clipboard extraction for `AppState`.

use crate::state::{AppState, EntryKind, UiAction};
use std::io::Write;
use std::process::{Command, Stdio};

const MAX_AT_MATCHES: usize = 12;

fn is_subsequence(needle_lower: &str, haystack_lower: &str) -> bool {
    let mut chars = needle_lower.chars();
    let Some(mut target) = chars.next() else {
        return true;
    };
    for ch in haystack_lower.chars() {
        if ch == target {
            match chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

fn score_file_match(path: &str, query_lower: &str) -> Option<(u8, usize)> {
    if query_lower.is_empty() {
        return Some((0, path.len()));
    }
    let path_lower = path.to_ascii_lowercase();
    let base_lower = path_lower.rsplit('/').next().unwrap_or(&path_lower);
    if path_lower.starts_with(query_lower) {
        Some((0, path.len()))
    } else if base_lower.starts_with(query_lower) {
        Some((1, base_lower.len()))
    } else if base_lower.contains(query_lower) {
        Some((2, base_lower.len()))
    } else if path_lower.contains(query_lower) {
        Some((3, path.len()))
    } else if is_subsequence(query_lower, base_lower) {
        Some((4, base_lower.len()))
    } else if is_subsequence(query_lower, &path_lower) {
        Some((5, path.len()))
    } else {
        None
    }
}

/// Extracts the last fenced markdown code block (` ```...``` `) from `text`, if any.
pub(crate) fn extract_last_code_fence(text: &str) -> Option<String> {
    let mut last_block: Option<String> = None;
    let mut inside = false;
    let mut buf: Vec<&str> = Vec::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if inside {
                let joined = buf.join("\n");
                if !joined.trim().is_empty() {
                    last_block = Some(joined);
                }
                buf.clear();
                inside = false;
            } else {
                buf.clear();
                inside = true;
            }
        } else if inside {
            buf.push(line);
        }
    }
    if inside && !buf.is_empty() {
        let joined = buf.join("\n");
        if !joined.trim().is_empty() {
            last_block = Some(joined);
        }
    }
    last_block
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(char::from(TABLE[usize::from(b0 >> 2)]));
        out.push(char::from(
            TABLE[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))],
        ));
        if chunk.len() > 1 {
            out.push(char::from(
                TABLE[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))],
            ));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[usize::from(b2 & 0x3f)]));
        } else {
            out.push('=');
        }
    }
    out
}

/// Copies `text` to the system clipboard (`pbcopy` / `wl-copy` / `xclip` / `xsel`) and emits OSC 52.
pub(crate) fn write_system_clipboard(text: &str) -> Result<(), String> {
    let mut native_ok = false;
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else {
        &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    };
    for &(program, args) in candidates {
        if let Ok(mut child) = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if let Ok(status) = child.wait()
                && status.success()
            {
                native_ok = true;
                break;
            }
        }
    }
    // Emit OSC 52 escape sequence for terminal emulators / SSH sessions (bounded to 64 KiB).
    let osc_ok = if text.len() <= 65_536 {
        let encoded = encode_base64(text.as_bytes());
        let mut stdout = std::io::stdout();
        stdout
            .write_all(format!("\x1b]52;c;{encoded}\x07").as_bytes())
            .and_then(|()| stdout.flush())
            .is_ok()
    } else {
        false
    };

    if native_ok || osc_ok {
        Ok(())
    } else {
        Err("Could not access system clipboard.".into())
    }
}

impl AppState {
    pub(crate) fn active_at_query(&self) -> Option<(usize, &str)> {
        if self.input.starts_with('/')
            || self.cursor > self.input.len()
            || !self.input.is_char_boundary(self.cursor)
        {
            return None;
        }
        let before = &self.input[..self.cursor];
        let at_offset = before.rfind('@')?;
        if at_offset > 0
            && let Some(ch) = before[..at_offset].chars().next_back()
            && !ch.is_whitespace()
        {
            return None;
        }
        let query = &before[at_offset + 1..];
        if query.contains(char::is_whitespace) {
            return None;
        }
        Some((at_offset, query))
    }

    /// Fuzzy-ranked `@file` matches for the active `@query` token before the cursor.
    pub fn matching_at_files(&self) -> Vec<String> {
        let Some((_, query)) = self.active_at_query() else {
            return Vec::new();
        };
        let query_lower = query.to_ascii_lowercase();
        let mut scored: Vec<((u8, usize), &str)> = self
            .workspace_files
            .iter()
            .filter_map(|p| score_file_match(p, &query_lower).map(|score| (score, p.as_str())))
            .collect();
        scored.sort_by(|(sa, pa), (sb, pb)| sa.cmp(sb).then_with(|| pa.cmp(pb)));
        scored
            .into_iter()
            .take(MAX_AT_MATCHES)
            .map(|(_, p)| p.to_owned())
            .collect()
    }

    pub(crate) fn at_selected_index(&self, len: usize) -> usize {
        if len == 0 {
            0
        } else {
            self.at_selected.min(len - 1)
        }
    }

    pub(crate) fn move_at_selection(&mut self, delta: isize) -> bool {
        let len = self.matching_at_files().len();
        if len == 0 {
            return false;
        }
        let cur = self.at_selected_index(len);
        self.at_selected = if delta < 0 {
            if cur == 0 { len - 1 } else { cur - 1 }
        } else {
            (cur + 1) % len
        };
        true
    }

    pub(crate) fn complete_at_mention(&mut self) -> bool {
        let Some((at_offset, _)) = self.active_at_query() else {
            return false;
        };
        let matches = self.matching_at_files();
        let idx = self.at_selected_index(matches.len());
        let Some(chosen) = matches.get(idx) else {
            return false;
        };
        let after = self.input[self.cursor..].to_owned();
        let mut next = String::with_capacity(at_offset + 1 + chosen.len() + after.len() + 1);
        next.push_str(&self.input[..at_offset + 1]);
        next.push_str(chosen);
        let mut new_cursor = next.len();
        if !after.starts_with(' ') {
            next.push(' ');
            new_cursor += 1;
        }
        next.push_str(&after);
        self.input = next;
        self.cursor = new_cursor;
        self.at_selected = 0;
        true
    }

    pub(crate) fn copy_latest_to_clipboard(&mut self, mode: &str) -> UiAction {
        let clean_mode = mode.trim().to_ascii_lowercase();
        if clean_mode == "code" {
            for entry in self.entries.iter().rev() {
                if entry.kind == EntryKind::Assistant
                    && let Some(code) = extract_last_code_fence(&entry.text)
                {
                    let lines = code.lines().count().max(1);
                    return UiAction::CopyClipboard {
                        summary: format!("Copied code block ({lines} lines) to clipboard."),
                        text: code,
                    };
                }
            }
            self.push_notice("No fenced code block found to copy.", true);
            return UiAction::None;
        }

        let latest_reply = self
            .entries
            .iter()
            .rev()
            .find(|e| e.kind == EntryKind::Assistant && !e.text.trim().is_empty());
        let Some(reply) = latest_reply else {
            self.push_notice("Nothing to copy yet.", true);
            return UiAction::None;
        };

        if clean_mode != "reply"
            && clean_mode != "all"
            && let Some(code) = extract_last_code_fence(&reply.text)
        {
            let lines = code.lines().count().max(1);
            return UiAction::CopyClipboard {
                summary: format!("Copied code block ({lines} lines) to clipboard."),
                text: code,
            };
        }

        let text = reply.text.clone();
        let chars = text.chars().count();
        UiAction::CopyClipboard {
            summary: format!("Copied assistant reply ({chars} chars) to clipboard."),
            text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::extract_last_code_fence;
    use crate::state::{AppState, EntryKind, StatusInfo, TranscriptEntry, UiAction};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn test_state() -> AppState {
        let mut s = AppState::new(
            StatusInfo {
                model: "claude-sonnet-4-6".into(),
                provider: "anthropic".into(),
                mode: "smart".into(),
                gate_mode: "workspace".into(),
                take_id: "tk_test".into(),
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
            },
            Vec::new(),
        );
        s.set_workspace_files(vec![
            "Cargo.toml".into(),
            "crates/recode-tui/src/state.rs".into(),
            "packaging/macos/RecodeingMenuBar.swift".into(),
            "packaging/macos/RecodeingPage.swift".into(),
        ]);
        s
    }

    #[test]
    fn fuzzy_at_file_picker_ranks_basename_and_cycles_with_arrows_and_tab() {
        let mut state = test_state();
        for ch in "check @recodeing".chars() {
            state.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        let matches = state.matching_at_files();
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0], "packaging/macos/RecodeingPage.swift");
        assert_eq!(matches[1], "packaging/macos/RecodeingMenuBar.swift");

        // Down arrow highlights the second match instead of clobbering input with history
        state.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        state.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(
            state.input,
            "check @packaging/macos/RecodeingMenuBar.swift "
        );
    }

    #[test]
    fn copy_command_and_ctrl_y_extract_code_fence_or_full_reply() {
        assert_eq!(
            extract_last_code_fence(
                "Here:\n```rust\nlet x = 1;\n```\nAnd:\n```sh\ncargo test\n```"
            ),
            Some("cargo test".into())
        );

        let mut state = test_state();
        state.entries.push(TranscriptEntry {
            kind: EntryKind::Assistant,
            text: "Run this:\n```sh\ncargo test -p recode-tui\n```\nAll green.".into(),
        });

        let act = state.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
        assert_eq!(
            act,
            UiAction::CopyClipboard {
                text: "cargo test -p recode-tui".into(),
                summary: "Copied code block (1 lines) to clipboard.".into(),
            }
        );

        let full = state.submit_text("/copy reply".into());
        assert!(
            matches!(full, UiAction::CopyClipboard { ref text, .. } if text.contains("All green.")),
            "expected /copy reply to copy full message"
        );
    }
}
