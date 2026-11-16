//! The messages a driver writes to the agent: one JSON object per line.
//!
//! [`Decoder`] turns input lines into [`AgentCommand`]s. It never panics on bad input: every
//! problem is a [`LineError`] that names the 1-based line number, and the next line can still be
//! decoded.
//!
//! [`InMessage`] is the typed form of a line. A client uses it the other way round, to write the
//! lines the agent reads.

use crate::error::{LineError, QUOTE_MAX, quoted};
use crate::message::json_kind;
use recode_core::{AgentCommand, Answer, Block, Delivery, ImageSource};
use serde::Deserialize;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fmt;

/// Every `type` this build accepts as input.
pub const IN_TYPES: [&str; 7] = [
    "user",
    "cut",
    "answer",
    "unsend",
    "bounce",
    "shutdown",
    "shutdown_after_turn",
];

/// One line of input.
#[derive(Clone, Debug, PartialEq)]
pub enum InMessage {
    /// A user message.
    User {
        content: Vec<InBlock>,
        /// `None` leaves the choice to the agent's default for input lines, which is line-up.
        delivery: Option<Delivery>,
    },
    /// Cut: stop the current turn now.
    Cut,
    /// Answer a question the agent asked with a `system`/`ask` line.
    Answer {
        /// The `id` of the `ask` line.
        id: String,
        /// The option chosen or the text typed. `None` dismisses the question without answering.
        value: Option<String>,
    },
    /// Take back a message that has not been delivered yet. `index` counts from 0, oldest first.
    Unsend { index: u32 },
    /// Bounce now instead of waiting for the threshold.
    Bounce,
    /// Stop after the current step and close the take.
    Shutdown,
    /// Finish the current turn, discard queued user messages, then close the session.
    ShutdownAfterTurn,
}

/// One block of a user message.
#[derive(Clone, Debug, PartialEq)]
pub enum InBlock {
    /// Plain text.
    Text { text: String },
    /// An image, as base64 or as a URL.
    Image { source: ImageSource },
    /// A PDF or other document. `data` is standard base64.
    Document {
        media_type: String,
        data: String,
        name: Option<String>,
    },
}

impl InBlock {
    fn into_block(self) -> Block {
        match self {
            InBlock::Text { text } => Block::Text { text },
            InBlock::Image { source } => Block::Image { source },
            InBlock::Document {
                media_type,
                data,
                name,
            } => Block::Document {
                media_type,
                data,
                name,
            },
        }
    }

    fn to_value(&self) -> Value {
        match self {
            InBlock::Text { text } => json!({"type": "text", "text": text}),
            InBlock::Image { source } => {
                let source = match source {
                    ImageSource::Base64 { media_type, data } => {
                        json!({"type": "base64", "media_type": media_type, "data": data})
                    }
                    ImageSource::Url { url } => json!({"type": "url", "url": url}),
                };
                json!({"type": "image", "source": source})
            }
            InBlock::Document {
                media_type,
                data,
                name,
            } => {
                let mut block = Map::new();
                block.insert("type".into(), "document".into());
                block.insert(
                    "source".into(),
                    json!({"type": "base64", "media_type": media_type, "data": data}),
                );
                if let Some(name) = name {
                    block.insert("name".into(), name.clone().into());
                }
                Value::Object(block)
            }
        }
    }
}

impl InMessage {
    /// A user message with one text block and no delivery choice.
    pub fn text(text: impl Into<String>) -> Self {
        InMessage::User {
            content: vec![InBlock::Text { text: text.into() }],
            delivery: None,
        }
    }

