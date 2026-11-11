//! Server-Sent Events: an incremental framer that also repairs the common ways a stream breaks.
//!
//! Every provider this crate talks to streams JSON payloads over SSE. [`SseFramer`] takes the
//! response body as byte chunks, however the network happened to split them, and gives back whole
//! events ([`SseFrame`]) with their payload already parsed. Splitting is by line, so a chunk
//! boundary inside a line, inside a `\r\n` pair or inside a UTF-8 character changes nothing.
//!
//! # Repairs
//!
//! Real streams break the SSE rules. The repair rules below come from the okto proxy, applied here
//! after lines are reassembled (okto applied them to raw TCP reads, which was its main flaw). Each
//! repair is reported as an [`SseItem::Repair`] carrying one of the `okto.diagnostics@v1` labels.
//! A repair only ever moves a frame boundary or accepts bytes that were sent; it never invents
//! content.
//!
//! | What arrived | What the framer does | Label |
//! | --- | --- | --- |
//! | A line that is JSON on its own, with no `data:` prefix | Treats it as `data: <line>` and dispatches it as its own event | `bare_json_without_data_prefix` |
//! | A bare `[DONE]` | Treats it as `data: [DONE]` | `bare_json_without_data_prefix` |
//! | A `data:` payload that is not JSON, followed by unprefixed lines that complete it | Joins the lines with `\n`, exactly as sent | `malformed_json_in_sse_frame` |
//! | A `data:` payload that is only whitespace, or a body with nothing in it | Skips it | `empty_response_body` |
//! | A missing blank line between two events, a whitespace-only line used as a separator, a final event with no blank line after it, or a line that is no SSE field at all | Fixes the boundary, or ignores the line as the SSE standard says | `protocol_anomaly` |
//!
//! A frame whose payload is still not JSON after all that is delivered with
//! [`SsePayload::Invalid`]; [`crate::http::decode_sse`] turns it into `LlmError::Stream` rather
//! than dropping it, so lost content is never silent.
//!
//! The same label is not repeated until a clean event has been seen, so a server that breaks the
//! same rule on every event produces one repair, not thousands.
//!
//! # Limits
//!
//! - Payloads are assumed to be JSON or the literal `[DONE]`. A stream of plain-text events would
//!   be reported as invalid frames.
//! - `id` is reported on the event that carried it and is not remembered for later events.
//! - A line longer than the configured maximum (64 MiB by default) ends the stream with an error.
//!   So does an event whose data lines add up to more than that, however short each line is: an
//!   event that never ends is not buffered without limit.
//! - A payload spread over many lines is parsed once, when brackets and quotes say it can be
//!   whole, not once per line.
//! - `line_ending_mismatch` from okto's label set is never emitted: `\r\n` and lone `\r` are legal
//!   SSE line endings and are handled by the framer itself.

use recode_core::LlmError;
use serde_json::Value;

/// Longest single line the framer will buffer before giving up, in bytes.
pub const DEFAULT_MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// The way a stream broke the rules. The text form is an `okto.diagnostics@v1` anomaly label.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RepairLabel {
    /// A JSON line, or `[DONE]`, arrived without its `data:` prefix.
    BareJsonWithoutDataPrefix,
    /// A payload only parsed after it was joined with the unprefixed lines that followed it.
    MalformedJsonInSseFrame,
    /// A payload, or the whole body, held nothing but whitespace.
    EmptyResponseBody,
    /// Any other departure from the SSE format that the framer could step over.
    ProtocolAnomaly,
}

impl RepairLabel {
    /// The stable label, for example `bare_json_without_data_prefix`.
    pub fn as_str(self) -> &'static str {
        match self {
            RepairLabel::BareJsonWithoutDataPrefix => "bare_json_without_data_prefix",
            RepairLabel::MalformedJsonInSseFrame => "malformed_json_in_sse_frame",
            RepairLabel::EmptyResponseBody => "empty_response_body",
            RepairLabel::ProtocolAnomaly => "protocol_anomaly",
        }
    }
}

/// The payload of one event, already parsed.
#[derive(Clone, Debug, PartialEq)]
pub enum SsePayload {
    /// The data was valid JSON.
    Json(Value),
    /// The data was the literal `[DONE]` that Chat Completions servers end a stream with.
    Done,
    /// The data was neither, even after repair.
    Invalid,
}

