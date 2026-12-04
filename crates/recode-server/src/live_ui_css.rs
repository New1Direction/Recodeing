//! Pick and Set's Save with live UI on: change declarations in one rule of one of the page's
//! stylesheets, in the live UI folder (`RECODE_UI_DIR`).
//!
//! The page names the rule by file, the line its selector starts on and the selector itself,
//! and each change by property, the value it read there (`expected`, or none when the rule did
//! not set it) and the new value (or none, to remove the declaration). Nothing is written unless
//! every change still matches the file: a rule that moved or a value that changed since the page
//! read it is an error, so an edit made meanwhile by the agent or an editor is never overwritten.
//!
//! Only the page's own stylesheets, a fixed list of properties and short plain values with
//! balanced brackets are accepted. A value cannot hold a semicolon, brace, quote, comment or anything that loads a
//! URL, so it cannot add a declaration or a rule. The file is replaced in one step.
//!
//! Limits: the check that the file is unchanged happens when it is read; a write by another
//! program in the moment between that read and the replace is lost, and two servers sharing one
//! folder are not kept apart. A read-only file is refused. The reader understands the CSS this
//! project writes; it does not edit nested rules (CSS nesting) or a declaration split across a
//! comment. Comments between declarations are kept.

use crate::{Shared, api_authenticated, json_response, live_ui, status_response};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_core::Coded;
use serde::Deserialize;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// The page's stylesheets Pick and Set may change. Kept in step with `ui/pick-css.js`.
pub(crate) const EDITABLE_FILES: [&str; 9] = [
    "dashboard.css",
    "material.css",
    "appearance.css",
    "hover.css",
    "appearance-panel.css",
    "appearance-presets.css",
    "models-panel.css",
    "bots.css",
    "snow.css",
];

/// The properties Pick and Set may set. Kept in step with `ui/pick-css.js`.
const EDITABLE_PROPERTIES: [&str; 15] = [
    "color",
    "background-color",
    "border-color",
    "font-size",
    "font-weight",
    "line-height",
    "letter-spacing",
    "padding",
    "margin",
    "gap",
    "border-width",
    "border-radius",
    "width",
    "height",
    "opacity",
];

const MAX_VALUE_CHARS: usize = 120;
const MAX_SELECTOR_CHARS: usize = 400;
const MAX_CHANGES: usize = 16;
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// One save from the panel: changes to one rule.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CssEdit {
    pub(crate) file: String,
    pub(crate) line: usize,
    pub(crate) selector: String,
    pub(crate) changes: Vec<CssChange>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CssChange {
    pub(crate) property: String,
    /// The value the page read in this rule, or none when the rule did not set the property.
    pub(crate) expected: Option<String>,
    /// The new value, or none to remove the declaration.
    pub(crate) value: Option<String>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CssEditError {
    #[error("{0:?} is not one of the page's stylesheets")]
    FileNotEditable(String),
    #[error("{0:?} is not a property Pick and Set can set")]
    PropertyNotEditable(String),
    #[error(
        "the value for {0} is not allowed: one plain value of at most 120 characters, with no URL, quote, brace, semicolon or comment"
    )]
    UnsafeValue(String),
    #[error("the selector is empty, longer than 400 characters or holds a brace or semicolon")]
    BadSelector,
    #[error("no changes were sent, or more than 16")]
    ChangeCount,
    #[error(
        "no rule `{selector}` starts on line {line} of the file; it changed since the page read it, so reload the page and pick again"
    )]
    RuleNotFound { selector: String, line: usize },
    #[error(
        "{property} in this rule is now {found}, not {expected}; the file changed since the page read it, so reload the page and pick again"
    )]
    Changed {
        property: String,
        expected: String,
        found: String,
    },
    #[error("{0}")]
    Read(live_ui::LiveUiError),
    #[error("{0} in the live UI folder could not be written, or is read-only")]
    Unwritable(String),
}

impl Coded for CssEditError {
    fn code(&self) -> &'static str {
        match self {
            Self::FileNotEditable(_) => "live_ui_css_file",
            Self::PropertyNotEditable(_) => "live_ui_css_property",
            Self::UnsafeValue(_) => "live_ui_css_value",
            Self::BadSelector => "live_ui_css_selector",
            Self::ChangeCount => "live_ui_css_change_count",
            Self::RuleNotFound { .. } => "live_ui_css_rule_not_found",
            Self::Changed { .. } => "live_ui_css_changed",
            Self::Read(error) => error.code(),
            Self::Unwritable(_) => "live_ui_css_unwritable",
        }
    }
}