    /// The value of the `type` field.
    pub fn type_name(&self) -> &'static str {
        match self {
            InMessage::User { .. } => "user",
            InMessage::Cut => "cut",
            InMessage::Answer { .. } => "answer",
            InMessage::Unsend { .. } => "unsend",
            InMessage::Bounce => "bounce",
            InMessage::Shutdown => "shutdown",
            InMessage::ShutdownAfterTurn => "shutdown_after_turn",
        }
    }

    /// The JSON object for this message. Write it on one line with [`crate::in_line`].
    pub fn to_value(&self) -> Value {
        match self {
            InMessage::User { content, delivery } => {
                let blocks: Vec<Value> = content.iter().map(InBlock::to_value).collect();
                let mut line = Map::new();
                line.insert("type".into(), "user".into());
                line.insert("message".into(), json!({"role": "user", "content": blocks}));
                if let Some(delivery) = delivery {
                    line.insert("delivery".into(), delivery_name(*delivery).into());
                }
                Value::Object(line)
            }
            InMessage::Cut => json!({"type": "cut"}),
            InMessage::Answer {
                id,
                value: Some(value),
            } => json!({"type": "answer", "id": id, "value": value}),
            InMessage::Answer { id, value: None } => {
                json!({"type": "answer", "id": id, "dismissed": true})
            }
            InMessage::Unsend { index } => json!({"type": "unsend", "index": index}),
            InMessage::Bounce => json!({"type": "bounce"}),
            InMessage::Shutdown => json!({"type": "shutdown"}),
            InMessage::ShutdownAfterTurn => json!({"type": "shutdown_after_turn"}),
        }
    }

    /// The command this message asks for. `default_delivery` is used for a user message that
    /// made no choice.
    pub fn into_command(self, default_delivery: Delivery) -> AgentCommand {
        match self {
            InMessage::User { content, delivery } => AgentCommand::Send {
                blocks: content.into_iter().map(InBlock::into_block).collect(),
                delivery: delivery.unwrap_or(default_delivery),
            },
            InMessage::Cut => AgentCommand::Cut,
            InMessage::Answer { id, value } => AgentCommand::Answer {
                id,
                answer: match value {
                    Some(value) => Answer::Chose { value },
                    None => Answer::Dismissed,
                },
            },
            InMessage::Unsend { index } => AgentCommand::Unsend { index },
            InMessage::Bounce => AgentCommand::Bounce,
            InMessage::Shutdown => AgentCommand::Shutdown,
            InMessage::ShutdownAfterTurn => AgentCommand::ShutdownAfterTurn,
        }
    }

    /// The input message that asks for `command`. The delivery choice is always written out, so
    /// the result does not depend on the reader's default.
    ///
    /// Fails with [`LineError::Unsendable`] for a user message holding anything but text, images
    /// and documents, and for an answer of `unavailable`, which only the agent itself can give.
    pub fn from_command(command: &AgentCommand) -> Result<InMessage, LineError> {
        match command {
            AgentCommand::Send { blocks, delivery } => {
                let mut content = Vec::with_capacity(blocks.len());
                for block in blocks {
                    content.push(match block {
                        Block::Text { text } => InBlock::Text { text: text.clone() },
                        Block::Image { source } => InBlock::Image {
                            source: source.clone(),
                        },
                        Block::Document {
                            media_type,
                            data,
                            name,
                        } => InBlock::Document {
                            media_type: media_type.clone(),
                            data: data.clone(),
                            name: name.clone(),
                        },
                        Block::Thinking { .. }
                        | Block::ToolCall { .. }
                        | Block::ToolResult { .. }
                        | Block::Opaque { .. } => {
                            return Err(LineError::Unsendable {
                                reason: "a user message may only hold text, images and documents"
                                    .into(),
                            });
                        }
                    });
                }
                Ok(InMessage::User {
                    content,
                    delivery: Some(*delivery),
                })
            }
            AgentCommand::Unsend { index } => Ok(InMessage::Unsend { index: *index }),
            AgentCommand::Cut => Ok(InMessage::Cut),
            AgentCommand::Answer { id, answer } => match answer {
                Answer::Chose { value } => Ok(InMessage::Answer {
                    id: id.clone(),
                    value: Some(value.clone()),
                }),
                Answer::Dismissed => Ok(InMessage::Answer {
                    id: id.clone(),
                    value: None,
                }),
                Answer::Unavailable => Err(LineError::Unsendable {
                    reason: "`unavailable` is the agent's own answer when nobody can reply".into(),
                }),
            },
            AgentCommand::Bounce => Ok(InMessage::Bounce),
            AgentCommand::Shutdown => Ok(InMessage::Shutdown),
            AgentCommand::ShutdownAfterTurn => Ok(InMessage::ShutdownAfterTurn),
        }
    }

    /// Check a parsed JSON value and build the message. `line` is the 1-based line number, used
    /// only in errors. Unknown fields are ignored.
    pub fn from_value(value: &Value, line: u64) -> Result<InMessage, LineError> {
        let cx = Cx { line };
        let object = cx.object(value)?;
        let kind = cx.string(object, "type", "type")?;
        match kind {
            "user" => cx.user(object),
            "cut" => Ok(InMessage::Cut),
            "bounce" => Ok(InMessage::Bounce),
            "shutdown" => Ok(InMessage::Shutdown),
            "shutdown_after_turn" => Ok(InMessage::ShutdownAfterTurn),
            "unsend" => {
                let index = match object.get("index") {
                    None => return Err(cx.missing("index")),
                    Some(value) => value
                        .as_u64()
                        .and_then(|index| u32::try_from(index).ok())
                        .ok_or_else(|| cx.bad("index", "must be a whole number from 0 up"))?,
                };
                Ok(InMessage::Unsend { index })
            }
            "answer" => cx.answer(object),
            other => Err(LineError::UnknownType {
                line,
                found: quoted(other, QUOTE_MAX),
            }),
        }
    }
}

