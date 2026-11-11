//! Export and import.
//!
//! # `recode-take@v1`
//!
//! One JSON object holding one take:
//!
//! ```json
//! {
//!   "format": "recode-take@v1",
//!   "generator": "recode 0.1.0",
//!   "take": {
//!     "id": "tk_...", "title": "Fix the retry loop",
//!     "cwd": "/w/app", "project_root": "/w/app",
//!     "gain": "warm", "model": "anthropic/claude-opus-5-5",
//!     "kind": "main", "parent": null,
//!     "tags": ["bug"], "pinned": false, "shelved": false,
//!     "hold": null, "share": "private",
//!     "created_ms": 1794312000000, "updated_ms": 1794312060000,
//!     "totals": { "usage": { "input": 1200, "output": 300 },
//!                 "known_cost_micro_usd": 10800, "unpriced_calls": 0 }
//!   },
//!   "messages": [
//!     { "seq": 1, "index": "default", "message": { "id": "msg_...", "role": "user", ... } }
//!   ],
//!   "bounces": [
//!     { "n": 1, "from_seq": 7, "summary_seq": 7, "created_ms": 1794312050000 }
//!   ]
//! }
//! ```
//!
//! | Field | Meaning |
//! | --- | --- |
//! | `format` | Always `recode-take@v1`. A reader refuses anything else |
//! | `generator` | The build that wrote the file. Informational |
//! | `take.parent` | `null`, or `{"take": id, "message": id}`; `message` may be absent |
//! | `take.hold` | `null`, `{"until": "activity"}` or `{"until": "time", "ms": ...}` |
//! | `take.totals` | Absent token counts and an absent `known_cost_micro_usd` mean unknown, not zero |
//! | `messages[].seq` | 1, 2, 3, ... with no gaps |
//! | `messages[].index` | What is searchable: `"default"` (the message's text blocks), `"none"`, or `{"custom": "text"}` |
//! | `messages[].message` | A `recode_core::Message`, whole, including the provider's raw reply |
//! | `bounces[]` | Bounce points, oldest first |
//!
//! Import writes back exactly what the file says: exporting the imported take gives the same
//! document. Readers refuse a file with fields they do not know rather than dropping them.
//!
//! # Limits
//!
//! - The take's `state` is not exported; an imported take is `idle`.
//! - The run journal (runs, model calls, tool calls) is not exported. The totals it produced are.
//! - Tape files and blobs live outside the database and are not part of the export.
//! - Markdown export is for reading. It leaves out reasoning, shortens tool traffic to one line
//!   per call, and cannot be imported.
//! - Markdown export copies message text as it was written. Names that come from a model or a
//!   file (tool names, call ids, model ids, file names) are kept to one line, but the text of a
//!   message may itself hold Markdown, including lines that look like this transcript's own
//!   headings. Do not treat the transcript as proof of who said what; the JSON export is the
//!   record.
//! - Import checks form, not truth. It refuses ids that are not ids, numbers the database
//!   cannot hold, gaps in the numbering and unknown fields, but a document can still claim any
//!   totals, timestamps, share level or bounce points it likes. Import only files you trust.

use crate::error::{LARGEST_STORED, StoreError};
use crate::messages::{
    BouncePoint, IndexText, StoredMessage, check_message, insert_at, load_bounces, load_messages,
};
use crate::reel::indexed_texts;
use crate::store::{Result, Store};
use crate::takes::{
    Hold, ParentLink, Share, Take, TakeKind, TakeState, Totals, check_ids, check_model,
    check_shape, clean_title, insert_take, normalize_tags, require_take,
};
use crate::time::rfc3339_utc;
use recode_core::names::{BIN, VERSION};
use recode_core::{Block, Gain, ImageSource, Message, MessageKind, ModelRef, Part, Role, TakeId};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt::Write as _;

/// The name and version of the JSON export format.
pub const EXPORT_FORMAT: &str = "recode-take@v1";

/// A take as `recode-take@v1`. See the module documentation for the shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TakeExport {
    /// Always [`EXPORT_FORMAT`].
    pub format: String,
    /// The build that wrote the document, for example `recode 0.1.0`. Informational.
    pub generator: String,
    /// The take's own fields.
    pub take: ExportedTake,
    /// Every message, oldest first.
    pub messages: Vec<ExportedMessage>,
    /// Every bounce point, oldest first.
    pub bounces: Vec<BouncePoint>,
}

