//! UTF-8 prompt editing, word navigation/deletion, and multi-line bracketed paste for `AppState`.

use crate::state::{AppState, PaneFocus};

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    if idx == 0 {
        return 0;
    }
    let mut prev = idx.saturating_sub(1);
    while prev > 0 && !s.is_char_boundary(prev) {
        prev -= 1;
    }
    prev
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut next = idx + 1;
    while next < s.len() && !s.is_char_boundary(next) {
        next += 1;
    }
    next
}

impl AppState {
    pub(crate) fn insert_char(&mut self, ch: char) {
        if self.cursor > self.input.len() || !self.input.is_char_boundary(self.cursor) {
            self.cursor = self.input.len();
        }
        self.input.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
        self.at_selected = 0;
    }

    /// Inserts bracketed-paste text at the cursor without auto-submitting on embedded newlines.
    pub fn handle_paste(&mut self, pasted: &str) {
        if self.modal.is_some()
            || (self.focus == PaneFocus::Checklist
                && self.show_checklist
                && self.checklist.is_some())
        {
            return;
        }
        if self.cursor > self.input.len() || !self.input.is_char_boundary(self.cursor) {
            self.cursor = self.input.len();
        }
        let mut cleaned = String::with_capacity(pasted.len());
        let mut chars = pasted.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        let _ = chars.next();
                    }
                    cleaned.push('\n');
                }
                '\n' => cleaned.push('\n'),
                '\t' => cleaned.push_str("    "),
                c if !c.is_control() => cleaned.push(c),
                _ => {}
            }
        }
        if cleaned.is_empty() {
            return;
        }
        self.input.insert_str(self.cursor, &cleaned);
        self.cursor += cleaned.len();
    }

    pub(crate) fn backspace(&mut self) {
        if self.cursor == 0 || self.input.is_empty() {
            return;
        }
        let prev = prev_char_boundary(&self.input, self.cursor);
        self.input.drain(prev..self.cursor);
        self.cursor = prev;
        self.at_selected = 0;
    }

    pub(crate) fn delete_at_cursor(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        let next = next_char_boundary(&self.input, self.cursor);
        self.input.drain(self.cursor..next);
        self.at_selected = 0;
    }

    pub(crate) fn move_left(&mut self) {
        self.cursor = prev_char_boundary(&self.input, self.cursor);
    }

    pub(crate) fn move_right(&mut self) {
        self.cursor = next_char_boundary(&self.input, self.cursor);
    }

    pub(crate) fn move_word_left(&mut self) {
        let mut idx = self.cursor.min(self.input.len());
        while idx > 0 {
            let prev = prev_char_boundary(&self.input, idx);
            let Some(ch) = self.input[prev..idx].chars().next() else {
                break;
            };
            if !ch.is_whitespace() {
                break;
            }
            idx = prev;
        }
        if idx == 0 {
            self.cursor = 0;
            return;
        }
        let first_prev = prev_char_boundary(&self.input, idx);
        let word_kind = self.input[first_prev..idx]
            .chars()
            .next()
            .is_some_and(is_word_char);
        while idx > 0 {
            let prev = prev_char_boundary(&self.input, idx);
            let Some(ch) = self.input[prev..idx].chars().next() else {
                break;
            };
            if ch.is_whitespace() || is_word_char(ch) != word_kind {
                break;
            }
            idx = prev;
        }
        self.cursor = idx;
    }

    pub(crate) fn move_word_right(&mut self) {
        let len = self.input.len();
        let mut idx = self.cursor.min(len);
        while idx < len {
            let next = next_char_boundary(&self.input, idx);
            let Some(ch) = self.input[idx..next].chars().next() else {
                break;
            };
            if !ch.is_whitespace() {
                break;
            }
            idx = next;
        }
        if idx >= len {
            self.cursor = len;
            return;
        }
        let first_next = next_char_boundary(&self.input, idx);
        let word_kind = self.input[idx..first_next]
            .chars()
            .next()
            .is_some_and(is_word_char);
        while idx < len {
            let next = next_char_boundary(&self.input, idx);
            let Some(ch) = self.input[idx..next].chars().next() else {
                break;
            };
            if ch.is_whitespace() || is_word_char(ch) != word_kind {
                break;
            }
            idx = next;
        }
        self.cursor = idx;
    }

    pub(crate) fn delete_word_backward(&mut self) {
        if self.cursor == 0 || self.input.is_empty() {
            return;
        }
        let end = self.cursor.min(self.input.len());
        self.move_word_left();
        let start = self.cursor;
        if start < end {
            self.input.drain(start..end);
        }
    }

    pub(crate) fn delete_to_end(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        let rest = &self.input[self.cursor..];
        let end = match rest.find('\n') {
            Some(0) => self.cursor + 1,
            Some(rel) => self.cursor + rel,
            None => self.input.len(),
        };
        self.input.drain(self.cursor..end);
    }
}
