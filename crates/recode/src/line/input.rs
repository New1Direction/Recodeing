//! Reading the messages that a run is given as JSON lines, before it starts.

use super::{MAX_INPUT_BYTES, MAX_INPUT_PROMPTS};
use crate::live_input::{InputLines, LiveEvent, LiveInput};
use anyhow::{Result, bail};
use recode_core::{AgentCommand, Block, Coded as _, Delivery};
use tokio::io::BufReader;

/// Validate every queued prompt before opening a conversation or a model connection.
pub(super) fn validate_send_blocks(
    blocks: Vec<Block>,
) -> std::result::Result<Vec<Block>, &'static str> {
    if blocks.is_empty() {
        return Err("must contain at least one content block");
    }
    if blocks.iter().any(|block| {
        !matches!(
            block,
            Block::Text { .. } | Block::Image { .. } | Block::Document { .. }
        )
    }) {
        return Err("must contain only text, image, or document blocks");
    }
    Ok(blocks)
}

pub(crate) async fn read_prompts() -> Result<Vec<(Vec<Block>, Delivery)>> {
    let mut lines = InputLines::new(BufReader::new(tokio::io::stdin()), MAX_INPUT_BYTES);
    let mut prompts = Vec::new();
    let mut number = 0u64;
    while let Some(bytes) = lines.next().await? {
        number = number.saturating_add(1);
        let command = parse_command(&bytes, number).map_err(|error| {
            anyhow::anyhow!("invalid JSON input on line {number} ({})", error.code())
        })?;
        match command {
            None => continue,
            Some(AgentCommand::Send {
                mut blocks,
                delivery,
            }) if blocks.len() == 1 => match blocks.pop() {
                Some(Block::Text { text }) => prompts.push((vec![Block::Text { text }], delivery)),
                _ => bail!("JSON input must contain text-only user messages"),
            },
            _ => bail!("JSON input must contain text-only user messages"),
        }
        if prompts.len() > MAX_INPUT_PROMPTS {
            bail!("JSON input exceeds 16 user messages");
        }
    }
    if prompts.is_empty() {
        bail!("JSON input must contain at least one user message");
    }
    if prompts.len() > 1
        && prompts
            .iter()
            .any(|(_, delivery)| *delivery != Delivery::LineUp)
    {
        bail!("multiple JSON messages require line_up delivery");
    }
    Ok(prompts)
}

pub(super) fn parse_command(
    bytes: &[u8],
    number: u64,
) -> Result<Option<AgentCommand>, recode_line::LineError> {
    use recode_line::LineError;
    let line = std::str::from_utf8(bytes).map_err(|_| LineError::BadUtf8 { line: number })?;
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.contains('\r') {
        return Err(LineError::BadJson {
            line: number,
            message: "invalid line ending".into(),
        });
    }
    recode_line::decode_line(line, number, &recode_line::DecoderOptions::default()).map_err(
        |error| match error {
            LineError::BadJson { line, .. } => LineError::BadJson {
                line,
                message: "invalid JSON or duplicate key".into(),
            },
            LineError::NotAnObject { line, .. } => LineError::NotAnObject {
                line,
                found: "non-object",
            },
            LineError::MissingField { line, .. } => LineError::MissingField {
                line,
                field: "required field".into(),
            },
            LineError::BadField { line, .. } => LineError::BadField {
                line,
                field: "message".into(),
                problem: "is invalid".into(),
            },
            LineError::UnknownType { line, .. } => LineError::UnknownType {
                line,
                found: "omitted".into(),
            },
            LineError::UnknownBlock { line, index, .. } => LineError::UnknownBlock {
                line,
                index,
                found: "omitted".into(),
            },
            LineError::EmptyMessage { line } => LineError::EmptyMessage { line },
            _ => LineError::BadJson {
                line: number,
                message: "invalid JSON input message".into(),
            },
        },
    )
}

pub(crate) async fn read_live_first(input: &mut LiveInput) -> Result<(Vec<Block>, Delivery)> {
    loop {
        match input.next().await {
            Some(LiveEvent::Line { number, bytes }) => {
                match parse_command(&bytes, number).map_err(|error| {
                    anyhow::anyhow!("invalid JSON input on line {number} ({})", error.code())
                })? {
                    None => continue,
                    Some(AgentCommand::Send { blocks, delivery }) => {
                        let blocks = validate_send_blocks(blocks).map_err(|problem| {
                            anyhow::anyhow!("live input user message {problem}")
                        })?;
                        return Ok((blocks, delivery));
                    }
                    _ => bail!("live input requires a user message first"),
                }
            }
            Some(LiveEvent::Limit { .. }) => bail!("JSON input exceeds 256 KiB"),
            Some(LiveEvent::ReadError { .. }) => bail!("could not read JSON input"),
            Some(LiveEvent::End) | None => bail!("live input ended before a user message"),
        }
    }
}