/// The take's own fields inside a [`TakeExport`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportedTake {
    /// The take's id.
    pub id: TakeId,
    /// The title, or `None` if the take has none.
    pub title: Option<String>,
    /// The working directory, as an absolute path.
    pub cwd: String,
    /// The project root, as an absolute path.
    pub project_root: String,
    /// The take's gain.
    pub gain: Gain,
    /// The model the take runs on.
    pub model: ModelRef,
    /// How the take came to be.
    pub kind: TakeKind,
    /// Where it came from. `None` exactly when `kind` is `main`.
    pub parent: Option<ParentLink>,
    /// Tags in stored form: lowercase, sorted, no repeats.
    pub tags: Vec<String>,
    /// Whether the take is pinned.
    pub pinned: bool,
    /// Whether the take is shelved.
    pub shelved: bool,
    /// The hold on the take, if any, as stored.
    pub hold: Option<Hold>,
    /// Who can see the take.
    pub share: Share,
    /// When it was created, in milliseconds since the Unix epoch.
    pub created_ms: u64,
    /// When the conversation last moved, in milliseconds since the Unix epoch.
    pub updated_ms: u64,
    /// What the take has used so far.
    pub totals: Totals,
}

/// One message inside a [`TakeExport`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportedMessage {
    /// Position in the take, from 1.
    pub seq: u64,
    /// What text of the message is searchable.
    pub index: IndexText,
    /// The message, whole.
    pub message: Message,
}

/// Which id an imported take gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImportMode {
    /// The id in the file. Fails with [`StoreError::TakeExists`] if this database has it already.
    KeepId,
    /// A fresh id, so a take can be imported next to its original.
    NewId,
}

impl TakeExport {
    /// The document as indented JSON, ending in a newline.
    pub fn to_json(&self) -> Result<String> {
        let mut json = serde_json::to_string_pretty(self).map_err(|error| {
            StoreError::BadExport(format!("the take could not be written as JSON: {error}"))
        })?;
        json.push('\n');
        Ok(json)
    }

    /// Read a document. Fails with [`StoreError::UnsupportedExport`] when the format is not
    /// [`EXPORT_FORMAT`], and with [`StoreError::BadExport`] when the JSON does not have the
    /// documented shape.
    pub fn from_json(json: &str) -> Result<TakeExport> {
        let value: serde_json::Value = serde_json::from_str(json)
            .map_err(|error| StoreError::BadExport(format!("it is not JSON: {error}")))?;
        // Look at the format first, so a file from another version says so plainly instead of
        // failing on whichever field happens to differ.
        let format = value
            .get("format")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| StoreError::BadExport("it has no `format` field".into()))?;
        if format != EXPORT_FORMAT {
            return Err(StoreError::UnsupportedExport {
                found: format.to_string(),
                expected: EXPORT_FORMAT,
            });
        }
        serde_json::from_value(value).map_err(|error| StoreError::BadExport(error.to_string()))
    }
}

fn bad(message: impl Into<String>) -> StoreError {
    StoreError::BadExport(message.into())
}

