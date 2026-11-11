//! Lines on a writer, lines from a reader.
//!
//! These helpers are the only I/O in the crate, and they block. Output goes to any
//! [`std::io::Write`]; input comes from any [`std::io::BufRead`]. In async code the caller keeps
//! them off the async threads: run [`CommandReader`] on its own thread (or under
//! `spawn_blocking`) and hand the commands over a channel, or read lines with the runtime's own
//! reader and call [`crate::Decoder::decode`], which does no I/O.

use crate::error::LineError;
use crate::input::{Decoder, DecoderOptions, InMessage};
use crate::message::OutMessage;
use recode_core::AgentCommand;
use std::io::{BufRead, ErrorKind, Write};

/// The longest input line [`CommandReader`] accepts unless told otherwise: 32 MiB. An image is
/// sent as base64 inside one line, so the limit has to leave room for one.
pub const DEFAULT_MAX_LINE_BYTES: usize = 32 * 1024 * 1024;

/// One output message as one line of JSON, without the line break.
///
/// The text never contains a line break of any kind: JSON escapes the ASCII ones, and the three
/// others that some line readers split on (U+0085, U+2028, U+2029) are written as `\u` escapes.
pub fn to_line(message: &OutMessage) -> Result<String, LineError> {
    let text = serde_json::to_string(message).map_err(|error| LineError::Encode {
        message: error.to_string(),
    })?;
    Ok(escape_line_breaks(text))
}

/// One input message as one line of JSON, without the line break. For clients that drive the
/// agent.
pub fn in_line(message: &InMessage) -> String {
    // `Value`'s `Display` writes compact JSON and cannot fail.
    escape_line_breaks(message.to_value().to_string())
}

/// Write one message as one line and flush, so a reader on the other end of a pipe sees it now.
pub fn write_message<W: Write>(writer: &mut W, message: &OutMessage) -> Result<(), LineError> {
    write_messages(writer, std::slice::from_ref(message))
}

/// Write several messages, one line each, then flush once.
pub fn write_messages<W: Write>(writer: &mut W, messages: &[OutMessage]) -> Result<(), LineError> {
    let failed = |error: std::io::Error| LineError::Write {
        message: error.to_string(),
    };
    for message in messages {
        let mut line = to_line(message)?;
        line.push('\n');
        writer.write_all(line.as_bytes()).map_err(failed)?;
    }
    writer.flush().map_err(failed)
}

/// Replace the non-ASCII line breaks with their JSON escapes. They can only occur inside JSON
/// strings, where the escape means the same character.
fn escape_line_breaks(text: String) -> String {
    if !text.contains(['\u{85}', '\u{2028}', '\u{2029}']) {
        return text;
    }
    let mut out = String::with_capacity(text.len() + 16);
    for ch in text.chars() {
        match ch {
            '\u{85}' => out.push_str("\\u0085"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            other => out.push(other),
        }
    }
    out
}

/// Reads input lines from a [`BufRead`] and yields one [`AgentCommand`] per message.
///
/// It is an iterator of `Result`. A bad line yields an error that names the line number, and the
/// next call carries on with the following line. Only [`LineError::Read`] is final: after it the
/// iterator ends. Blank lines are skipped. The iterator ends when the reader does.
///
/// Reading blocks. See the module notes for use from async code.
#[derive(Debug)]
pub struct CommandReader<R> {
    reader: R,
    decoder: Decoder,
    max_line_bytes: usize,
    done: bool,
}

impl<R: BufRead> CommandReader<R> {
    /// Read commands from `reader`.
    pub fn new(reader: R, options: DecoderOptions) -> Self {
        Self {
            reader,
            decoder: Decoder::new(options),
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            done: false,
        }
    }

    /// Change the longest line accepted. A longer line is skipped and reported as
    /// [`LineError::LineTooLong`]; at most `limit` bytes of it are ever held in memory.
    pub fn with_max_line_bytes(mut self, limit: usize) -> Self {
        self.max_line_bytes = limit;
        self
    }

    /// How many lines have been read so far, blank ones included.
    pub fn line_number(&self) -> u64 {
        self.decoder.line_number()
    }
}

impl<R: BufRead> Iterator for CommandReader<R> {
    type Item = Result<AgentCommand, LineError>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.done {
            let raw = match read_bounded(&mut self.reader, self.max_line_bytes) {
                Ok(raw) => raw,
                Err(error) => {
                    self.done = true;
                    return Some(Err(LineError::Read {
                        line: self.decoder.line_number(),
                        message: error.to_string(),
                    }));
                }
            };
            match raw {
                RawLine::End => self.done = true,
                RawLine::TooLong => {
                    return Some(Err(LineError::LineTooLong {
                        line: self.decoder.skip_line(),
                        limit: self.max_line_bytes,
                    }));
                }
                RawLine::Line(bytes) => match std::str::from_utf8(&bytes) {
                    Err(_) => {
                        return Some(Err(LineError::BadUtf8 {
                            line: self.decoder.skip_line(),
                        }));
                    }
                    Ok(text) => match self.decoder.decode(text) {
                        Ok(None) => {}
                        Ok(Some(command)) => return Some(Ok(command)),
                        Err(error) => return Some(Err(error)),
                    },
                },
            }
        }
        None
    }
}

