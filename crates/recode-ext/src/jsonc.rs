//! JSON with comments.
//!
//! Settings files are JSON in which `//` and `/* */` comments and trailing commas are allowed.
//! This module turns such text into plain JSON, reports mistakes with a line and a column, and
//! can change one value in a document while leaving every comment and the layout around it alone.
//!
//! Nothing here touches the file system.
//!
//! # Limits
//!
//! - Only comments and trailing commas are added to JSON. Single-quoted strings, unquoted keys and
//!   the rest of JSON5 are syntax errors.
//! - [`set_value`] and [`remove_value`] address object keys only. A path cannot step into an array.
//! - When a key is written more than once in an object the last one counts, as it does for
//!   `serde_json`. [`set_value`] changes that last one; [`remove_value`] removes all of them.

use recode_core::Coded;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// How deep objects may nest before the span scanner gives up. `serde_json` stops at 128, and
/// every document is checked by it first, so this is only a second fence.
const MAX_SCAN_DEPTH: usize = 200;

/// Why JSONC text could not be read or edited.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JsoncError {
    /// A `/*` with no `*/`. The position is where the comment starts.
    #[error("the block comment opened at line {line}, column {column} is never closed")]
    UnterminatedComment { line: usize, column: usize },
    /// The text is not valid JSON once comments and trailing commas are taken out, or it does not
    /// fit the type it was read into.
    #[error("{message} at line {line}, column {column}")]
    Syntax {
        line: usize,
        column: usize,
        message: String,
    },
    /// An edit was asked for, but the document is an array or a bare value.
    #[error("the top level of the document is not an object")]
    NotAnObject,
    /// An edit was asked for with no key.
    #[error("no key was given")]
    EmptyPath,
}

impl JsoncError {
    /// Line and column of the mistake, both counting from 1. Columns count characters.
    pub fn position(&self) -> Option<(usize, usize)> {
        match self {
            JsoncError::UnterminatedComment { line, column }
            | JsoncError::Syntax { line, column, .. } => Some((*line, *column)),
            JsoncError::NotAnObject | JsoncError::EmptyPath => None,
        }
    }
}

impl Coded for JsoncError {
    fn code(&self) -> &'static str {
        match self {
            JsoncError::UnterminatedComment { .. } => "jsonc_unterminated_comment",
            JsoncError::Syntax { .. } => "jsonc_syntax",
            JsoncError::NotAnObject => "jsonc_not_object",
            JsoncError::EmptyPath => "jsonc_empty_path",
        }
    }
}

/// Turn JSONC into JSON of exactly the same length.
///
/// Every comment byte becomes a space (line breaks inside comments are kept), a trailing comma
/// becomes a space, and a leading byte-order mark becomes three spaces. Strings are copied
/// untouched, so `"//"` inside a string stays. Because nothing moves, a byte offset, line or
/// column in the result means the same place in the input.
///
/// Fails only when a block comment is never closed. Anything else that is wrong is left for the
/// JSON parser to report.
pub fn strip(text: &str) -> Result<String, JsoncError> {
    let bytes = text.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        for slot in out.iter_mut().take(3) {
            *slot = b' ';
        }
        i = 3;
    }
    // Index of a comma that follows a value and has had nothing but white space and comments
    // after it so far. Only such a comma may be dropped before a closing bracket; `[,]` and
    // `[1,,]` stay as they are for the parser to refuse.
    let mut pending_comma: Option<usize> = None;
    let mut after_value = false;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'"' => {
                pending_comma = None;
                after_value = true;
                i += 1;
                while let Some(&inner) = bytes.get(i) {
                    match inner {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while let Some(&inner) = bytes.get(i) {
                    if inner == b'\n' {
                        break;
                    }
                    if inner != b'\r' {
                        blank(&mut out, i);
                    }
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                let mut closed = false;
                blank(&mut out, i);
                blank(&mut out, i + 1);
                i += 2;
                while let Some(&inner) = bytes.get(i) {
                    if inner == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        blank(&mut out, i);
                        blank(&mut out, i + 1);
                        i += 2;
                        closed = true;
                        break;
                    }
                    if inner != b'\n' && inner != b'\r' {
                        blank(&mut out, i);
                    }
                    i += 1;
                }
                if !closed {
                    let (line, column) = line_column(text, start);
                    return Err(JsoncError::UnterminatedComment { line, column });
                }
            }
            b',' => {
                pending_comma = after_value.then_some(i);
                after_value = false;
                i += 1;
            }
            b'}' | b']' => {
                if let Some(comma) = pending_comma.take() {
                    blank(&mut out, comma);
                }
                after_value = true;
                i += 1;
            }
            b'{' | b'[' | b':' => {
                pending_comma = None;
                after_value = false;
                i += 1;
            }
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            _ => {
                pending_comma = None;
                after_value = true;
                i += 1;
            }
        }
    }
    // Only whole comments, single commas and the byte-order mark were overwritten, each byte with
    // an ASCII space, so the bytes are still valid UTF-8 and this conversion changes nothing.
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn blank(out: &mut [u8], index: usize) {
    if let Some(slot) = out.get_mut(index) {
        *slot = b' ';
    }
}