/// Check everything about an export that the database would otherwise reject with a less helpful
/// message, or accept and then fail to give back unchanged.
fn check(export: &TakeExport) -> Result<()> {
    if export.format != EXPORT_FORMAT {
        return Err(StoreError::UnsupportedExport {
            found: export.format.clone(),
            expected: EXPORT_FORMAT,
        });
    }
    let take = &export.take;
    check_shape(
        &take.cwd,
        &take.project_root,
        take.kind,
        take.parent.is_some(),
    )
    .map_err(|error| bad(error.to_string()))?;
    // serde reads an id as any text. One that is not an id would be stored and then fail every
    // read that meets it, and a caller would go on to use it as a directory name.
    check_ids(&take.id, take.parent.as_ref()).map_err(|error| bad(error.to_string()))?;
    check_model(&take.model).map_err(|error| bad(error.to_string()))?;
    let usage = &take.totals.usage;
    for (name, value) in [
        ("take.created_ms", Some(take.created_ms)),
        ("take.updated_ms", Some(take.updated_ms)),
        (
            "take.hold.ms",
            match take.hold {
                Some(Hold::Time { ms }) => Some(ms),
                _ => None,
            },
        ),
        ("take.totals.usage.input", usage.input),
        ("take.totals.usage.output", usage.output),
        ("take.totals.usage.cache_read", usage.cache_read),
        ("take.totals.usage.cache_write", usage.cache_write),
        ("take.totals.usage.reasoning", usage.reasoning),
        (
            "take.totals.known_cost_micro_usd",
            take.totals.known_cost_micro_usd,
        ),
        (
            "take.totals.unpriced_calls",
            Some(take.totals.unpriced_calls),
        ),
    ] {
        check_fits(name, value)?;
    }
    if clean_title(take.title.as_deref()) != take.title {
        return Err(bad("the title is empty or has white space around it"));
    }
    let tags = normalize_tags(&take.tags).map_err(|error| bad(error.to_string()))?;
    if tags != take.tags {
        return Err(bad(
            "the tags are not in stored form (lowercase, sorted, no repeats)",
        ));
    }

    let mut ids = HashSet::new();
    for (index, entry) in export.messages.iter().enumerate() {
        let expected = index as u64 + 1;
        if entry.seq != expected {
            return Err(bad(format!(
                "message {expected} is numbered {}; sequence numbers must run 1, 2, 3, ...",
                entry.seq
            )));
        }
        check_message(&entry.message)
            .map_err(|error| bad(format!("message {expected}: {error}")))?;
        if !ids.insert(entry.message.id.as_str()) {
            return Err(bad(format!(
                "message id `{}` appears twice",
                entry.message.id
            )));
        }
    }
    let count = export.messages.len() as u64;
    let mut earlier: Option<&BouncePoint> = None;
    for (index, bounce) in export.bounces.iter().enumerate() {
        let expected = index as u64 + 1;
        if bounce.n != expected {
            return Err(bad(format!(
                "bounce {expected} is numbered {}; bounce numbers must run 1, 2, 3, ...",
                bounce.n
            )));
        }
        if bounce.from_seq == 0
            || bounce.from_seq > bounce.summary_seq
            || bounce.summary_seq > count
        {
            return Err(bad(format!(
                "bounce {expected} points outside the take's {count} messages"
            )));
        }
        // What `Store::bounce` guarantees for every bounce point it records: the summary is a
        // summary message, stored after the summary before it, and the cut never moves back.
        let summary = usize::try_from(bounce.summary_seq - 1)
            .ok()
            .and_then(|at| export.messages.get(at));
        if summary.is_none_or(|entry| entry.message.meta.kind != MessageKind::BounceSummary) {
            return Err(bad(format!(
                "bounce {expected} names message {} as its summary, which is not a bounce summary",
                bounce.summary_seq
            )));
        }
        if earlier.is_some_and(|earlier| {
            bounce.summary_seq <= earlier.summary_seq || bounce.from_seq < earlier.from_seq
        }) {
            return Err(bad(format!(
                "bounce {expected} does not come after the bounce before it"
            )));
        }
        earlier = Some(bounce);
        check_fits("bounces[].created_ms", Some(bounce.created_ms))?;
        check_fits("bounces[].before_tokens", bounce.before_tokens)?;
        check_fits("bounces[].after_tokens", bounce.after_tokens)?;
    }
    Ok(())
}

/// The file holds signed 64-bit integers. A larger number in a document cannot be stored, so it
/// cannot be given back unchanged either.
fn check_fits(name: &str, value: Option<u64>) -> Result<()> {
    match value {
        Some(value) if value > LARGEST_STORED => Err(bad(format!(
            "`{name}` is {value}, which is more than the database can hold"
        ))),
        _ => Ok(()),
    }
}

impl Store {
    /// A take as a `recode-take@v1` document: its fields, every message with what was indexed
    /// for it, and its bounce points, all read from one snapshot.
    pub fn export_take(&self, take: &TakeId) -> Result<TakeExport> {
        self.read(|conn| {
            let row = require_take(conn, take)?;
            let mut indexed = indexed_texts(conn, take.as_str())?;
            let messages = load_messages(conn, take.as_str())?
                .into_iter()
                .map(|StoredMessage { seq, message }| {
                    let default = message.text();
                    let index = match indexed.remove(&seq) {
                        Some(text) if text == default => IndexText::Default,
                        Some(text) => IndexText::Custom(text),
                        // Text that is empty is never indexed, so its absence says nothing.
                        None if default.trim().is_empty() => IndexText::Default,
                        None => IndexText::None,
                    };
                    ExportedMessage {
                        seq,
                        index,
                        message,
                    }
                })
                .collect();
            Ok(TakeExport {
                format: EXPORT_FORMAT.to_string(),
                generator: format!("{BIN} {VERSION}"),
                take: ExportedTake {
                    id: row.id,
                    title: row.title,
                    cwd: row.cwd,
                    project_root: row.project_root,
                    gain: row.gain,
                    model: row.model,
                    kind: row.kind,
                    parent: row.parent,
                    tags: row.tags,
                    pinned: row.pinned,
                    shelved: row.shelved,
                    hold: row.hold,
                    share: row.share,
                    created_ms: row.created_ms,
                    updated_ms: row.updated_ms,
                    totals: row.totals,
                },
                messages,
                bounces: load_bounces(conn, take.as_str())?,
            })
        })
    }