/// One dispatched event.
#[derive(Clone, Debug, PartialEq)]
pub struct SseFrame {
    /// The `event:` name, when the event had one.
    pub event: Option<String>,
    /// The data lines joined with `\n`.
    pub data: String,
    /// The `id:` field, when this event carried one.
    pub id: Option<String>,
    /// The `retry:` field in milliseconds, when this event carried one.
    pub retry_ms: Option<u64>,
    /// `data`, parsed.
    pub payload: SsePayload,
}

/// What the framer hands back.
#[derive(Clone, Debug, PartialEq)]
pub enum SseItem {
    /// A whole event.
    Frame(SseFrame),
    /// The stream broke a rule here and the framer carried on.
    Repair(RepairLabel),
}

#[derive(Debug)]
struct DataLine {
    text: String,
    /// The line had no `data:` prefix and is only held in case it completes the payload.
    stray: bool,
}

/// What is known about the payload under construction without parsing it again.
///
/// Every held line is scanned once, as it arrives, for brackets and string quotes. A payload can
/// only be whole JSON when the scan ends outside every bracket and outside a string, so the full
/// parse is skipped until then. Without this a payload spread over `n` lines is parsed `n` times.
#[derive(Clone, Copy, Debug, Default)]
struct Scan {
    /// Open brackets minus closed ones, outside strings.
    depth: i64,
    in_string: bool,
    escaped: bool,
    /// Whether the payload is complete, when that has been worked out for the lines held now.
    complete: Option<bool>,
    /// The payload failed to parse at a point where it was outside every bracket and string.
    /// Nothing that follows can make it valid: JSON allows only white space after a whole value,
    /// and a number or a literal cannot continue across a line break.
    dead: bool,
}

impl Scan {
    fn feed(&mut self, text: &str) {
        self.complete = None;
        for byte in text.bytes() {
            if self.in_string {
                if self.escaped {
                    self.escaped = false;
                } else if byte == b'\\' {
                    self.escaped = true;
                } else if byte == b'"' {
                    self.in_string = false;
                }
            } else {
                match byte {
                    b'"' => self.in_string = true,
                    b'{' | b'[' => self.depth += 1,
                    b'}' | b']' => self.depth -= 1,
                    _ => {}
                }
            }
        }
    }

    /// Whether a full parse could succeed at all.
    fn may_be_complete(&self) -> bool {
        !self.dead && self.depth == 0 && !self.in_string
    }
}

/// Turns byte chunks into events. See the module documentation for the rules.
#[derive(Debug)]
pub struct SseFramer {
    line: Vec<u8>,
    skip_lf: bool,
    first_line: bool,
    max_line: usize,
    event: Option<String>,
    lines: Vec<DataLine>,
    /// Bytes held in `lines`, counting one for each line break between them.
    pending_bytes: usize,
    scan: Scan,
    id: Option<String>,
    retry: Option<u64>,
    last_repair: Option<RepairLabel>,
    saw_content: bool,
    frames: u64,
    finished: bool,
}

impl Default for SseFramer {
    fn default() -> Self {
        Self::new()
    }
}

impl SseFramer {
    /// A framer with the default line limit.
    pub fn new() -> Self {
        Self::with_max_line(DEFAULT_MAX_LINE_BYTES)
    }

    /// A framer that gives up on any single line longer than `max_line` bytes, and on any single
    /// event whose data lines add up to more than that.
    pub fn with_max_line(max_line: usize) -> Self {
        Self {
            line: Vec::new(),
            skip_lf: false,
            first_line: true,
            max_line,
            event: None,
            lines: Vec::new(),
            pending_bytes: 0,
            scan: Scan::default(),
            id: None,
            retry: None,
            last_repair: None,
            saw_content: false,
            frames: 0,
            finished: false,
        }
    }