/// Parse JSONC into a JSON value.
pub fn parse(text: &str) -> Result<Value, JsoncError> {
    parse_as(text)
}

/// Parse JSONC into any deserializable type.
pub fn parse_as<T: DeserializeOwned>(text: &str) -> Result<T, JsoncError> {
    let stripped = strip(text)?;
    serde_json::from_str(&stripped).map_err(|error| syntax_error(text, &error))
}

/// Whether the text holds nothing but white space and comments.
pub fn is_blank(text: &str) -> Result<bool, JsoncError> {
    Ok(strip(text)?.trim().is_empty())
}

fn syntax_error(text: &str, error: &serde_json::Error) -> JsoncError {
    let full = error.to_string();
    // serde_json ends its message with " at line L column C"; we report our own position.
    let message = match full.rfind(" at line ") {
        Some(cut) => full.get(..cut).unwrap_or(&full).to_string(),
        None => full,
    };
    let offset = offset_of(text, error.line(), error.column());
    let (line, column) = line_column(text, offset);
    JsoncError::Syntax {
        line,
        column,
        message,
    }
}

/// Byte offset of serde_json's `line` (from 1) and `column` (bytes into the line, from 1).
fn offset_of(text: &str, line: usize, byte_column: usize) -> usize {
    let start = if line <= 1 {
        0
    } else {
        text.bytes()
            .enumerate()
            .filter(|(_, byte)| *byte == b'\n')
            .nth(line - 2)
            .map(|(index, _)| index + 1)
            .unwrap_or(text.len())
    };
    let line_end = text
        .as_bytes()
        .iter()
        .skip(start)
        .position(|byte| *byte == b'\n')
        .map(|n| start + n)
        .unwrap_or(text.len());
    (start + byte_column.saturating_sub(1)).min(line_end)
}

/// Line and column (both from 1, columns in characters) of a byte offset.
pub(crate) fn line_column(text: &str, offset: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let before = bytes.get(..offset.min(bytes.len())).unwrap_or(bytes);
    let line = 1 + before.iter().filter(|byte| **byte == b'\n').count();
    let line_start = before
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    let column = 1 + before
        .iter()
        .skip(line_start)
        .filter(|byte| (**byte & 0xC0) != 0x80)
        .count();
    (line, column)
}

// ---------------------------------------------------------------------------------------------
// Spans: where each object member sits in the original text
// ---------------------------------------------------------------------------------------------

struct Member {
    key: String,
    /// Offset of the key's opening quote.
    key_start: usize,
    value: Node,
    /// Offset of the comma after the value, when there is one.
    comma: Option<usize>,
}

enum Kind {
    Object {
        members: Vec<Member>,
        /// Offset of the closing brace.
        close: usize,
    },
    Other,
}

struct Node {
    start: usize,
    end: usize,
    kind: Kind,
}