// ---- checks --------------------------------------------------------------------------------

/// True when every `(` and `[` in `text` is closed, in order. An open one would swallow the rest
/// of the stylesheet, so a value with one is refused.
fn brackets_balance(text: &str) -> bool {
    let mut open = Vec::new();
    for c in text.chars() {
        match c {
            '(' | '[' => open.push(c),
            ')' if open.pop() != Some('(') => return false,
            ']' if open.pop() != Some('[') => return false,
            _ => {}
        }
    }
    open.is_empty()
}

fn is_safe_value(value: &str) -> bool {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    !trimmed.is_empty()
        && trimmed.chars().count() <= MAX_VALUE_CHARS
        && !trimmed.chars().any(|c| {
            matches!(
                c,
                ';' | '{' | '}' | '<' | '>' | '\\' | '!' | '"' | '\'' | '`' | '@' | '\n' | '\r'
            )
        })
        && !trimmed.contains("/*")
        && !trimmed.contains("*/")
        && brackets_balance(trimmed)
        && !lower.contains("image")
        && !["url(", "expression(", "attr(", "src("]
            .iter()
            .any(|bad| compact.contains(bad))
}

fn check(edit: &CssEdit) -> Result<(), CssEditError> {
    if !EDITABLE_FILES.contains(&edit.file.as_str()) {
        return Err(CssEditError::FileNotEditable(edit.file.clone()));
    }
    let selector = normalize(&edit.selector);
    // The same rule as the page's: no braces, semicolons, at-rules, escapes or comments.
    if selector.is_empty()
        || edit.selector.chars().count() > MAX_SELECTOR_CHARS
        || edit.selector.contains(['{', '}', ';', '@', '\\'])
        || edit.selector.contains("/*")
    {
        return Err(CssEditError::BadSelector);
    }
    if edit.changes.is_empty() || edit.changes.len() > MAX_CHANGES {
        return Err(CssEditError::ChangeCount);
    }
    for change in &edit.changes {
        if !EDITABLE_PROPERTIES.contains(&change.property.as_str()) {
            return Err(CssEditError::PropertyNotEditable(change.property.clone()));
        }
        if change
            .value
            .as_deref()
            .is_some_and(|value| !is_safe_value(value))
        {
            return Err(CssEditError::UnsafeValue(change.property.clone()));
        }
    }
    Ok(())
}

// ---- reading the stylesheet ----------------------------------------------------------------