enum RawLine {
    /// The reader has nothing more.
    End,
    /// One line, without its `\n`.
    Line(Vec<u8>),
    /// A line longer than the limit. It has been consumed and dropped.
    TooLong,
}

/// Read up to the next `\n`, holding at most `limit` bytes. The last line may end without one.
fn read_bounded<R: BufRead>(reader: &mut R, limit: usize) -> std::io::Result<RawLine> {
    let mut line = Vec::new();
    let mut too_long = false;
    let mut read_any = false;
    loop {
        let buffer = match reader.fill_buf() {
            Ok(buffer) => buffer,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if buffer.is_empty() {
            return Ok(match (read_any, too_long) {
                (false, _) => RawLine::End,
                (true, true) => RawLine::TooLong,
                (true, false) => RawLine::Line(line),
            });
        }
        read_any = true;
        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let chunk = &buffer[..newline.unwrap_or(buffer.len())];
        if !too_long {
            if line.len() + chunk.len() > limit {
                too_long = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(chunk);
            }
        }
        let used = chunk.len() + usize::from(newline.is_some());
        reader.consume(used);
        if newline.is_some() {
            return Ok(if too_long {
                RawLine::TooLong
            } else {
                RawLine::Line(line)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{ContentBlock, SystemMessage, UserBody, UserLine};
    use recode_core::{Coded, NoticeLevel, Role};
    use std::io::{BufReader, Cursor, Read};

    fn notice(text: &str) -> OutMessage {
        OutMessage::System(SystemMessage::Notice {
            level: NoticeLevel::Info,
            text: text.into(),
            parent_tool_use_id: None,
            session_id: None,
        })
    }

    #[test]
    fn a_line_never_contains_a_line_break() {
        let nasty = "a\nb\rc\u{85}d\u{2028}e\u{2029}f\u{b}g\u{c}h\u{1c}i";
        let line = to_line(&notice(nasty)).unwrap();
        for ch in [
            '\n', '\r', '\u{85}', '\u{2028}', '\u{2029}', '\u{b}', '\u{c}', '\u{1c}',
        ] {
            assert!(!line.contains(ch), "{ch:?} in {line}");
        }
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["text"], nasty);
    }

    #[test]
    fn write_message_ends_the_line_and_flushes() {
        struct Sink {
            bytes: Vec<u8>,
            flushes: u32,
        }
        impl Write for Sink {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.bytes.extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.flushes += 1;
                Ok(())
            }
        }
        let mut sink = Sink {
            bytes: Vec::new(),
            flushes: 0,
        };
        write_message(&mut sink, &notice("one")).unwrap();
        write_messages(&mut sink, &[notice("two"), notice("three")]).unwrap();
        let text = String::from_utf8(sink.bytes).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(text.ends_with('\n'));
        assert_eq!(sink.flushes, 2);
    }

    #[test]
    fn a_failing_writer_is_reported() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::new(ErrorKind::BrokenPipe, "pipe closed"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let error = write_message(&mut Broken, &notice("x")).unwrap_err();
        assert_eq!(error.code(), "write_failed");
        assert!(error.to_string().contains("pipe closed"));
    }

    #[test]
    fn in_line_is_one_line() {
        let line = in_line(&InMessage::text("two\nlines\u{2028}here"));
        assert!(!line.contains('\n') && !line.contains('\u{2028}'));
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            value["message"]["content"][0]["text"],
            "two\nlines\u{2028}here"
        );
    }

    #[test]
    fn the_reader_yields_commands_and_numbered_errors() {
        let input = concat!(
            "\u{feff}{\"type\":\"cut\"}\r\n",
            "\n",
            "not json\n",
            "{\"type\":\"bounce\"}\n",
            "{\"type\":\"shutdown\"}",
        );
        let mut reader = CommandReader::new(Cursor::new(input), DecoderOptions::default());
        assert_eq!(reader.next(), Some(Ok(AgentCommand::Cut)));
        let error = reader.next().unwrap().unwrap_err();
        assert_eq!(error.code(), "bad_json");
        assert_eq!(error.line(), Some(3));
        assert_eq!(reader.next(), Some(Ok(AgentCommand::Bounce)));
        assert_eq!(reader.next(), Some(Ok(AgentCommand::Shutdown)));
        assert_eq!(reader.next(), None);
        assert_eq!(reader.next(), None);
        assert_eq!(reader.line_number(), 5);
    }

    #[test]
    fn long_lines_are_skipped_without_being_held() {
        let long = format!("{{\"type\":\"user\",\"pad\":\"{}\"}}", "x".repeat(500));
        let input = format!("{long}\n{{\"type\":\"cut\"}}\n{long}");
        // A tiny buffer forces the line to arrive in many pieces.
        let reader = BufReader::with_capacity(16, Cursor::new(input));
        let mut reader =
            CommandReader::new(reader, DecoderOptions::default()).with_max_line_bytes(64);
        assert_eq!(
            reader.next(),
            Some(Err(LineError::LineTooLong { line: 1, limit: 64 }))
        );
        assert_eq!(reader.next(), Some(Ok(AgentCommand::Cut)));
        assert_eq!(
            reader.next(),
            Some(Err(LineError::LineTooLong { line: 3, limit: 64 }))
        );
        assert_eq!(reader.next(), None);
    }

    #[test]
    fn a_line_exactly_at_the_limit_is_accepted() {
        let line = r#"{"type":"cut"}"#;
        let mut reader = CommandReader::new(Cursor::new(line), DecoderOptions::default())
            .with_max_line_bytes(line.len());
        assert_eq!(reader.next(), Some(Ok(AgentCommand::Cut)));
        let mut reader = CommandReader::new(Cursor::new(line), DecoderOptions::default())
            .with_max_line_bytes(line.len() - 1);
        assert!(matches!(
            reader.next(),
            Some(Err(LineError::LineTooLong { line: 1, .. }))
        ));
    }

    #[test]
    fn bytes_that_are_not_utf8_are_reported_and_skipped() {
        let mut input = b"{\"type\":\"cut\"}\n\xff\xfe\n".to_vec();
        input.extend_from_slice(b"{\"type\":\"cut\"}\n");
        let mut reader = CommandReader::new(Cursor::new(input), DecoderOptions::default());
        assert_eq!(reader.next(), Some(Ok(AgentCommand::Cut)));
        assert_eq!(reader.next(), Some(Err(LineError::BadUtf8 { line: 2 })));
        assert_eq!(reader.next(), Some(Ok(AgentCommand::Cut)));
        assert_eq!(reader.next(), None);
    }

    #[test]
    fn a_failing_reader_ends_the_stream() {
        struct Flaky {
            first: Option<Vec<u8>>,
            interrupted: bool,
        }
        impl Read for Flaky {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                if !self.interrupted {
                    self.interrupted = true;
                    return Err(std::io::Error::new(ErrorKind::Interrupted, "signal"));
                }
                match self.first.take() {
                    Some(bytes) => {
                        buffer[..bytes.len()].copy_from_slice(&bytes);
                        Ok(bytes.len())
                    }
                    None => Err(std::io::Error::other("disk on fire")),
                }
            }
        }
        let flaky = Flaky {
            first: Some(b"{\"type\":\"cut\"}\n".to_vec()),
            interrupted: false,
        };
        let mut reader = CommandReader::new(BufReader::new(flaky), DecoderOptions::default());
        // The interrupted read is retried, not reported.
        assert_eq!(reader.next(), Some(Ok(AgentCommand::Cut)));
        let error = reader.next().unwrap().unwrap_err();
        assert_eq!(error.code(), "read_failed");
        assert_eq!(error.line(), Some(1));
        assert!(error.is_fatal());
        assert_eq!(reader.next(), None);
    }

    #[test]
    fn output_lines_can_be_read_back() {
        let message = OutMessage::User(UserLine {
            message: UserBody {
                id: None,
                role: Role::User,
                content: vec![ContentBlock::Text { text: "hi".into() }],
            },
            delivery: None,
            tool: None,
            parent_tool_use_id: None,
            session_id: Some("tk_x".into()),
        });
        let line = to_line(&message).unwrap();
        let back: OutMessage = serde_json::from_str(&line).unwrap();
        assert_eq!(back, message);
    }
}