struct Scanner<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_trivia(&mut self) {
        if self.pos == 0 && self.bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            self.pos = 3;
        }
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.pos += 1,
                Some(b'/') => match self.bytes.get(self.pos + 1) {
                    Some(b'/') => {
                        while let Some(byte) = self.peek() {
                            if byte == b'\n' {
                                break;
                            }
                            self.pos += 1;
                        }
                    }
                    Some(b'*') => {
                        self.pos += 2;
                        loop {
                            match self.peek() {
                                None => return,
                                Some(b'*') if self.bytes.get(self.pos + 1) == Some(&b'/') => {
                                    self.pos += 2;
                                    break;
                                }
                                Some(_) => self.pos += 1,
                            }
                        }
                    }
                    _ => return,
                },
                _ => return,
            }
        }
    }

    /// Step over a string. `pos` is at the opening quote.
    fn skip_string(&mut self) -> Option<()> {
        self.pos += 1;
        loop {
            match self.peek()? {
                b'\\' => self.pos += 2,
                b'"' => {
                    self.pos += 1;
                    return Some(());
                }
                _ => self.pos += 1,
            }
        }
    }

    /// Step over an array, including anything nested in it. `pos` is at the opening bracket.
    fn skip_array(&mut self) -> Option<()> {
        let mut depth = 0usize;
        loop {
            self.skip_trivia();
            match self.peek()? {
                b'[' | b'{' => {
                    depth += 1;
                    self.pos += 1;
                }
                b']' | b'}' => {
                    depth = depth.saturating_sub(1);
                    self.pos += 1;
                    if depth == 0 {
                        return Some(());
                    }
                }
                b'"' => self.skip_string()?,
                _ => self.pos += 1,
            }
        }
    }

    fn value(&mut self, depth: usize) -> Option<Node> {
        if depth > MAX_SCAN_DEPTH {
            return None;
        }
        self.skip_trivia();
        let start = self.pos;
        let kind = match self.peek()? {
            b'{' => return self.object(depth),
            b'[' => {
                self.skip_array()?;
                Kind::Other
            }
            b'"' => {
                self.skip_string()?;
                Kind::Other
            }
            _ => {
                while let Some(byte) = self.peek() {
                    if matches!(
                        byte,
                        b',' | b'}' | b']' | b'/' | b' ' | b'\t' | b'\n' | b'\r'
                    ) {
                        break;
                    }
                    self.pos += 1;
                }
                if self.pos == start {
                    return None;
                }
                Kind::Other
            }
        };
        Some(Node {
            start,
            end: self.pos,
            kind,
        })
    }

    /// Read an object and remember where each member is. `pos` is at the opening brace.
    fn object(&mut self, depth: usize) -> Option<Node> {
        let start = self.pos;
        self.pos += 1;
        let mut members = Vec::new();
        loop {
            self.skip_trivia();
            match self.peek()? {
                b'}' => {
                    let close = self.pos;
                    self.pos += 1;
                    return Some(Node {
                        start,
                        end: self.pos,
                        kind: Kind::Object { members, close },
                    });
                }
                b'"' => {
                    let key_start = self.pos;
                    self.skip_string()?;
                    let key: String =
                        serde_json::from_str(self.text.get(key_start..self.pos)?).ok()?;
                    self.skip_trivia();
                    if self.peek()? != b':' {
                        return None;
                    }
                    self.pos += 1;
                    let value = self.value(depth + 1)?;
                    self.skip_trivia();
                    let comma = if self.peek()? == b',' {
                        let at = self.pos;
                        self.pos += 1;
                        Some(at)
                    } else {
                        None
                    };
                    members.push(Member {
                        key,
                        key_start,
                        value,
                        comma,
                    });
                }
                _ => return None,
            }
        }
    }
}

fn scan(text: &str) -> Option<Node> {
    Scanner::new(text).value(0)
}

/// The members of the object that holds the last key of `path`, and that key's index in it.
fn find_member<'n>(root: &'n Node, path: &[&str]) -> Option<(&'n [Member], usize)> {
    let mut node = root;
    let mut found = None;
    for (depth, key) in path.iter().enumerate() {
        let Kind::Object { members, .. } = &node.kind else {
            return None;
        };
        let index = members.iter().rposition(|member| member.key == *key)?;
        let member = members.get(index)?;
        if depth + 1 == path.len() {
            found = Some((members.as_slice(), index));
        } else {
            node = &member.value;
        }
    }
    found
}

/// Line and column (from 1) of the key at `path`, where `path` names object keys from the top.
/// `None` when the text cannot be scanned or the key is not there.
pub fn position_of(text: &str, path: &[&str]) -> Option<(usize, usize)> {
    let root = scan(text)?;
    let (members, index) = find_member(&root, path)?;
    let member = members.get(index)?;
    Some(line_column(text, member.key_start))
}