/// Comments removed and runs of white space made one space: the form selectors are compared in.
fn normalize(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        out.push(' ');
        rest = rest[start + 2..]
            .find("*/")
            .map_or("", |end| &rest[start + 2 + end + 2..]);
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Index just past the comment or string at `at`, or `at` when neither starts there.
fn skip_quoted_or_comment(bytes: &[u8], at: usize) -> usize {
    match bytes.get(at) {
        Some(b'/') if bytes.get(at + 1) == Some(&b'*') => {
            let mut cursor = at + 2;
            while cursor + 1 < bytes.len() && !(bytes[cursor] == b'*' && bytes[cursor + 1] == b'/')
            {
                cursor += 1;
            }
            (cursor + 2).min(bytes.len())
        }
        Some(&quote @ (b'"' | b'\'')) => {
            let mut cursor = at + 1;
            while cursor < bytes.len() && bytes[cursor] != quote && bytes[cursor] != b'\n' {
                cursor += if bytes[cursor] == b'\\' { 2 } else { 1 };
            }
            (cursor + 1).min(bytes.len())
        }
        _ => at,
    }
}

/// From `at`, the index of the first of `stops` outside comments, strings and brackets, or the
/// end of `bytes[..end]`.
fn find_stop(bytes: &[u8], mut at: usize, end: usize, stops: &[u8]) -> usize {
    let mut depth = 0usize;
    while at < end {
        let skipped = skip_quoted_or_comment(bytes, at);
        if skipped != at {
            at = skipped;
            continue;
        }
        let byte = bytes[at];
        if depth == 0 && stops.contains(&byte) {
            return at;
        }
        match byte {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        at += 1;
    }
    end
}

/// The index of the `}` closing the block whose `{` is at `open`.
fn block_end(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut at = open;
    while at < bytes.len() {
        let skipped = skip_quoted_or_comment(bytes, at);
        if skipped != at {
            at = skipped;
            continue;
        }
        match bytes[at] {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
        at += 1;
    }
    None
}

fn skip_space_and_comments(bytes: &[u8], mut at: usize) -> usize {
    loop {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        if bytes.get(at) == Some(&b'/') && bytes.get(at + 1) == Some(&b'*') {
            at = skip_quoted_or_comment(bytes, at);
        } else {
            return at;
        }
    }
}

fn line_start(text: &str, line: usize) -> Option<usize> {
    if line == 0 {
        return None;
    }
    if line == 1 {
        return Some(0);
    }
    text.match_indices('\n').nth(line - 2).map(|(at, _)| at + 1)
}

fn line_of(text: &str, at: usize) -> usize {
    text[..at].matches('\n').count() + 1
}

/// The `{` and `}` of the rule whose selector is `selector` and starts on `line`.
fn find_rule(text: &str, line: usize, selector: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let wanted = normalize(selector);
    let mut at = line_start(text, line)?;
    loop {
        at = skip_space_and_comments(bytes, at);
        if at >= bytes.len() || line_of(text, at) != line {
            return None;
        }
        let stop = find_stop(bytes, at, bytes.len(), b"{;}");
        match bytes.get(stop) {
            Some(b'{') if normalize(&text[at..stop]) == wanted => {
                return Some((stop, block_end(bytes, stop)?));
            }
            Some(b'{') => at = block_end(bytes, stop)? + 1,
            Some(_) => at = stop + 1,
            None => return None,
        }
    }
}

/// One declaration in a rule's body, by byte ranges in the whole text.
struct Declaration {
    property: String,
    /// Where the declaration starts (its property name).
    start: usize,
    /// The value, without `!important` and surrounding white space.
    value: (usize, usize),
    /// Just past the `;` that ends it, or the end of the value when there is none.
    end: usize,
    has_semicolon: bool,
}

fn declarations(text: &str, open: usize, close: usize) -> Vec<Declaration> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut at = open + 1;
    while at < close {
        at = skip_space_and_comments(bytes, at);
        if at >= close {
            break;
        }
        let stop = find_stop(bytes, at, close, b";{");
        if bytes.get(stop) == Some(&b'{') {
            // A nested rule: not read, and skipped whole.
            at = block_end(bytes, stop).map_or(close, |end| end + 1);
            continue;
        }
        let chunk = &text[at..stop];
        if let Some(colon) = chunk.find(':') {
            let property = chunk[..colon].trim().to_ascii_lowercase();
            let raw = &chunk[colon + 1..];
            let lead = raw.len() - raw.trim_start().len();
            let mut value = raw.trim();
            let lower = value.to_ascii_lowercase();
            if let Some(bang) = lower.rfind('!')
                && lower[bang + 1..].trim() == "important"
            {
                value = value[..bang].trim_end();
            }
            let value_start = at + colon + 1 + lead;
            found.push(Declaration {
                property,
                start: at,
                value: (value_start, value_start + value.len()),
                end: if stop < close {
                    stop + 1
                } else {
                    at + chunk.trim_end().len()
                },
                has_semicolon: stop < close,
            });
        }
        at = stop + 1;
    }
    found
}

fn indent_of_line(text: &str, at: usize) -> &str {
    let start = text[..at].rfind('\n').map_or(0, |newline| newline + 1);
    let line = &text[start..];
    &line[..line.len() - line.trim_start().len()]
}

/// The text with one change made to the rule at `open`..`close`.
fn change_rule(
    text: &str,
    open: usize,
    close: usize,
    change: &CssChange,
) -> Result<String, CssEditError> {
    let all = declarations(text, open, close);
    let own = all.iter().rfind(|d| d.property == change.property);
    let found = own.map(|d| text[d.value.0..d.value.1].trim().to_string());
    let expected = change.expected.as_deref().map(str::trim);
    if found.as_deref() != expected {
        return Err(CssEditError::Changed {
            property: change.property.clone(),
            expected: expected.unwrap_or("not set").to_string(),
            found: found.unwrap_or_else(|| "not set".to_string()),
        });
    }
    let value = change.value.as_deref().map(str::trim);
    Ok(match (own, value) {
        (Some(d), Some(value)) => format!("{}{value}{}", &text[..d.value.0], &text[d.value.1..]),
        (Some(d), None) => remove_declaration(text, d),
        (None, Some(value)) => insert_declaration(text, open, close, &all, &change.property, value),
        (None, None) => text.to_string(),
    })
}

fn remove_declaration(text: &str, declaration: &Declaration) -> String {
    let line_begin = text[..declaration.start]
        .rfind('\n')
        .map_or(0, |newline| newline + 1);
    let alone_before = text[line_begin..declaration.start].trim().is_empty();
    let rest = &text[declaration.end..];
    let line_rest = rest.find('\n').map_or(rest, |newline| &rest[..newline]);
    if alone_before && line_rest.trim().is_empty() {
        let end = declaration.end + line_rest.len() + usize::from(rest.len() > line_rest.len());
        return format!("{}{}", &text[..line_begin], &text[end..]);
    }
    let end = declaration.end + (rest.len() - rest.trim_start_matches([' ', '\t']).len());
    format!("{}{}", &text[..declaration.start], &text[end..])
}

fn insert_declaration(
    text: &str,
    open: usize,
    close: usize,
    all: &[Declaration],
    property: &str,
    value: &str,
) -> String {
    let multi_line = text[open..close].contains('\n');
    if let Some(last) = all.last() {
        let semicolon = if last.has_semicolon { "" } else { ";" };
        let gap = if multi_line {
            format!("\n{}", indent_of_line(text, last.start))
        } else {
            " ".to_string()
        };
        return format!(
            "{}{semicolon}{gap}{property}: {value};{}",
            &text[..last.end],
            &text[last.end..]
        );
    }
    let rule_indent = indent_of_line(text, open);
    if multi_line {
        let close_line = text[..close]
            .rfind('\n')
            .map_or(close, |newline| newline + 1);
        return format!(
            "{}{rule_indent}  {property}: {value};\n{}",
            &text[..close_line],
            &text[close_line..]
        );
    }
    format!("{} {property}: {value}; {}", &text[..=open], &text[close..])
}

/// The stylesheet `text` with every change in `edit` made, or the first reason it cannot be.
pub(crate) fn apply(text: &str, edit: &CssEdit) -> Result<String, CssEditError> {
    check(edit)?;
    let not_found = || CssEditError::RuleNotFound {
        selector: normalize(&edit.selector),
        line: edit.line,
    };
    let mut current = text.to_string();
    for change in &edit.changes {
        let (open, close) = find_rule(&current, edit.line, &edit.selector).ok_or_else(not_found)?;
        current = change_rule(&current, open, close, change)?;
    }
    Ok(current)
}

// ---- the file and the endpoint -------------------------------------------------------------

/// One save at a time, so two quick saves cannot both read the old file.
static EDIT_LOCK: Mutex<()> = Mutex::new(());

fn edit_file(folder: &Path, edit: &CssEdit) -> Result<(), CssEditError> {
    check(edit)?;
    let _guard = EDIT_LOCK
        .lock()
        .map_err(|_| CssEditError::Unwritable(edit.file.clone()))?;
    let bytes = live_ui::read(folder, &edit.file).map_err(CssEditError::Read)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| CssEditError::Read(live_ui::LiveUiError::Unreadable(edit.file.clone())))?;
    let updated = apply(&text, edit)?;
    let unwritable = || CssEditError::Unwritable(edit.file.clone());
    let target = crate::project_fs::check_no_symlink(folder, Path::new(&edit.file))
        .map_err(|_| unwritable())?;
    let permissions = fs::metadata(&target)
        .map_err(|_| unwritable())?
        .permissions();
    if permissions.readonly() {
        return Err(unwritable());
    }
    let temporary = folder.join(temporary_name(&edit.file));
    if write_new(&temporary, updated.as_bytes(), permissions)
        .and_then(|()| fs::rename(&temporary, &target))
        .is_err()
    {
        // The save failed and says so; the half-written copy is not left in the checkout.
        let _ = fs::remove_file(&temporary);
        return Err(unwritable());
    }
    Ok(())
}

/// A name in the folder no other save uses: this process, the time, and a counter.
fn temporary_name(file: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    format!(".{file}.pick-{}-{nanos}-{count}.tmp", std::process::id())
}

/// Writes a new file (never an existing one, nor through a link), flushed to disk.
fn write_new(path: &Path, bytes: &[u8], permissions: fs::Permissions) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.set_permissions(permissions)?;
    file.sync_all()
}