/// The wire name of a delivery choice.
fn delivery_name(delivery: Delivery) -> &'static str {
    match delivery {
        Delivery::PunchIn => "punch_in",
        Delivery::LineUp => "line_up",
    }
}

/// Error-building helpers that remember the line number.
#[derive(Clone, Copy)]
struct Cx {
    line: u64,
}

impl Cx {
    fn missing(&self, field: &str) -> LineError {
        LineError::MissingField {
            line: self.line,
            field: field.to_string(),
        }
    }

    fn bad(&self, field: &str, problem: impl Into<String>) -> LineError {
        LineError::BadField {
            line: self.line,
            field: field.to_string(),
            problem: problem.into(),
        }
    }

    fn object<'a>(&self, value: &'a Value) -> Result<&'a Map<String, Value>, LineError> {
        value.as_object().ok_or(LineError::NotAnObject {
            line: self.line,
            found: json_kind(value),
        })
    }

    /// A required string field. `path` is the name used in errors.
    fn string<'a>(
        &self,
        object: &'a Map<String, Value>,
        key: &str,
        path: &str,
    ) -> Result<&'a str, LineError> {
        match object.get(key) {
            None => Err(self.missing(path)),
            Some(Value::String(text)) => Ok(text),
            Some(other) => Err(self.bad(
                path,
                format!("must be a string, found {}", json_kind(other)),
            )),
        }
    }

    /// A required object field.
    fn child<'a>(
        &self,
        object: &'a Map<String, Value>,
        key: &str,
        path: &str,
    ) -> Result<&'a Map<String, Value>, LineError> {
        match object.get(key) {
            None => Err(self.missing(path)),
            Some(Value::Object(child)) => Ok(child),
            Some(other) => Err(self.bad(
                path,
                format!("must be an object, found {}", json_kind(other)),
            )),
        }
    }

    fn user(&self, object: &Map<String, Value>) -> Result<InMessage, LineError> {
        let message = self.child(object, "message", "message")?;
        match message.get("role") {
            None => {}
            Some(Value::String(role)) if role == "user" => {}
            Some(_) => return Err(self.bad("message.role", "must be \"user\"")),
        }
        let content = match message.get("content") {
            None => return Err(self.missing("message.content")),
            Some(Value::String(text)) => vec![InBlock::Text { text: text.clone() }],
            Some(Value::Array(items)) => {
                let mut blocks = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    blocks.push(self.block(item, index)?);
                }
                blocks
            }
            Some(other) => {
                return Err(self.bad(
                    "message.content",
                    format!(
                        "must be a string or an array of blocks, found {}",
                        json_kind(other)
                    ),
                ));
            }
        };
        let says_something = content.iter().any(|block| match block {
            InBlock::Text { text } => !text.trim().is_empty(),
            InBlock::Image { .. } | InBlock::Document { .. } => true,
        });
        if !says_something {
            return Err(LineError::EmptyMessage { line: self.line });
        }

        let delivery = match object.get("delivery") {
            None => None,
            Some(Value::String(name)) if name == "punch_in" => Some(Delivery::PunchIn),
            Some(Value::String(name)) if name == "line_up" => Some(Delivery::LineUp),
            Some(_) => {
                return Err(self.bad("delivery", "must be \"punch_in\" or \"line_up\""));
            }
        };
        // `steer` is the spelling other agents' drivers use: true is punch-in, false is line-up.
        let steer = match object.get("steer") {
            None => None,
            Some(Value::Bool(true)) => Some(Delivery::PunchIn),
            Some(Value::Bool(false)) => Some(Delivery::LineUp),
            Some(other) => {
                return Err(self.bad(
                    "steer",
                    format!("must be true or false, found {}", json_kind(other)),
                ));
            }
        };
        let delivery = match (delivery, steer) {
            (Some(a), Some(b)) if a != b => {
                return Err(self.bad("steer", "contradicts `delivery`; send only one of them"));
            }
            (a, b) => a.or(b),
        };
        Ok(InMessage::User { content, delivery })
    }

    fn block(&self, item: &Value, index: usize) -> Result<InBlock, LineError> {
        let path = format!("message.content[{index}]");
        let Some(object) = item.as_object() else {
            return Err(self.bad(
                &path,
                format!("must be an object, found {}", json_kind(item)),
            ));
        };
        let kind = self.string(object, "type", &format!("{path}.type"))?;
        match kind {
            "text" => Ok(InBlock::Text {
                text: self
                    .string(object, "text", &format!("{path}.text"))?
                    .to_string(),
            }),
            "image" => {
                let source_path = format!("{path}.source");
                let source = self.child(object, "source", &source_path)?;
                let source_kind = self.string(source, "type", &format!("{source_path}.type"))?;
                match source_kind {
                    "base64" => {
                        let (media_type, data) = self.base64(source, &source_path)?;
                        if !is_media_type(&media_type, Some("image")) {
                            return Err(self.bad(
                                &format!("{source_path}.media_type"),
                                "must be an image type such as \"image/png\"",
                            ));
                        }
                        Ok(InBlock::Image {
                            source: ImageSource::Base64 { media_type, data },
                        })
                    }
                    "url" => {
                        let url_path = format!("{source_path}.url");
                        let url = self.string(source, "url", &url_path)?;
                        if url.trim().is_empty() {
                            return Err(self.bad(&url_path, "must not be empty"));
                        }
                        Ok(InBlock::Image {
                            source: ImageSource::Url {
                                url: url.to_string(),
                            },
                        })
                    }
                    _ => Err(self.bad(
                        &format!("{source_path}.type"),
                        "must be \"base64\" or \"url\"",
                    )),
                }
            }
            "document" => {
                let source_path = format!("{path}.source");
                let source = self.child(object, "source", &source_path)?;
                let source_kind = self.string(source, "type", &format!("{source_path}.type"))?;
                if source_kind != "base64" {
                    return Err(self.bad(&format!("{source_path}.type"), "must be \"base64\""));
                }
                let (media_type, data) = self.base64(source, &source_path)?;
                if !is_media_type(&media_type, None) {
                    return Err(self.bad(
                        &format!("{source_path}.media_type"),
                        "must be a media type such as \"application/pdf\"",
                    ));
                }
                let name = match object.get("name") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(name)) => Some(name.clone()),
                    Some(other) => {
                        return Err(self.bad(
                            &format!("{path}.name"),
                            format!("must be a string, found {}", json_kind(other)),
                        ));
                    }
                };
                Ok(InBlock::Document {
                    media_type,
                    data,
                    name,
                })
            }
            other => Err(LineError::UnknownBlock {
                line: self.line,
                index,
                found: quoted(other, QUOTE_MAX),
            }),
        }
    }

    /// `media_type` and `data` of a base64 source. The data is checked for shape, not decoded.
    fn base64(
        &self,
        source: &Map<String, Value>,
        path: &str,
    ) -> Result<(String, String), LineError> {
        let media_type = self.string(source, "media_type", &format!("{path}.media_type"))?;
        let data_path = format!("{path}.data");
        let data = self.string(source, "data", &data_path)?;
        if !is_standard_base64(data) {
            return Err(self.bad(
                &data_path,
                "must be standard base64 with padding and no line breaks",
            ));
        }
        Ok((media_type.to_string(), data.to_string()))
    }

    fn answer(&self, object: &Map<String, Value>) -> Result<InMessage, LineError> {
        let id = self.string(object, "id", "id")?;
        if id.is_empty() {
            return Err(self.bad("id", "must not be empty"));
        }
        let dismissed = match object.get("dismissed") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(other) => {
                return Err(self.bad(
                    "dismissed",
                    format!("must be true or false, found {}", json_kind(other)),
                ));
            }
        };
        let value = match object.get("value") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value.clone()),
            Some(other) => {
                return Err(self.bad(
                    "value",
                    format!("must be a string, found {}", json_kind(other)),
                ));
            }
        };
        match (value, dismissed) {
            (Some(_), true) => {
                Err(self.bad("dismissed", "contradicts `value`; send only one of them"))
            }
            (Some(value), false) => Ok(InMessage::Answer {
                id: id.to_string(),
                value: Some(value),
            }),
            (None, true) => Ok(InMessage::Answer {
                id: id.to_string(),
                value: None,
            }),
            (None, false) => Err(self.missing("value")),
        }
    }
}