    /// [`Store::export_take`], as indented JSON text.
    pub fn export_json(&self, take: &TakeId) -> Result<String> {
        self.export_take(take)?.to_json()
    }

    /// Write an exported take into this database, all of it or none of it.
    ///
    /// Everything in the document is stored as it stands: ids, sequence numbers, timestamps,
    /// tags, pin, shelf, hold, totals, and the same search text. The take arrives `idle`. Its
    /// parent, if it names one, does not have to exist here.
    pub fn import_take(&self, export: &TakeExport, mode: ImportMode) -> Result<Take> {
        check(export)?;
        let source = &export.take;
        let take = Take {
            id: match mode {
                ImportMode::KeepId => source.id.clone(),
                ImportMode::NewId => TakeId::new(),
            },
            title: source.title.clone(),
            cwd: source.cwd.clone(),
            project_root: source.project_root.clone(),
            gain: source.gain,
            model: source.model.clone(),
            kind: source.kind,
            parent: source.parent.clone(),
            tags: source.tags.clone(),
            pinned: source.pinned,
            shelved: source.shelved,
            hold: source.hold,
            share: source.share,
            state: TakeState::Idle,
            created_ms: source.created_ms,
            updated_ms: source.updated_ms,
            message_count: export.messages.len() as u64,
            totals: source.totals,
        };
        self.write(|tx| {
            insert_take(tx, &take)?;
            for entry in &export.messages {
                insert_at(
                    tx,
                    take.id.as_str(),
                    entry.seq,
                    &entry.message,
                    &entry.index,
                )?;
            }
            for bounce in &export.bounces {
                tx.execute(
                    "INSERT INTO bounces (take_id, n, from_seq, summary_seq, created_ms, \
                       before_tokens, after_tokens) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        take.id.as_str(),
                        bounce.n,
                        bounce.from_seq,
                        bounce.summary_seq,
                        bounce.created_ms,
                        bounce.before_tokens,
                        bounce.after_tokens
                    ],
                )?;
            }
            Ok(())
        })?;
        Ok(take)
    }

    /// Parse a `recode-take@v1` document and import it. See [`Store::import_take`].
    pub fn import_json(&self, json: &str, mode: ImportMode) -> Result<Take> {
        self.import_take(&TakeExport::from_json(json)?, mode)
    }

    /// A take as a Markdown transcript for people to read: a header table, then every message in
    /// order with tool calls and results cut down to one line each. Reasoning is left out.
    pub fn export_markdown(&self, take: &TakeId) -> Result<String> {
        let export = self.export_take(take)?;
        Ok(markdown(&export))
    }
}

// -------------------------------------------------------------------------------------------
// Markdown
// -------------------------------------------------------------------------------------------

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

fn markdown(export: &TakeExport) -> String {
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

    let usage = &take.totals.usage;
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
    let unpriced = take.totals.unpriced_calls;
    rows.push((
        "Cost",
        match (
            take.totals.cost_micro_usd(),
            take.totals.known_cost_micro_usd,
        ) {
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
    fn other_formats_are_named_in_the_error() {
        let error = TakeExport::from_json(r#"{"format": "recode-take@v2"}"#).unwrap_err();
        match error {
            StoreError::UnsupportedExport { found, expected } => {
                assert_eq!(found, "recode-take@v2");
                assert_eq!(expected, EXPORT_FORMAT);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            TakeExport::from_json("not json"),
            Err(StoreError::BadExport(_))
        ));
        assert!(matches!(
            TakeExport::from_json(r#"{"take": {}}"#),
            Err(StoreError::BadExport(_))
        ));
    }
}
