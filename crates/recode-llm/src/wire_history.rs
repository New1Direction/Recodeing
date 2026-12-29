//! Reuse the encoded message array of one main conversation on one connection.
//!
//! Only the array elements are reused. Tools, effort, model, limits, instructions, cache
//! directives and headers are rebuilt from the current request. No provider state is assumed.
//!
//! # Limits
//!
//! Holds one request's messages and a slice of its serialized body until replaced or the
//! transport is dropped. Skips bodies over 8 MiB, histories over 4,096 messages, anonymous
//! requests and helpers. The typed messages can take more space than their JSON projection.
//! A miss always uses the ordinary encoder. No lock is held during encoding or I/O.

use crate::anthropic::{self, AnthropicOptions};
use crate::openai_responses_impl::{self as responses, Shape};
use bytes::Bytes;
use recode_core::{Block, Channel, LlmError, Message, ModelRequest, Role, TakeId};
use serde_json::Value;
use std::fmt;
use std::sync::{Arc, Mutex};

const MAX_BODY: usize = 8 * 1024 * 1024;
const MAX_MESSAGES: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Anthropic,
    Responses(Shape),
}

struct Prefix {
    format: Format,
    take: TakeId,
    model: String,
    messages: Vec<Message>,
    // UTF-8 JSON values separated by commas, without the surrounding brackets.
    rows: Bytes,
}

#[derive(Clone, Default)]
pub(crate) struct History(Arc<Mutex<Option<Prefix>>>);

impl fmt::Debug for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("History { .. }")
    }
}

// Value's ordinary equality ignores object key order and the sign of floating-point zero.
// Both can change bytes in a signed provider reply or in a tool argument string.
fn same_json(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|((ka, va), (kb, vb))| ka == kb && same_json(va, vb))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_json(a, b))
        }
        (Value::Number(a), Value::Number(b)) if a.is_f64() && b.is_f64() => {
            a.as_f64().map(f64::to_bits) == b.as_f64().map(f64::to_bits)
        }
        _ => left == right,
    }
}

fn same_message(left: &Message, right: &Message) -> bool {
    left == right
        && left
            .origin
            .iter()
            .zip(&right.origin)
            .all(|(a, b)| same_json(&a.wire, &b.wire))
        && left
            .blocks
            .iter()
            .zip(&right.blocks)
            .all(|(a, b)| match (a, b) {
                (Block::ToolCall { input: x, .. }, Block::ToolCall { input: y, .. })
                | (Block::Opaque { raw: x, .. }, Block::Opaque { raw: y, .. }) => same_json(x, y),
                _ => true,
            })
}

impl Prefix {
    fn matches(&self, format: Format, request: &ModelRequest) -> bool {
        let start = self.messages.len();
        if self.format != format
            || Some(&self.take) != request.take.as_ref()
            || self.model != request.model
            || request.messages.len() <= start
        {
            return false;
        }
        // Anthropic joins neighboring user and system messages across empty assistants.
        // A visible assistant is the only append boundary that cannot rewrite the last row.
        let next = &request.messages[start];
        if format == Format::Anthropic
            && (next.role != Role::Assistant || anthropic::assistant_content(next).is_empty())
        {
            return false;
        }
        self.messages
            .iter()
            .zip(&request.messages)
            .all(|(a, b)| same_message(a, b))
    }
}

impl History {
    pub(crate) fn anthropic(
        &self,
        request: &mut ModelRequest,
        options: &AnthropicOptions,
    ) -> Result<(Bytes, Vec<String>), LlmError> {
        self.encode(request, Format::Anthropic, |suffix| {
            let wire = anthropic::build_request(suffix, options);
            Ok((wire.body, wire.betas))
        })
    }

    pub(crate) fn responses(
        &self,
        request: &mut ModelRequest,
        shape: Shape,
    ) -> Result<Bytes, LlmError> {
        self.encode(request, Format::Responses(shape), |suffix| {
            Ok((responses::request_body(suffix, shape)?, ()))
        })
        .map(|(body, ())| body)
    }

    // Consumes the request's messages. The caller only needs the model after this point.
    fn encode<T>(
        &self,
        request: &mut ModelRequest,
        format: Format,
        build: impl FnOnce(&ModelRequest) -> Result<(Value, T), LlmError>,
    ) -> Result<(Bytes, T), LlmError> {
        let eligible = request.channel == Channel::Main && request.take.is_some();
        let old = if eligible {
            self.0.lock().ok().and_then(|mut slot| slot.take())
        } else {
            None
        };
        let mut prefix = Bytes::new();
        let mut messages = Vec::new();
        if let Some(old) = old.filter(|old| old.matches(format, request)) {
            prefix = old.rows;
            messages = std::mem::take(&mut request.messages);
            request.messages = messages.split_off(old.messages.len());
        }
        let (body, extra) = build(request)?;
        let key = match format {
            Format::Anthropic => "messages",
            Format::Responses(_) => "input",
        };
        let (bytes, rows) = write_body(&body, key, &prefix)?;
        if eligible
            && bytes.len() <= MAX_BODY
            && !rows.is_empty()
            && messages.len() + request.messages.len() <= MAX_MESSAGES
            && let Some(take) = request.take.clone()
            && let Ok(mut slot) = self.0.lock()
        {
            if messages.is_empty() {
                messages = std::mem::take(&mut request.messages);
            } else {
                messages.append(&mut request.messages);
            }
            *slot = Some(Prefix {
                format,
                take,
                model: request.model.clone(),
                messages,
                rows,
            });
        }
        Ok((bytes, extra))
    }
}