/// `type/subtype` with no spaces. `family` narrows the first half.
fn is_media_type(text: &str, family: Option<&str>) -> bool {
    let Some((kind, subtype)) = text.split_once('/') else {
        return false;
    };
    let token =
        |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_graphic() && b != b'/');
    token(kind) && token(subtype) && family.is_none_or(|family| kind.eq_ignore_ascii_case(family))
}

/// Non-empty, the standard alphabet, a length that is a multiple of four, at most two `=` at the
/// end. This does not decode the data.
fn is_standard_base64(data: &str) -> bool {
    let bytes = data.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return false;
    }
    let body = data.trim_end_matches('=').as_bytes();
    bytes.len() - body.len() <= 2
        && !body.is_empty()
        && body
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/')
}

/// How input lines are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecoderOptions {
    /// What a user message gets when it carries neither `delivery` nor `steer`. The default is
    /// line-up: messages piped in one after another are separate prompts, each answered in turn.
    pub default_delivery: Delivery,
}

impl Default for DecoderOptions {
    fn default() -> Self {
        Self {
            default_delivery: Delivery::LineUp,
        }
    }
}

/// Decodes input lines and counts them.
#[derive(Clone, Debug, Default)]
pub struct Decoder {
    options: DecoderOptions,
    line: u64,
}