fn error_status(error: &CssEditError) -> StatusCode {
    match error {
        CssEditError::RuleNotFound { .. } | CssEditError::Changed { .. } => StatusCode::CONFLICT,
        CssEditError::Read(_) | CssEditError::Unwritable(_) => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    }
}

pub(crate) async fn post_css_edit(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(folder) = state.config.ui_dir.clone() else {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({ "error": "live_ui_off", "message": "Live UI is off, so the page's files are the built-in copies and cannot be changed. Set RECODE_UI_DIR (ui_dir= in the Mac app's launch.conf)." }),
        );
    };
    let edit = (body.len() <= MAX_REQUEST_BYTES)
        .then(|| serde_json::from_slice::<CssEdit>(&body).ok())
        .flatten();
    let Some(edit) = edit else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected file, line, selector and changes, under 16 KB." }),
        );
    };
    match edit_file(&folder, &edit) {
        Ok(()) => {
            let properties: Vec<&str> = edit.changes.iter().map(|c| c.property.as_str()).collect();
            // Debug formatting escapes anything that could fake a log line.
            eprintln!(
                "Live UI: Pick and Set changed {} in {} (rule {:?}, line {})",
                properties.join(", "),
                edit.file,
                normalize(&edit.selector),
                edit.line
            );
            json_response(
                &state,
                StatusCode::OK,
                json!({ "ok": true, "file": edit.file }),
            )
        }
        Err(error) => {
            eprintln!(
                "Live UI: Pick and Set did not save: {error} ({})",
                error.code()
            );
            json_response(
                &state,
                error_status(&error),
                json!({ "error": error.code(), "message": error.to_string() }),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(
        line: usize,
        selector: &str,
        changes: &[(&str, Option<&str>, Option<&str>)],
    ) -> CssEdit {
        CssEdit {
            file: "dashboard.css".into(),
            line,
            selector: selector.into(),
            changes: changes
                .iter()
                .map(|(property, expected, value)| CssChange {
                    property: (*property).into(),
                    expected: expected.map(Into::into),
                    value: value.map(Into::into),
                })
                .collect(),
        }
    }

    const SHEET: &str = "/* pills */\n.pill,\n.badge > .pill {\n  color: var(--violet);\n  padding: 2px 9px !important;\n}\n\n@media (max-width: 520px) {\n  .pill { color: red }\n}\n.empty {}\n.open {\n}\n";

    #[test]
    fn replaces_a_value_in_place_and_keeps_important() {
        let out = apply(
            SHEET,
            &edit(
                2,
                ".pill, .badge > .pill",
                &[
                    ("color", Some("var(--violet)"), Some("#3ddc97")),
                    ("padding", Some("2px 9px"), Some("3px 10px")),
                ],
            ),
        )
        .unwrap();
        assert!(
            out.contains("  color: #3ddc97;\n  padding: 3px 10px !important;\n}"),
            "{out}"
        );
        assert_eq!(out.lines().count(), SHEET.lines().count());
    }

    #[test]
    fn adds_a_declaration_where_the_rule_has_none() {
        let out = apply(
            SHEET,
            &edit(
                2,
                ".pill,\n.badge > .pill",
                &[("opacity", None, Some("0.8"))],
            ),
        )
        .unwrap();
        assert!(
            out.contains("  padding: 2px 9px !important;\n  opacity: 0.8;\n}"),
            "{out}"
        );
        // One line, no final semicolon: one is added before the new declaration.
        let out = apply(SHEET, &edit(9, ".pill", &[("gap", None, Some("4px"))])).unwrap();
        assert!(out.contains("  .pill { color: red; gap: 4px; }"), "{out}");
        let out = apply(SHEET, &edit(11, ".empty", &[("margin", None, Some("0"))])).unwrap();
        assert!(out.contains(".empty { margin: 0; }"), "{out}");
        let out = apply(SHEET, &edit(12, ".open", &[("margin", None, Some("0"))])).unwrap();
        assert!(out.contains(".open {\n  margin: 0;\n}"), "{out}");
    }

    #[test]
    fn removes_a_declaration_with_its_line() {
        let out = apply(
            SHEET,
            &edit(
                2,
                ".pill, .badge > .pill",
                &[("color", Some("var(--violet)"), None)],
            ),
        )
        .unwrap();
        assert!(
            out.contains(".badge > .pill {\n  padding: 2px 9px !important;\n}"),
            "{out}"
        );
    }

    #[test]
    fn refuses_when_the_file_changed_since_the_page_read_it() {
        let changed = apply(
            SHEET,
            &edit(
                2,
                ".pill, .badge > .pill",
                &[("color", Some("blue"), Some("red"))],
            ),
        );
        assert_eq!(changed.unwrap_err().code(), "live_ui_css_changed");
        let added = apply(
            SHEET,
            &edit(
                2,
                ".pill, .badge > .pill",
                &[("opacity", Some("1"), Some("0.5"))],
            ),
        );
        assert_eq!(added.unwrap_err().code(), "live_ui_css_changed");
        let moved = apply(
            SHEET,
            &edit(
                3,
                ".pill, .badge > .pill",
                &[("color", Some("var(--violet)"), Some("red"))],
            ),
        );
        assert_eq!(moved.unwrap_err().code(), "live_ui_css_rule_not_found");
        let other = apply(
            SHEET,
            &edit(2, ".pill", &[("color", Some("var(--violet)"), Some("red"))]),
        );
        assert_eq!(other.unwrap_err().code(), "live_ui_css_rule_not_found");
        // Nothing is written when any one change fails: the whole save is refused.
        let mixed = apply(
            SHEET,
            &edit(
                2,
                ".pill, .badge > .pill",
                &[
                    ("color", Some("var(--violet)"), Some("red")),
                    ("gap", Some("1px"), Some("2px")),
                ],
            ),
        );
        assert_eq!(mixed.unwrap_err().code(), "live_ui_css_changed");
    }

    #[test]
    fn a_value_cannot_add_declarations_rules_or_urls() {
        for bad in [
            "red; background: blue",
            "red } .x { color: blue",
            "url(https://example.com/a.png)",
            "URL (x)",
            "image-set(a 1x)",
            "red !important",
            "\"quoted\"",
            "red /* note */",
            "rgb(1 2 3",
            "calc(1px))",
            "a[b",
            "a\nb",
            "",
            &"9".repeat(121),
        ] {
            let result = apply(
                SHEET,
                &edit(
                    2,
                    ".pill, .badge > .pill",
                    &[("color", Some("var(--violet)"), Some(bad))],
                ),
            );
            assert_eq!(result.unwrap_err().code(), "live_ui_css_value", "{bad:?}");
        }
        let at_rule = apply(
            SHEET,
            &edit(11, "@font-face", &[("font-weight", None, Some("400"))]),
        );
        assert_eq!(at_rule.unwrap_err().code(), "live_ui_css_selector");
        let property = apply(
            SHEET,
            &edit(2, ".pill, .badge > .pill", &[("content", None, Some("x"))]),
        );
        assert_eq!(property.unwrap_err().code(), "live_ui_css_property");
        let mut file = edit(
            2,
            ".pill, .badge > .pill",
            &[("color", Some("var(--violet)"), Some("red"))],
        );
        file.file = "../secret.css".into();
        assert_eq!(apply(SHEET, &file).unwrap_err().code(), "live_ui_css_file");
        file.file = "pick.css".into();
        assert_eq!(apply(SHEET, &file).unwrap_err().code(), "live_ui_css_file");
    }

    #[test]
    fn finds_a_rule_that_starts_mid_line_and_skips_strings_and_comments() {
        let sheet = ".a { content: \"}\"; } .b { color: red; /* } */ }\n";
        let out = apply(
            sheet,
            &edit(1, ".b", &[("color", Some("red"), Some("blue"))]),
        )
        .unwrap();
        assert_eq!(out, ".a { content: \"}\"; } .b { color: blue; /* } */ }\n");
    }

    #[cfg(unix)]
    #[test]
    fn edit_file_writes_the_live_ui_folder_in_one_step() {
        let temp = tempfile::tempdir().unwrap();
        let ui = temp.path();
        fs::write(ui.join("dashboard.css"), SHEET).unwrap();
        let change = edit(
            2,
            ".pill, .badge > .pill",
            &[("color", Some("var(--violet)"), Some("#3ddc97"))],
        );
        edit_file(ui, &change).unwrap();
        assert!(
            fs::read_to_string(ui.join("dashboard.css"))
                .unwrap()
                .contains("color: #3ddc97;")
        );
        // The same save again: the value is no longer what the page read, so nothing changes.
        assert_eq!(
            edit_file(ui, &change).unwrap_err().code(),
            "live_ui_css_changed"
        );
        let names: Vec<_> = fs::read_dir(ui)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "no temporary file is left: {names:?}");
        // A read-only file is refused, not replaced.
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(ui.join("dashboard.css"), fs::Permissions::from_mode(0o444)).unwrap();
        let next = edit(
            2,
            ".pill, .badge > .pill",
            &[("color", Some("#3ddc97"), Some("red"))],
        );
        assert_eq!(
            edit_file(ui, &next).unwrap_err().code(),
            "live_ui_css_unwritable"
        );
        assert!(
            fs::read_to_string(ui.join("dashboard.css"))
                .unwrap()
                .contains("color: #3ddc97;")
        );
    }
}