// ---------------------------------------------------------------------------------------------
// Editing
// ---------------------------------------------------------------------------------------------

struct Edit {
    start: usize,
    end: usize,
    text: String,
}

/// An edit could not be placed. This cannot happen for text that parsed, but a wrong offset must
/// become an error rather than a panic.
fn misplaced(text: &str, offset: usize) -> JsoncError {
    let (line, column) = line_column(text, offset);
    JsoncError::Syntax {
        line,
        column,
        message: "the document could not be edited in place".to_string(),
    }
}

fn apply(text: &str, mut edits: Vec<Edit>) -> Result<String, JsoncError> {
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.start));
    let mut out = text.to_string();
    let mut ceiling = out.len();
    for edit in edits {
        let fits = edit.start <= edit.end
            && edit.end <= ceiling
            && out.is_char_boundary(edit.start)
            && out.is_char_boundary(edit.end);
        if !fits {
            return Err(misplaced(text, edit.start.min(text.len())));
        }
        out.replace_range(edit.start..edit.end, &edit.text);
        ceiling = edit.start;
    }
    Ok(out)
}

fn line_start(text: &str, pos: usize) -> usize {
    text.as_bytes()
        .get(..pos.min(text.len()))
        .and_then(|before| before.iter().rposition(|byte| *byte == b'\n'))
        .map(|index| index + 1)
        .unwrap_or(0)
}

fn line_end(text: &str, pos: usize) -> usize {
    text.as_bytes()
        .iter()
        .skip(pos)
        .position(|byte| *byte == b'\n')
        .map(|n| pos + n)
        .unwrap_or(text.len())
}