impl Decoder {
    /// A decoder that has seen no lines.
    pub fn new(options: DecoderOptions) -> Self {
        Self { options, line: 0 }
    }

    /// How many lines have been seen, blank ones included.
    pub fn line_number(&self) -> u64 {
        self.line
    }

    /// Count a line that is not handed to [`decode`](Decoder::decode) (too long, not UTF-8) and
    /// return its number.
    pub fn skip_line(&mut self) -> u64 {
        self.line += 1;
        self.line
    }

    /// Decode the next line. `line` is the text without its line break; a trailing `\r` is
    /// ignored. A blank line gives `Ok(None)`.
    pub fn decode(&mut self, line: &str) -> Result<Option<AgentCommand>, LineError> {
        self.line += 1;
        decode_line(line, self.line, &self.options)
    }
}

/// Decode one input line. `number` is its 1-based line number, used only in errors. A blank line
/// gives `Ok(None)`.
pub fn decode_line(
    line: &str,
    number: u64,
    options: &DecoderOptions,
) -> Result<Option<AgentCommand>, LineError> {
    Ok(parse_in_line(line, number)?.map(|message| message.into_command(options.default_delivery)))
}

/// Parse one input line into its typed form without turning it into a command. A blank line gives
/// `Ok(None)`.
pub fn parse_in_line(line: &str, number: u64) -> Result<Option<InMessage>, LineError> {
    // A byte-order mark can only open the first line; tolerating it anywhere costs nothing.
    let line = line.trim_start_matches('\u{feff}').trim();
    if line.is_empty() {
        return Ok(None);
    }
    // Different JSON parsers disagree on duplicate keys. Reject them before interpreting a
    // command, including duplicates inside nested message or media objects.
    let value = parse_unique_json_at(line, number)?;
    InMessage::from_value(&value, number).map(Some)
}