    /// Feed the next chunk of the body. Returns every event and repair it completed, in order.
    /// Fails only when a line, or the data of one event, outgrows the limit.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseItem>, LlmError> {
        let mut out = Vec::new();
        let mut rest = chunk;
        while !rest.is_empty() {
            if self.skip_lf {
                self.skip_lf = false;
                if rest[0] == b'\n' {
                    rest = &rest[1..];
                    continue;
                }
            }
            match rest.iter().position(|b| *b == b'\n' || *b == b'\r') {
                Some(end) => {
                    self.line.extend_from_slice(&rest[..end]);
                    self.skip_lf = rest[end] == b'\r';
                    rest = &rest[end + 1..];
                    self.check_line_length()?;
                    let line = std::mem::take(&mut self.line);
                    self.on_line(&line, &mut out);
                    self.check_event_length()?;
                }
                None => {
                    self.line.extend_from_slice(rest);
                    rest = &[];
                    self.check_line_length()?;
                }
            }
        }
        Ok(out)
    }

    /// The body has ended. Flushes what can be flushed: a last event that is whole but was not
    /// followed by a blank line is delivered (with a `protocol_anomaly` repair); a last event that
    /// was cut short is dropped, so the caller sees a stream that ended early rather than a
    /// malformed one. Calling it again returns nothing.
    pub fn finish(&mut self) -> Vec<SseItem> {
        let mut out = Vec::new();
        if self.finished {
            return out;
        }
        self.finished = true;
        if !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            self.on_line(&line, &mut out);
        }
        if !self.lines.is_empty() {
            if self.pending_complete() {
                self.repair(RepairLabel::ProtocolAnomaly, &mut out);
                self.dispatch(false, &mut out);
            } else {
                self.drop_pending();
            }
        }
        if self.frames == 0 && !self.saw_content {
            out.push(SseItem::Repair(RepairLabel::EmptyResponseBody));
        }
        out
    }

    fn check_line_length(&self) -> Result<(), LlmError> {
        if self.line.len() > self.max_line {
            return Err(LlmError::Stream {
                message: format!(
                    "a single line of the event stream is longer than {} bytes",
                    self.max_line
                ),
            });
        }
        Ok(())
    }

    fn check_event_length(&self) -> Result<(), LlmError> {
        if self.pending_bytes > self.max_line {
            return Err(LlmError::Stream {
                message: format!(
                    "a single event of the event stream is longer than {} bytes",
                    self.max_line
                ),
            });
        }
        Ok(())
    }

    /// Add a line to the payload under construction.
    fn hold(&mut self, text: String, stray: bool) {
        if !self.lines.is_empty() {
            self.pending_bytes = self.pending_bytes.saturating_add(1);
            self.scan.feed("\n");
        }
        self.pending_bytes = self.pending_bytes.saturating_add(text.len());
        self.scan.feed(&text);
        self.lines.push(DataLine { text, stray });
    }

    /// Forget the payload under construction.
    fn drop_pending(&mut self) -> Vec<DataLine> {
        self.pending_bytes = 0;
        self.scan = Scan::default();
        std::mem::take(&mut self.lines)
    }

    /// Whether the lines held so far are a whole payload: JSON, or `[DONE]`. The answer is the
    /// same as parsing them every time, without doing so.
    fn pending_complete(&mut self) -> bool {
        if let Some(known) = self.scan.complete {
            return known;
        }
        let known = if self.scan.may_be_complete() {
            let joined = self.joined();
            let complete = is_complete(&joined);
            if !complete && !joined.trim().is_empty() {
                self.scan.dead = true;
            }
            complete
        } else {
            false
        };
        self.scan.complete = Some(known);
        known
    }

    fn on_line(&mut self, raw: &[u8], out: &mut Vec<SseItem>) {
        let raw = if self.first_line {
            self.first_line = false;
            raw.strip_prefix(BOM).unwrap_or(raw)
        } else {
            raw
        };
        let text = String::from_utf8_lossy(raw);
        let line: &str = &text;
        if line.is_empty() {
            self.dispatch(true, out);
            return;
        }
        if !line.trim().is_empty() {
            self.saw_content = true;
        }
        if line.starts_with(':') {
            return;
        }
        let (name, value) = match line.split_once(':') {
            Some((name, value)) => (name, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        match name {
            "data" => self.on_data(value, out),
            "event" => self.on_event(value, out),
            "id" => {
                if !value.contains('\0') {
                    self.id = Some(value.to_string());
                }
            }
            "retry" => {
                if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
                    self.retry = value.parse().ok();
                }
            }
            _ => self.on_stray(line, out),
        }
    }

    fn on_data(&mut self, value: &str, out: &mut Vec<SseItem>) {
        // A second payload straight after a whole one, with no blank line between them. Only a
        // boundary repair when the two do not also form one valid payload together.
        if !self.lines.is_empty()
            && self.pending_complete()
            && !is_json(&format!("{}\n{value}", self.joined()))
        {
            self.repair(RepairLabel::ProtocolAnomaly, out);
            self.dispatch(false, out);
        }
        self.hold(value.to_string(), false);
    }

    fn on_event(&mut self, value: &str, out: &mut Vec<SseItem>) {
        // `event:` after `data:` is legal within one event. A second `event:` once the first
        // event already has a whole payload means the blank line between them went missing.
        if self.event.is_some() && !self.lines.is_empty() && self.pending_complete() {
            self.repair(RepairLabel::ProtocolAnomaly, out);
            self.dispatch(false, out);
        }
        self.event = Some(value.to_string());
    }

    /// A line that is not a comment and not one of the four SSE fields.
    fn on_stray(&mut self, line: &str, out: &mut Vec<SseItem>) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            // Whitespace where a blank line was meant.
            if !self.lines.is_empty() {
                self.repair(RepairLabel::ProtocolAnomaly, out);
                self.dispatch(false, out);
            }
            return;
        }
        let pending_complete = if self.lines.is_empty() {
            None
        } else {
            Some(self.pending_complete())
        };
        if pending_complete == Some(false) {
            // The payload so far does not parse. This line may be the rest of it.
            self.hold(line.to_string(), true);
            return;
        }
        let json_like = trimmed.starts_with('{') || trimmed.starts_with('[');
        if !json_like {
            self.repair(RepairLabel::ProtocolAnomaly, out);
            return;
        }
        if pending_complete == Some(true) {
            self.dispatch(false, out);
        }
        if is_complete(trimmed) {
            self.repair(RepairLabel::BareJsonWithoutDataPrefix, out);
            self.hold(trimmed.to_string(), false);
            self.dispatch(false, out);
        } else {
            // Looks like the start of a payload that continues on the next lines.
            self.hold(line.to_string(), true);
        }
    }

    fn joined(&self) -> String {
        join(self.lines.iter())
    }

    fn repair(&mut self, label: RepairLabel, out: &mut Vec<SseItem>) {
        if self.last_repair != Some(label) {
            self.last_repair = Some(label);
            out.push(SseItem::Repair(label));
        }
    }

    /// End the event under construction. `clean` says a real blank line ended it.
    fn dispatch(&mut self, clean: bool, out: &mut Vec<SseItem>) {
        let event = self.event.take();
        let id = self.id.take();
        let retry_ms = self.retry.take();
        let lines = self.drop_pending();
        if lines.is_empty() {
            // No data: per the SSE standard nothing is dispatched and the event name is dropped.
            return;
        }
        let has_stray = lines.iter().any(|line| line.stray);
        let all = join(lines.iter());
        let (data, payload) = if !has_stray {
            let payload = classify(&all);
            (all, payload)
        } else {
            match classify(&all) {
                SsePayload::Invalid => {
                    let proper = join(lines.iter().filter(|line| !line.stray));
                    let has_proper = lines.iter().any(|line| !line.stray);
                    match classify(&proper) {
                        payload @ (SsePayload::Json(_) | SsePayload::Done) if has_proper => {
                            // The unprefixed lines were noise between real data lines.
                            self.repair(RepairLabel::ProtocolAnomaly, out);
                            (proper, payload)
                        }
                        _ => (all, SsePayload::Invalid),
                    }
                }
                payload => {
                    let label = if lines.iter().all(|line| line.stray) {
                        RepairLabel::BareJsonWithoutDataPrefix
                    } else {
                        RepairLabel::MalformedJsonInSseFrame
                    };
                    self.repair(label, out);
                    (all, payload)
                }
            }
        };
        if data.trim().is_empty() {
            self.repair(RepairLabel::EmptyResponseBody, out);
            return;
        }
        if clean && !has_stray {
            self.last_repair = None;
        }
        self.frames += 1;
        out.push(SseItem::Frame(SseFrame {
            event,
            data,
            id,
            retry_ms,
            payload,
        }));
    }
}