// Write keys in the encoder's order. Only the named top-level array receives cached bytes.
// Nothing from the model or a tool is interpolated or searched for a placeholder.
fn write_body(body: &Value, key: &str, prefix: &[u8]) -> Result<(Bytes, Bytes), LlmError> {
    let malformed = || LlmError::Routing("invalid provider request envelope".into());
    let invalid = |error| LlmError::InvalidRequest {
        status: 0,
        message: format!("the request could not be written as JSON: {error}"),
    };
    let mut out = Vec::with_capacity(prefix.len() + 32 * 1024);
    let mut rows = None;
    out.push(b'{');
    for (i, (field, value)) in body.as_object().ok_or_else(malformed)?.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        serde_json::to_writer(&mut out, field).map_err(invalid)?;
        out.push(b':');
        if field == key {
            out.push(b'[');
            let start = out.len();
            out.extend_from_slice(prefix);
            for row in value.as_array().ok_or_else(malformed)? {
                if out.len() > start {
                    out.push(b',');
                }
                serde_json::to_writer(&mut out, row).map_err(invalid)?;
            }
            rows = Some(start..out.len());
            out.push(b']');
        } else {
            serde_json::to_writer(&mut out, value).map_err(invalid)?;
        }
    }
    out.push(b'}');
    let bytes = Bytes::from(out);
    let rows = bytes.slice(rows.ok_or_else(malformed)?);
    Ok((bytes, rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::{Effect, Effort, Origin, ToolSpec};
    use serde_json::json;

    fn request() -> ModelRequest {
        let mut request = ModelRequest::simple(
            "bench",
            Channel::Main,
            "hello",
            vec![Message::user("hello\n🌲 \"messages\": [ ]")],
        );
        request.take = Some(TakeId::new());
        request
    }

    fn append(request: &mut ModelRequest, i: usize, size: usize) {
        let id = format!("c{i}");
        request
            .messages
            .push(Message::assistant(vec![Block::ToolCall {
                id: id.clone(),
                name: "read_file".into(),
                input: json!({"path": format!("s{i}")}),
            }]));
        request
            .messages
            .push(Message::tool_results(vec![Block::tool_result_text(
                id,
                "let x = \"item\"; // λ\n".repeat(size / 22),
                i % 5 == 3,
            )]));
    }

    const FORMATS: [Format; 3] = [
        Format::Anthropic,
        Format::Responses(Shape::Api),
        Format::Responses(Shape::ChatGptPlan),
    ];

    fn reference(request: &ModelRequest, format: Format) -> Vec<u8> {
        let body = match format {
            Format::Anthropic => {
                anthropic::build_request(request, &AnthropicOptions::default()).body
            }
            Format::Responses(shape) => responses::request_body(request, shape).unwrap(),
        };
        serde_json::to_vec(&body).unwrap()
    }

    fn encoded(cache: &History, mut request: ModelRequest, format: Format) -> Bytes {
        match format {
            Format::Anthropic => {
                cache
                    .anthropic(&mut request, &AnthropicOptions::default())
                    .unwrap()
                    .0
            }
            Format::Responses(shape) => cache.responses(&mut request, shape).unwrap(),
        }
    }

    fn compare(cache: &History, request: &ModelRequest, format: Format) {
        let expected = reference(request, format);
        assert_eq!(encoded(cache, request.clone(), format).as_ref(), &expected);
    }

    #[test]
    fn differential_replay_across_appends_rewrites_and_changed_request_fields() {
        for format in FORMATS {
            let cache = History::default();
            let mut req = request();
            compare(&cache, &req, format);
            for i in 0..25 {
                append(&mut req, i, 1200);
                assert!(
                    cache
                        .0
                        .lock()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .matches(format, &req)
                );
                req.system[0].text = format!("system {i}");
                req.max_output_tokens += 1;
                req.effort = (i % 2 == 1).then_some(Effort::High);
                req.tools.clear();
                if i % 3 != 0 {
                    let mut tool = ToolSpec::builtin(
                        "read_file",
                        "Read one file",
                        json!({"type":"object","x":i}),
                        Effect::ReadOnly,
                    );
                    tool.deferred = i % 3 == 1;
                    req.tools.push(tool);
                }
                compare(&cache, &req, format);
            }
            req.messages[0].blocks = vec![Block::text("edited, same id")];
            append(&mut req, 25, 98);
            assert!(
                !cache
                    .0
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .matches(format, &req)
            );
            compare(&cache, &req, format);
            req.messages.truncate(5);
            compare(&cache, &req, format);
            req.messages = vec![Message::harness("a summary"), Message::user("again")];
            compare(&cache, &req, format);
            req.take = Some(TakeId::new());
            append(&mut req, 0, 0);
            assert!(
                !cache
                    .0
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .matches(format, &req)
            );
            compare(&cache, &req, format);
            req.model = "another model".into();
            append(&mut req, 1, 42);
            assert!(
                !cache
                    .0
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .matches(format, &req)
            );
            compare(&cache, &req, format);
        }
    }

    #[test]
    fn signed_origins_and_json_key_order_are_preserved() {
        for format in FORMATS {
            let mut req = request();
            let cache = History::default();
            let family = match format {
                Format::Anthropic => "anthropic",
                Format::Responses(_) => "openai-responses",
            };
            let mut reply = Message::assistant(vec![Block::text("ok")]);
            reply.origin = Some(Origin {
                family: family.into(),
                model: req.model.clone(),
                wire: json!([{"type":"thinking","signature":"signed","data":{"a":0.0,"b":1}}]),
            });
            req.messages.push(reply);
            req.messages.push(Message::user("continue"));
            compare(&cache, &req, format);
            for data in [json!({"b":1,"a":0.0}), json!({"b":1,"a":-0.0})] {
                req.messages[1].origin.as_mut().unwrap().wire[0]["data"] = data;
                append(&mut req, 1, 86);
                assert!(
                    !cache
                        .0
                        .lock()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .matches(format, &req)
                );
                compare(&cache, &req, format);
            }
        }
    }

    #[test]
    fn anthropic_merges_across_empty_assistants_and_user_appends() {
        let cache = History::default();
        let mut req = request();
        compare(&cache, &req, Format::Anthropic);
        req.messages.push(Message::assistant(vec![Block::text("")]));
        req.messages.push(Message::harness("harness"));
        req.messages.push(Message::user("one more"));
        compare(&cache, &req, Format::Anthropic);
        req.messages.push(Message::user("again"));
        compare(&cache, &req, Format::Anthropic);
        append(&mut req, 0, 22);
        compare(&cache, &req, Format::Anthropic);
    }

    #[test]
    fn auxiliary_requests_and_invalid_or_large_inputs_do_not_install_a_prefix() {
        let cache = History::default();
        let mut req = request();
        req.channel = Channel::Bounce;
        compare(&cache, &req, Format::Anthropic);
        assert!(cache.0.lock().unwrap().is_none());
        req.channel = Channel::Main;
        req.take = None;
        compare(&cache, &req, Format::Anthropic);
        assert!(cache.0.lock().unwrap().is_none());
        req.take = Some(TakeId::new());
        req.messages = vec![Message::user("x".repeat(MAX_BODY))];
        encoded(&cache, req, Format::Anthropic);
        assert!(cache.0.lock().unwrap().is_none());
        let mut req = request();
        compare(&cache, &req, Format::Responses(Shape::Api));
        let mut bad = Message::assistant(vec![]);
        bad.origin = Some(Origin {
            family: "openai-responses".into(),
            model: req.model.clone(),
            wire: json!({}),
        });
        req.messages.push(bad);
        assert!(cache.responses(&mut req, Shape::Api).is_err());
        assert!(cache.0.lock().unwrap().is_none());
    }

    /// CPU comparison only. Clone the request in both arms as the agent does on each step.
    #[test]
    #[ignore = "timing, run with --ignored --nocapture"]
    fn compare_history_encoding() {
        use std::time::Instant;
        for format in FORMATS {
            let mut req = request();
            for i in 0..400 {
                append(&mut req, i, 6000);
            }
            let cache = History::default();
            compare(&cache, &req, format);
            let mut old = Vec::new();
            let mut new = Vec::new();
            for i in 400..430 {
                append(&mut req, i, 6000);
                let mut expected = Vec::new();
                let mut actual = Bytes::new();
                for index in 0..2 {
                    let start = Instant::now();
                    if (i + index) % 2 == 0 {
                        expected = reference(&req.clone(), format);
                        old.push(start.elapsed().as_micros());
                    } else {
                        actual = encoded(&cache, req.clone(), format);
                        new.push(start.elapsed().as_micros());
                    }
                }
                assert_eq!(&expected[..], &actual[..]);
            }
            old.sort_unstable();
            new.sort_unstable();
            let name = match format {
                Format::Anthropic => "Anthropic",
                Format::Responses(Shape::Api) => "Responses",
                Format::Responses(Shape::ChatGptPlan) => "Plan",
            };
            eprintln!(
                "{name}, clone + encode (microseconds) p50 {} -> {}, p95 {} -> {}",
                old[14], new[14], old[28], new[28]
            );
        }
    }
}