/// Parse JSON while rejecting duplicate keys at every nesting level.
///
/// Callers must bound input size before parsing. Parsing does not validate a particular schema.
pub fn parse_unique_json(text: &str) -> Result<Value, LineError> {
    parse_unique_json_at(text, 1)
}

fn parse_unique_json_at(text: &str, number: u64) -> Result<Value, LineError> {
    let mut validator = serde_json::Deserializer::from_str(text);
    UniqueJson::deserialize(&mut validator)
        .and_then(|_| validator.end())
        .map_err(|error| LineError::BadJson {
            line: number,
            message: error.to_string(),
        })?;
    serde_json::from_str(text).map_err(|error| LineError::BadJson {
        line: number,
        message: error.to_string(),
    })
}

/// Traverse JSON without retaining its values, rejecting duplicate keys in every object.
struct UniqueJson;

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueVisitor)
    }
}

struct UniqueVisitor;

impl<'de> Visitor<'de> for UniqueVisitor {
    type Value = UniqueJson;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JSON with unique object keys")
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(UniqueJson)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
        while sequence.next_element::<UniqueJson>()?.is_some() {}
        Ok(UniqueJson)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut seen = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key) {
                return Err(de::Error::custom("duplicate object key"));
            }
            map.next_value::<UniqueJson>()?;
        }
        Ok(UniqueJson)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_json_parser_rejects_duplicates_at_any_depth() {
        use recode_core::Coded;

        assert_eq!(
            parse_unique_json(r#"{"a":[{"b":1}]}"#).unwrap(),
            serde_json::json!({"a":[{"b":1}]})
        );
        assert!(parse_unique_json(r#"{"a":[{"b":1,"b":2}]}"#).is_err());
        assert_eq!(
            parse_unique_json(r#"{"a":1,"a":2}"#).unwrap_err().code(),
            "bad_json"
        );
        assert!(parse_unique_json(r#"{"a":1} {}"#).is_err());
    }

    #[test]
    fn base64_shape_check() {
        for good in ["TWFu", "TWE=", "TQ==", "ab+/AB09"] {
            assert!(is_standard_base64(good), "{good}");
        }
        for bad in [
            "", "TWF", "TQ=", "====", "T===", "TW\nu", "TW-u", "TW_u", "TW u", "=TWF",
        ] {
            assert!(!is_standard_base64(bad), "{bad:?}");
        }
    }

    #[test]
    fn media_type_check() {
        assert!(is_media_type("image/png", Some("image")));
        assert!(is_media_type("IMAGE/svg+xml", Some("image")));
        assert!(is_media_type("application/pdf", None));
        assert!(!is_media_type("application/pdf", Some("image")));
        for bad in ["", "image", "image/", "/png", "image/p ng", "a/b/c"] {
            assert!(!is_media_type(bad, None), "{bad:?}");
        }
    }

    #[test]
    fn the_decoder_counts_blank_lines() {
        let mut decoder = Decoder::new(DecoderOptions::default());
        assert_eq!(decoder.decode(""), Ok(None));
        assert_eq!(decoder.decode("   \r"), Ok(None));
        assert_eq!(
            decoder.decode(r#"{"type":"cut"}"#),
            Ok(Some(AgentCommand::Cut))
        );
        let error = decoder.decode("nope").unwrap_err();
        assert_eq!(error.line(), Some(4));
        assert_eq!(decoder.skip_line(), 5);
        assert_eq!(decoder.line_number(), 5);
    }
}