fn join<'a>(lines: impl Iterator<Item = &'a DataLine>) -> String {
    let mut out = String::new();
    for (index, line) in lines.enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(&line.text);
    }
    out
}

fn classify(data: &str) -> SsePayload {
    if data.trim() == "[DONE]" {
        return SsePayload::Done;
    }
    match serde_json::from_str::<Value>(data) {
        Ok(value) => SsePayload::Json(value),
        Err(_) => SsePayload::Invalid,
    }
}

fn is_json(data: &str) -> bool {
    serde_json::from_str::<serde::de::IgnoredAny>(data).is_ok()
}

fn is_complete(data: &str) -> bool {
    data.trim() == "[DONE]" || is_json(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(chunks: &[&[u8]]) -> Vec<SseItem> {
        let mut framer = SseFramer::new();
        let mut items = Vec::new();
        for chunk in chunks {
            items.extend(framer.push(chunk).unwrap());
        }
        items.extend(framer.finish());
        items
    }

    fn frames(items: &[SseItem]) -> Vec<&SseFrame> {
        items
            .iter()
            .filter_map(|item| match item {
                SseItem::Frame(frame) => Some(frame),
                SseItem::Repair(_) => None,
            })
            .collect()
    }

    fn repairs(items: &[SseItem]) -> Vec<RepairLabel> {
        items
            .iter()
            .filter_map(|item| match item {
                SseItem::Repair(label) => Some(*label),
                SseItem::Frame(_) => None,
            })
            .collect()
    }

    /// A stream that uses every feature: named events, comments, `id` and `retry`, multi-line
    /// data, `\r\n`, a lone `\r`, multi-byte characters and a `[DONE]` terminator.
    fn fixture() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"\xEF\xBB\xBF: opening comment\n");
        bytes.extend_from_slice(
            b"event: message_start\ndata: {\"type\":\"message_start\",\"n\":1}\n\n",
        );
        bytes.extend_from_slice(b"event: delta\r\ndata: {\"text\":\"caf\xC3\xA9 \xE2\x9C\x93 \xF0\x9F\x8E\xB8\"}\r\n\r\n");
        bytes.extend_from_slice(b"id: 42\rretry: 1500\rdata: {\"lone\":\"cr\"}\r\r");
        bytes.extend_from_slice(b"data: {\ndata:   \"multi\": [1,\ndata:   2]\ndata: }\n\n");
        bytes.extend_from_slice(b":keepalive\n\n");
        bytes.extend_from_slice(b"event: ping\n\n");
        bytes.extend_from_slice(b"data:{\"no_space\":true}\n\n");
        bytes.extend_from_slice(b"data: [DONE]\n\n");
        bytes
    }

    #[test]
    fn fixture_parses_as_expected() {
        let bytes = fixture();
        let items = run(&[&bytes]);
        assert_eq!(repairs(&items), Vec::<RepairLabel>::new());
        let frames = frames(&items);
        assert_eq!(frames.len(), 6);
        assert_eq!(frames[0].event.as_deref(), Some("message_start"));
        assert_eq!(
            frames[0].payload,
            SsePayload::Json(json!({"type": "message_start", "n": 1}))
        );
        assert_eq!(
            frames[1].payload,
            SsePayload::Json(json!({"text": "café ✓ 🎸"}))
        );
        assert_eq!(frames[2].id.as_deref(), Some("42"));
        assert_eq!(frames[2].retry_ms, Some(1500));
        assert_eq!(frames[2].payload, SsePayload::Json(json!({"lone": "cr"})));
        assert_eq!(frames[3].data, "{\n  \"multi\": [1,\n  2]\n}");
        assert_eq!(
            frames[3].payload,
            SsePayload::Json(json!({"multi": [1, 2]}))
        );
        assert_eq!(
            frames[4].payload,
            SsePayload::Json(json!({"no_space": true}))
        );
        assert_eq!(frames[5].payload, SsePayload::Done);
        assert_eq!(frames[5].event, None);
    }

    #[test]
    fn every_split_point_gives_identical_events() {
        let bytes = fixture();
        let whole = run(&[&bytes]);
        for split in 0..=bytes.len() {
            let (head, tail) = bytes.split_at(split);
            assert_eq!(run(&[head, tail]), whole, "split at byte {split}");
        }
    }

    #[test]
    fn one_byte_at_a_time_gives_identical_events() {
        let bytes = fixture();
        let whole = run(&[&bytes]);
        let singles: Vec<&[u8]> = bytes.chunks(1).collect();
        assert_eq!(run(&singles), whole);
        let triples: Vec<&[u8]> = bytes.chunks(3).collect();
        assert_eq!(run(&triples), whole);
    }

    #[test]
    fn every_split_point_of_a_broken_stream_gives_identical_events() {
        let bytes: &[u8] = b"{\"bare\":1}\ndata: {\"a\":\n1}\n\nevent: x\ndata: {\"b\":2}\nevent: y\ndata: {\"c\":3}\n \njunk line\n[DONE]\ndata: {\"tail\":true}";
        let whole = run(&[bytes]);
        assert_eq!(frames(&whole).len(), 6);
        for split in 0..=bytes.len() {
            let (head, tail) = bytes.split_at(split);
            assert_eq!(run(&[head, tail]), whole, "split at byte {split}");
        }
    }

    #[test]
    fn bare_json_line_is_treated_as_data() {
        let items = run(&[b"{\"type\":\"ping\"}\n\ndata: {\"ok\":true}\n\n"]);
        assert_eq!(
            repairs(&items),
            vec![RepairLabel::BareJsonWithoutDataPrefix]
        );
        let frames = frames(&items);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].payload, SsePayload::Json(json!({"type": "ping"})));
        assert_eq!(frames[1].payload, SsePayload::Json(json!({"ok": true})));
    }

    #[test]
    fn bare_json_keeps_the_event_name_that_came_before_it() {
        let items = run(&[b"event: content_block_stop\n{\"index\":0}\n\n"]);
        let frames = frames(&items);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].event.as_deref(), Some("content_block_stop"));
        assert_eq!(
            repairs(&items),
            vec![RepairLabel::BareJsonWithoutDataPrefix]
        );
    }

    #[test]
    fn newline_delimited_json_becomes_one_frame_per_line_with_one_repair() {
        let items = run(&[b"{\"n\":1}\n{\"n\":2}\n{\"n\":3}\n"]);
        assert_eq!(frames(&items).len(), 3);
        assert_eq!(
            repairs(&items),
            vec![RepairLabel::BareJsonWithoutDataPrefix]
        );
    }

    #[test]
    fn bare_done_is_treated_as_data() {
        let items = run(&[b"data: {\"x\":1}\n\n[DONE]\n\n"]);
        assert_eq!(
            repairs(&items),
            vec![RepairLabel::BareJsonWithoutDataPrefix]
        );
        let frames = frames(&items);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].payload, SsePayload::Done);
        assert_eq!(frames[1].data, "[DONE]");
    }

    #[test]
    fn payload_that_only_parses_when_joined_with_following_lines() {
        let items = run(&[b"data: {\"items\": [\n{\"x\":1},\n{\"x\":2}\n]}\n\n"]);
        assert_eq!(repairs(&items), vec![RepairLabel::MalformedJsonInSseFrame]);
        let frames = frames(&items);
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].payload,
            SsePayload::Json(json!({"items": [{"x": 1}, {"x": 2}]}))
        );
        assert_eq!(frames[0].data, "{\"items\": [\n{\"x\":1},\n{\"x\":2}\n]}");
    }

    #[test]
    fn payload_that_never_parses_is_delivered_as_invalid_not_dropped() {
        let items = run(&[b"data: {\"text\": \"hel\nlo\"}\n\ndata: {\"ok\":1}\n\n"]);
        let frames = frames(&items);
        assert_eq!(frames.len(), 2);
        // A raw newline inside a JSON string cannot be joined without guessing what was meant.
        assert_eq!(frames[0].payload, SsePayload::Invalid);
        assert_eq!(frames[1].payload, SsePayload::Json(json!({"ok": 1})));
        assert_eq!(repairs(&items), Vec::<RepairLabel>::new());
    }

    #[test]
    fn plain_text_payload_is_invalid() {
        let items = run(&[b"data: hello there\n\n"]);
        assert_eq!(frames(&items)[0].payload, SsePayload::Invalid);
    }

    #[test]
    fn whitespace_only_payload_is_skipped_with_a_label() {
        let items = run(&[b"data:   \n\ndata: {\"ok\":1}\n\n"]);
        assert_eq!(repairs(&items), vec![RepairLabel::EmptyResponseBody]);
        assert_eq!(frames(&items).len(), 1);
    }

    #[test]
    fn empty_and_whitespace_only_bodies_are_labelled() {
        assert_eq!(
            run(&[b""]),
            vec![SseItem::Repair(RepairLabel::EmptyResponseBody)]
        );
        assert_eq!(
            run(&[b"  \n\n \r\n\t\n"]),
            vec![SseItem::Repair(RepairLabel::EmptyResponseBody)]
        );
        // Comments only is a quiet stream, not an empty one.
        assert_eq!(run(&[b": ping\n\n"]), Vec::<SseItem>::new());
    }

    #[test]
    fn unknown_lines_are_ignored_and_labelled_once() {
        let items =
            run(&[b"<html>\n<body>oops</body>\nfoo: bar\n\ndata: {\"ok\":1}\n\nnoise again\n\n"]);
        assert_eq!(frames(&items).len(), 1);
        // One label for the first run of noise; a clean frame resets it, so the second run is
        // reported too.
        assert_eq!(
            repairs(&items),
            vec![RepairLabel::ProtocolAnomaly, RepairLabel::ProtocolAnomaly]
        );
    }

    #[test]
    fn missing_blank_line_between_events_is_repaired() {
        let items =
            run(&[b"event: a\ndata: {\"n\":1}\nevent: b\ndata: {\"n\":2}\ndata: {\"n\":3}\n\n"]);
        let frames = frames(&items);
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].event.as_deref(), Some("a"));
        assert_eq!(frames[1].event.as_deref(), Some("b"));
        assert_eq!(frames[2].event, None);
        assert_eq!(frames[2].payload, SsePayload::Json(json!({"n": 3})));
        assert_eq!(repairs(&items), vec![RepairLabel::ProtocolAnomaly]);
    }

    #[test]
    fn event_name_after_data_is_legal_and_not_a_repair() {
        let items = run(&[b"data: {\"n\":1}\nevent: late\n\n"]);
        let frames = frames(&items);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].event.as_deref(), Some("late"));
        assert_eq!(repairs(&items), Vec::<RepairLabel>::new());
    }

    #[test]
    fn whitespace_only_separator_line_ends_the_event() {
        let items = run(&[b"data: {\"n\":1}\n \ndata: {\"n\":2}\n\n"]);
        assert_eq!(frames(&items).len(), 2);
        assert_eq!(repairs(&items), vec![RepairLabel::ProtocolAnomaly]);
    }

    #[test]
    fn noise_between_data_lines_is_ignored() {
        let items = run(&[b"data: {\"a\":\nnoise\ndata: 1}\n\n"]);
        let frames = frames(&items);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].payload, SsePayload::Json(json!({"a": 1})));
        assert_eq!(repairs(&items), vec![RepairLabel::ProtocolAnomaly]);
    }

    #[test]
    fn final_event_without_blank_line_is_delivered_when_whole() {
        let items = run(&[b"data: {\"n\":1}\n\ndata: {\"last\":true}"]);
        let frames = frames(&items);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].payload, SsePayload::Json(json!({"last": true})));
        assert_eq!(repairs(&items), vec![RepairLabel::ProtocolAnomaly]);
    }

    #[test]
    fn final_event_cut_short_is_dropped() {
        let items = run(&[b"data: {\"n\":1}\n\ndata: {\"last\":tr"]);
        assert_eq!(frames(&items).len(), 1);
        assert_eq!(repairs(&items), Vec::<RepairLabel>::new());
    }

    #[test]
    fn event_without_data_is_not_dispatched() {
        let items = run(&[b"event: ping\n\nid: 7\n\ndata: {\"n\":1}\n\n"]);
        let frames = frames(&items);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].event, None);
        assert_eq!(frames[0].id, None);
    }

    #[test]
    fn invalid_utf8_does_not_stop_the_framer() {
        let items = run(&[b"data: {\"ok\":1}\n\n\xFF\xFE\n\ndata: {\"ok\":2}\n\n"]);
        assert_eq!(frames(&items).len(), 2);
        assert_eq!(repairs(&items), vec![RepairLabel::ProtocolAnomaly]);
    }

    #[test]
    fn overlong_line_is_an_error() {
        let mut framer = SseFramer::with_max_line(16);
        assert!(framer.push(b"data: 123456").unwrap().is_empty());
        let error = framer.push(b"7890123456").unwrap_err();
        assert!(matches!(error, LlmError::Stream { .. }), "{error:?}");
    }

    #[test]
    fn an_event_that_never_ends_is_an_error_not_unbounded_memory() {
        // Every line is short, so the line limit never trips; the event as a whole must.
        for line in [&b"data: 1,\n"[..], &b"1,\n"[..]] {
            let mut framer = SseFramer::with_max_line(256);
            framer.push(b"data: [\n").unwrap();
            let mut failed = None;
            for _ in 0..2_000 {
                if let Err(error) = framer.push(line) {
                    failed = Some(error);
                    break;
                }
            }
            assert!(
                matches!(failed, Some(LlmError::Stream { .. })),
                "an event of 2,000 lines was buffered under a 256-byte limit: {failed:?}"
            );
        }
        // An event that ends in time is not affected by what came before it.
        let mut framer = SseFramer::with_max_line(64);
        for _ in 0..100 {
            let items = framer.push(b"data: {\"n\": 123456789}\n\n").unwrap();
            assert_eq!(items.len(), 1);
        }
    }

    /// A pretty-printed JSON array, one element per line, with no `data:` prefixes. Gemini
    /// answers like this when `alt=sse` is left out of the URL.
    fn pretty_printed(elements: usize) -> String {
        let mut body = String::from("[\n");
        for n in 0..elements {
            body.push_str(&format!("  {{\"n\": {n}, \"text\": \"line {n}\"}},\n"));
        }
        body.push_str("  {\"n\": -1}\n]\n\n");
        body
    }

    #[test]
    fn a_payload_spread_over_many_lines_is_not_parsed_again_for_every_line() {
        let body = pretty_printed(8_000);
        let started = std::time::Instant::now();
        let items = run(&[body.as_bytes()]);
        let elapsed = started.elapsed();
        let frames = frames(&items);
        assert_eq!(frames.len(), 1);
        match &frames[0].payload {
            SsePayload::Json(Value::Array(elements)) => assert_eq!(elements.len(), 8_001),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            repairs(&items),
            vec![RepairLabel::BareJsonWithoutDataPrefix]
        );
        // Linear work takes milliseconds. Parsing the whole payload again for each of its 8,000
        // lines takes many seconds.
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "framing took {elapsed:?}"
        );
    }

    #[test]
    fn every_split_point_of_a_pretty_printed_body_gives_identical_events() {
        let mut bytes = pretty_printed(3).into_bytes();
        // Then a data payload spread over lines with brackets and quotes inside strings, a
        // payload that can never parse, and a normal event.
        bytes.extend_from_slice(
            b"data: {\"a\": \"]}\\\" [{\",\ndata:  \"b\": [1,\ndata: 2]}\n\ndata: nul\nl\n\ndata: {\"ok\":true}\n\n",
        );
        let whole = run(&[&bytes]);
        let frames = frames(&whole);
        assert_eq!(frames.len(), 4);
        assert_eq!(
            frames[1].payload,
            SsePayload::Json(json!({"a": "]}\" [{", "b": [1, 2]}))
        );
        assert_eq!(frames[2].payload, SsePayload::Invalid);
        assert_eq!(frames[3].payload, SsePayload::Json(json!({"ok": true})));
        for split in 0..=bytes.len() {
            let (head, tail) = bytes.split_at(split);
            assert_eq!(run(&[head, tail]), whole, "split at byte {split}");
        }
    }

    #[test]
    fn finish_is_idempotent() {
        let mut framer = SseFramer::new();
        framer.push(b"data: {\"n\":1}").unwrap();
        assert_eq!(framer.finish().len(), 2);
        assert!(framer.finish().is_empty());
    }

    #[test]
    fn labels_are_the_okto_strings() {
        assert_eq!(
            RepairLabel::BareJsonWithoutDataPrefix.as_str(),
            "bare_json_without_data_prefix"
        );
        assert_eq!(
            RepairLabel::MalformedJsonInSseFrame.as_str(),
            "malformed_json_in_sse_frame"
        );
        assert_eq!(
            RepairLabel::EmptyResponseBody.as_str(),
            "empty_response_body"
        );
        assert_eq!(RepairLabel::ProtocolAnomaly.as_str(), "protocol_anomaly");
    }
}