fn is_blank_range(text: &str, start: usize, end: usize) -> bool {
    text.as_bytes().get(start..end).is_some_and(|slice| {
        slice
            .iter()
            .all(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
    })
}

/// The white space a line starts with, looking at the line that holds `pos`.
fn indent_of_line(text: &str, pos: usize) -> &str {
    let start = line_start(text, pos);
    let len = text
        .as_bytes()
        .iter()
        .skip(start)
        .take(pos.saturating_sub(start))
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    text.get(start..start + len).unwrap_or("")
}

fn starts_line(text: &str, pos: usize) -> bool {
    is_blank_range(text, line_start(text, pos), pos)
}

/// One level of indentation as this document writes it. Two spaces unless the first member of the
/// top object shows something else.
fn indent_unit(text: &str, root: &Node) -> String {
    if let Kind::Object { members, .. } = &root.kind
        && let Some(first) = members.first()
        && starts_line(text, first.key_start)
    {
        let indent = indent_of_line(text, first.key_start);
        if !indent.is_empty() {
            return indent.to_string();
        }
    }
    "  ".to_string()
}

/// Pretty JSON for `value`, with every line after the first pushed in by `indent` and nested
/// levels written with `unit`.
fn render(value: &Value, indent: &str, unit: &str) -> String {
    let pretty = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    let mut out = String::with_capacity(pretty.len());
    for (index, line) in pretty.lines().enumerate() {
        if index > 0 {
            out.push('\n');
            out.push_str(indent);
        }
        let body = line.trim_start_matches(' ');
        let levels = (line.len() - body.len()) / 2;
        for _ in 0..levels {
            out.push_str(unit);
        }
        out.push_str(body);
    }
    out
}

/// `{"a": {"b": value}}` for the keys `["a", "b"]`; `value` itself for no keys.
fn nest(keys: &[&str], value: &Value) -> Value {
    let mut out = value.clone();
    for key in keys.iter().rev() {
        let mut map = serde_json::Map::new();
        map.insert((*key).to_string(), out);
        out = Value::Object(map);
    }
    out
}

fn quoted(key: &str) -> String {
    Value::String(key.to_string()).to_string()
}

/// Move back from `from` over white space, never going below `floor`.
fn trim_back(text: &str, from: usize, floor: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = from;
    while at > floor
        && bytes
            .get(at - 1)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
    {
        at -= 1;
    }
    at
}

fn insert_member(
    text: &str,
    object: &Node,
    members: &[Member],
    close: usize,
    key: &str,
    value: &Value,
    unit: &str,
) -> Vec<Edit> {
    let outer = indent_of_line(text, object.start).to_string();
    let multiline = text
        .get(object.start..object.end)
        .is_some_and(|inside| inside.contains('\n'));
    let member_indent = match members.first() {
        Some(first) if starts_line(text, first.key_start) => {
            indent_of_line(text, first.key_start).to_string()
        }
        _ => format!("{outer}{unit}"),
    };
    let key = quoted(key);

    let Some(last) = members.last() else {
        let at = trim_back(text, close, object.start + 1);
        let body = render(value, &member_indent, unit);
        return vec![Edit {
            start: at,
            end: close,
            text: format!("\n{member_indent}{key}: {body}\n{outer}"),
        }];
    };

    if !multiline {
        let (at, lead) = match last.comma {
            Some(comma) => (comma + 1, " "),
            None => (last.value.end, ", "),
        };
        return vec![Edit {
            start: at,
            end: at,
            text: format!("{lead}{key}: {value}"),
        }];
    }

    let after_last = last.comma.map(|comma| comma + 1).unwrap_or(last.value.end);
    let at = trim_back(text, close, after_last);
    let body = render(value, &member_indent, unit);
    let trailing = if last.comma.is_some() { "," } else { "" };
    let mut addition = format!("\n{member_indent}{key}: {body}{trailing}\n{outer}");
    let mut edits = Vec::new();
    if last.comma.is_none() {
        if at == last.value.end {
            addition.insert(0, ',');
        } else {
            edits.push(Edit {
                start: last.value.end,
                end: last.value.end,
                text: ",".to_string(),
            });
        }
    }
    edits.push(Edit {
        start: at,
        end: close,
        text: addition,
    });
    edits
}

/// Set the value at `path` and return the new text.
///
/// `path` names object keys from the top, for example `["ui", "sound"]`. Objects on the way are
/// created when missing; a value on the way that is not an object is replaced by one. Comments,
/// key order and layout everywhere else are kept. New members copy the indentation of their
/// neighbours, and an object written on one line stays on one line. A key that already holds the
/// value is left exactly as it is written. Blank text (or text holding only comments) becomes a
/// new document.
pub fn set_value(text: &str, path: &[&str], value: &Value) -> Result<String, JsoncError> {
    if path.is_empty() {
        return Err(JsoncError::EmptyPath);
    }
    let stripped = strip(text)?;
    if stripped.trim().is_empty() {
        let mut out = String::new();
        let comments = text.trim_end();
        if !comments.trim_start_matches('\u{feff}').trim().is_empty() {
            out.push_str(comments);
            out.push('\n');
        }
        out.push_str(&render(&nest(path, value), "", "  "));
        out.push('\n');
        return Ok(out);
    }
    let whole: Value =
        serde_json::from_str(&stripped).map_err(|error| syntax_error(text, &error))?;
    if !whole.is_object() {
        return Err(JsoncError::NotAnObject);
    }
    let root = scan(text).ok_or_else(|| misplaced(text, 0))?;
    let unit = indent_unit(text, &root);

    let mut node = &root;
    for (depth, key) in path.iter().enumerate() {
        let Kind::Object { members, close } = &node.kind else {
            return Err(misplaced(text, node.start));
        };
        let rest = path.get(depth + 1..).unwrap_or(&[]);
        let existing = members.iter().rev().find(|member| member.key == *key);
        let edits = match existing {
            Some(member)
                if !rest.is_empty() && matches!(member.value.kind, Kind::Object { .. }) =>
            {
                node = &member.value;
                continue;
            }
            Some(member) => {
                let wanted = nest(rest, value);
                // Already so: leave the person's own layout of the value alone.
                let written = text.get(member.value.start..member.value.end);
                if written.and_then(|written| parse(written).ok()).as_ref() == Some(&wanted) {
                    return Ok(text.to_string());
                }
                // An object written on one line keeps to one line, as it does for a new member.
                let on_one_line = text
                    .get(node.start..node.end)
                    .is_some_and(|inside| !inside.contains('\n'));
                let replacement = if on_one_line {
                    wanted.to_string()
                } else {
                    render(&wanted, indent_of_line(text, member.key_start), &unit)
                };
                vec![Edit {
                    start: member.value.start,
                    end: member.value.end,
                    text: replacement,
                }]
            }
            None => insert_member(text, node, members, *close, key, &nest(rest, value), &unit),
        };
        return apply(text, edits);
    }
    // The loop always returns on the last key; a path cannot run out before that.
    Err(misplaced(text, 0))
}

fn removal_edits(text: &str, members: &[Member], index: usize) -> Vec<Edit> {
    let Some(member) = members.get(index) else {
        return Vec::new();
    };
    let mut edits = Vec::new();
    let mut start = member.key_start;
    let mut end = member.value.end;
    // The earliest offset `start` may move back to when tidying spaces.
    let mut floor = 0;
    match member.comma {
        Some(comma) => {
            if is_blank_range(text, member.value.end, comma) {
                end = comma + 1;
            } else {
                edits.push(Edit {
                    start: comma,
                    end: comma + 1,
                    text: String::new(),
                });
            }
        }
        None => {
            // The last member: the comma that separated it from the one before must go too.
            if let Some(previous) = index.checked_sub(1).and_then(|at| members.get(at))
                && let Some(comma) = previous.comma
            {
                floor = comma + 1;
                edits.push(Edit {
                    start: comma,
                    end: comma + 1,
                    text: String::new(),
                });
            }
        }
    }

    let first = line_start(text, start);
    let last = line_end(text, end);
    if first >= floor && is_blank_range(text, first, start) && is_blank_range(text, end, last) {
        // The member had its lines to itself: take the lines away, line break included.
        start = first;
        end = if last < text.len() { last + 1 } else { last };
    } else {
        let bytes = text.as_bytes();
        while bytes
            .get(end)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
        {
            end += 1;
        }
        if member.comma.is_none() {
            while start > floor
                && bytes
                    .get(start - 1)
                    .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
            {
                start -= 1;
            }
        }
    }
    edits.push(Edit {
        start,
        end,
        text: String::new(),
    });
    edits
}

/// Remove the member at `path` and return the new text. Text without that key comes back
/// unchanged. Comments and layout elsewhere are kept; an object left empty stays as `{}`.
pub fn remove_value(text: &str, path: &[&str]) -> Result<String, JsoncError> {
    if path.is_empty() {
        return Err(JsoncError::EmptyPath);
    }
    let mut current = text.to_string();
    // One pass per copy of the key. A key is almost never written twice; the bound only keeps a
    // pathological document from looping for long.
    for _ in 0..64 {
        let stripped = strip(&current)?;
        if stripped.trim().is_empty() {
            return Ok(current);
        }
        let whole: Value =
            serde_json::from_str(&stripped).map_err(|error| syntax_error(&current, &error))?;
        if !whole.is_object() {
            return Err(JsoncError::NotAnObject);
        }
        let root = scan(&current).ok_or_else(|| misplaced(&current, 0))?;
        let Some((members, index)) = find_member(&root, path) else {
            return Ok(current);
        };
        let edits = removal_edits(&current, members, index);
        current = apply(&current, edits)?;
    }
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_column_counts_characters_not_bytes() {
        let text = "a\né€x";
        assert_eq!(line_column(text, 0), (1, 1));
        assert_eq!(line_column(text, 2), (2, 1));
        // `é` is two bytes and `€` three: `x` is the third character of line 2.
        assert_eq!(line_column(text, 2 + 2 + 3), (2, 3));
        assert_eq!(line_column(text, 999), (2, 4));
    }

    #[test]
    fn offset_of_clamps_to_the_line() {
        let text = "ab\ncd\n";
        assert_eq!(offset_of(text, 1, 1), 0);
        assert_eq!(offset_of(text, 2, 2), 4);
        assert_eq!(offset_of(text, 2, 99), 5);
        assert_eq!(offset_of(text, 9, 1), text.len());
    }

    #[test]
    fn render_reindents_nested_values() {
        let value = serde_json::json!({"a": {"b": [1]}});
        assert_eq!(
            render(&value, "\t", "\t"),
            "{\n\t\t\"a\": {\n\t\t\t\"b\": [\n\t\t\t\t1\n\t\t\t]\n\t\t}\n\t}"
        );
    }

    #[test]
    fn scanner_survives_garbage() {
        for text in [
            "",
            "{",
            "{\"a\"",
            "{\"a\":",
            "[",
            "{\"a\": [}",
            "/*",
            "{]",
            "\"x",
        ] {
            let _ = scan(text);
            let _ = position_of(text, &["a"]);
        }
    }
}
