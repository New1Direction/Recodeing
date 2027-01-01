# recode-line: interface

The wire format is specified in `spec/recode-line-v1.md`. This page is the Rust API.

The crate converts. It starts nothing, reads no clock, and does no I/O outside `io`. The encoder
and the decoder are plain synchronous state machines; calling them from async code is fine. The
helpers in `io` block: the caller keeps them off the async threads (a thread, or
`spawn_blocking`).

Dependencies: `recode-core`, `serde`, `serde_json`, `thiserror`. Nothing outside the workspace
list.

## Out: events to lines

```rust
let mut encoder = Encoder::new(EncoderOptions { thinking, partial_messages, inline_media },
                               SessionInfo { tools, mcp_servers, cwd, version });
for event in events {                       // every AgentEvent, in the agent's order
    write_messages(&mut stdout, &encoder.encode(&event))?;
}
write_messages(&mut stdout, &encoder.finish(elapsed_ms))?;   // or encoder.fail(failure, elapsed_ms)
std::process::exit(encoder.exit_code().unwrap_or(EXIT_ERROR));
```

| Item | What it does |
| --- | --- |
| `EncoderOptions { thinking, partial_messages, inline_media }` | All `false` by default. `thinking`: write `thinking` blocks. `partial_messages`: also write `stream_event` lines. `inline_media`: write image and document bytes instead of a placeholder. A `data:` address counts as bytes: with `inline_media` off it becomes the same placeholder. |
| `SessionInfo { tools, mcp_servers, cwd, version }` | What `init` needs that no event carries. `cwd` is used only when no take is ever opened. `version` defaults to the build's version. `McpServerInfo { name, status }`; use a status from `MCP_STATUSES`. |
| `Encoder::new(options, session)` | Nothing is written until the first event. |
| `Encoder::start_without_take()` | Write `init` with a null session ID and replay held events, allowing an unsaved run to stream immediately. Does nothing once started or finished. A later opened take gets its own `init`. |
| `Encoder::start_without_take_with_model(model)` | Start the same way, including the known `connection/model` identity in `init`. |
| `Encoder::encode(&mut self, &AgentEvent) -> Vec<OutMessage>` | Lines to write, in order; often none. Events before `TakeOpened` are held and written right after `init` (at most `HOLD_LIMIT`, 256). Returns nothing once finished. |
| `Encoder::finish(&mut self, duration_ms) -> Vec<OutMessage>` | Ends the stream. The last line returned is the `result`, decided by the main agent's last turn. Writes `init` first if nothing was written yet. A second call returns nothing. |
| `Encoder::fail(&mut self, Failure, duration_ms) -> Vec<OutMessage>` | Ends the stream with an error the agent did not report (bad settings, a signal). Same guarantees as `finish`. |
| `Failure::execution(code, message)`, `Failure::configuration(code, message)`, `Failure::from_error(&impl Coded + Display)` | Exit code 1 (2 if the code is in `CONFIGURATION_CODES`), always exit code 2, and "decide from the error's code". The code `cancelled` gives the subtype `error_cancelled`. |
| `Encoder::input_error(&mut self, &LineError) -> Vec<OutMessage>` | A `system`/`input_error` line for an input line that could not be used. |
| `Encoder::exit_code(&self) -> Option<i32>` | `Some(0 | 1 | 2)` after `finish` or `fail`. Constants: `EXIT_OK`, `EXIT_ERROR`, `EXIT_USAGE`. |
| `Encoder::is_finished`, `Encoder::session_id`, `Encoder::options` | State accessors. |
| `to_line(&OutMessage) -> Result<String, LineError>` | One line of JSON, no line break in it or after it. |
| `write_message(&mut W, &OutMessage)`, `write_messages(&mut W, &[OutMessage])` | Line plus `\n` to any `std::io::Write`, then one flush. Blocks. |
| `stop_name(&StopReason) -> String` | Wire name of a stop reason. |

How each event is written:

| `AgentEvent` | Line |
| --- | --- |
| `TakeOpened` | `system`/`init` (a second one only if the take id changes) |
| `UserMessage` | `user` with one text block |
| `AssistantMessage` | `assistant` |
| `ToolFinished` | `user` with one `tool_result` block and a `tool` object |
| `TextDelta`, `ThinkingDelta`, `ToolCallDraft` | `stream_event` lines, only with `partial_messages` (thinking deltas also need `thinking`) |
| `Withdrawn` | Another `stream_event`/`message_start`, if the reply that starts over had one |
| `Gate`, `ToolStarted`, `Meter`, `Bounced`, `Notice`, `Titled`, `Pending`, `Asked`, `AskClosed`, `Idle` | `system` with subtype `gate`, `tool_started`, `meter`, `bounce`, `notice`, `title`, `pending`, `ask`, `ask_closed`, `idle` |
| `OverdubStarted`, `OverdubFinished` | `system`/`overdub_started`, `system`/`overdub_finished`, with `tool_use_id` set when the call that started the overdub is known for sure, else `null` |
| `OverdubEvent { id, event }` | The inner event's line, with `parent_tool_use_id` set to that call's id, or to the overdub's own id when the call is not known |
| `TurnFinished`, `Failed` | `system`/`turn_finished`, `system`/`turn_failed` |
| `TurnStarted`, `StepStarted`, `ToolProgress`, `Closed` | No line. The first two are counted. |

The result: `success` when the main agent's last turn ended with `EndTurn` (or `ToolUse`,
`PauseTurn`, an unknown reason), or when no turn ran. `error_cancelled`, `error_max_tokens`,
`error_refusal` for those stop reasons. For `Failed`: `error_max_turns` when the code is in
`MAX_TURNS_CODES` (`max_steps`, `max_turns`), `error_configuration` when it is in
`CONFIGURATION_CODES`, `error_cancelled` when it is `CANCELLED_CODE` (`cancelled`), else
`error_during_execution`. The same codes decide for `Encoder::fail`. A turn still open at
`finish` is `error_during_execution` with code `turn_incomplete`.

The result fails closed. Once the agent has sent `Failed` for the main agent, a `TurnFinished`
that follows without a new `TurnStarted` or `StepStarted` in between does not turn the run into
a success: the failure stands until the next turn begins. An agent may send both events for one
turn, or only one of them.

For main-agent meters, an all-unknown `total` clears any earlier total and produces a null result
`usage`. This prevents a completed first request from appearing to be the whole run when a later
request has an unknown outcome. Individually reported zeroes remain known zeroes.

## The message types

`OutMessage` is the line: `System(SystemMessage)`, `Assistant(AssistantLine)`, `User(UserLine)`,
`StreamEvent(StreamEventLine)`, `Result(ResultLine)`. `SystemMessage` has one variant per
subtype (`Init(Init)` and the fifteen extensions). Supporting types: `AssistantBody`, `UserBody`,
`ToolMeta`, `ContentBlock`, `ToolResultContent`, `MediaSource`, `WireUsage`, `StreamEvent`,
`Delta`, `DraftBody`, `ResultSubtype`, `PermissionDenial`, `Refusal`, `Verdict`, `OverdubStatus`.

All of them derive `Serialize` and `Deserialize`. Field rule: an `Option` without
`skip_serializing_if` is always written and `None` is `null` (unknown); an `Option` with it is
left out when it does not apply.

For readers: `parse_out_line(line, number) -> Result<Parsed, LineError>` gives
`Parsed::Known(Box<OutMessage>)`, or `Parsed::Unknown { kind, value }` for a `type` or `system`
subtype this build does not know. Unknown content blocks, stream events and deltas read as their
`Unknown` variant; an unknown result subtype reads as `ResultSubtype::Other(name)`.
`OUT_TYPES` and `SYSTEM_SUBTYPES` list what this build writes. `ResultLine::exit_code()` and
`ResultSubtype::exit_code()` give 0, 1 or 2.

## In: lines to commands

Input objects with repeated keys at any depth are rejected as `bad_json`; the error does not echo
the repeated key. Other unknown fields remain ignored as described in the specification.

```rust
// Blocking, on its own thread:
for item in CommandReader::new(stdin.lock(), DecoderOptions::default()) {
    match item {
        Ok(command) => send_to_agent(command),          // recode_core::AgentCommand
        Err(error) if error.is_fatal() => break,        // the reader itself failed
        Err(error) => report(encoder.input_error(&error)),
    }
}

// Or, with the runtime's own line reader:
let mut decoder = Decoder::new(DecoderOptions::default());
match decoder.decode(&line) { Ok(Some(command)) => .., Ok(None) => .., Err(error) => .. }
```

| Item | What it does |
| --- | --- |
| `DecoderOptions { default_delivery }` | Delivery for a user message that names none. Default `Delivery::LineUp` (not core's default, which is punch-in). |
| `Decoder::new(options)`, `Decoder::decode(&mut self, &str) -> Result<Option<AgentCommand>, LineError>` | Decodes the next line and counts it. Blank line: `Ok(None)`. Never panics. `line_number()` and `skip_line()` keep the count right for lines the caller drops. |
| `decode_line(line, number, &options)` | The same without state. |
| `parse_in_line(line, number) -> Result<Option<InMessage>, LineError>` | The typed message, not yet a command. |
| `parse_unique_json(text) -> Result<Value, LineError>` | Parse a JSON value while rejecting duplicate object keys at every depth; errors use line 1. Callers must bound input size and validate their own schema. |
| `CommandReader::new(reader, options)` | Iterator of `Result<AgentCommand, LineError>` over any `BufRead`. Skips blank lines, carries on after a bad line, ends after `LineError::Read`. `with_max_line_bytes(n)` changes the limit (`DEFAULT_MAX_LINE_BYTES`, 32 MiB); a longer line is dropped without being held in memory. Blocks. |
| `InMessage` | `User { content: Vec<InBlock>, delivery }`, `Cut`, `StopTurn`, `RereadMemory`, `Answer { id, value }` (`None` dismisses), `Unsend { index }`, `Bounce`, `Shutdown`, `ShutdownAfterTurn`. `InBlock` is `Text`, `Image`, `Document`. |
| `InMessage::from_value`, `to_value`, `into_command(default_delivery)`, `from_command(&AgentCommand)`, `text(..)` | Both directions. `from_command` fails with `Unsendable` for blocks a user cannot send and for `Answer::Unavailable`. |
| `in_line(&InMessage) -> String` | One input line, for clients that drive the agent. |
| `IN_TYPES` | The input `type` values. |

Input mapping: `user` to `AgentCommand::Send`, `cut` to `Cut`, `stop_turn` to `StopTurn`, `reread_memory` to `RereadMemory`, `answer` to `Answer` (`value` is
`Answer::Chose`, `dismissed: true` is `Answer::Dismissed`), `unsend` to `Unsend`, `bounce` to
`Bounce`, `shutdown` to `Shutdown`, and `shutdown_after_turn` to `ShutdownAfterTurn`.
`steer: true|false` is accepted as another spelling of `delivery`. The new input and core-command
variants require updates to exhaustive Rust matches.

## Errors

`LineError` implements `recode_core::Coded`. Codes: `bad_json`, `not_an_object`, `missing_field`,
`bad_field`, `unknown_type`, `unknown_block`, `empty_message`, `line_too_long`, `bad_utf8`,
`read_failed`, `write_failed`, `encode_failed`, `unsendable`. `LineError::line()` is the 1-based
input line for the first ten. `is_fatal()` is true for `read_failed` and `write_failed`.

Error text never repeats a line at length. The `found` of `UnknownType` and `UnknownBlock` is the
first 64 characters of the name the line gave (then `...`), with control characters and
text-direction characters replaced by U+FFFD. The parser's message inside a `BadField` from
`parse_out_line` is cut at 240 characters the same way. Nothing else in an error is taken from
the line.

## Not done

- **The binary's part.** Flags, reading stdin, measuring the duration, turning end of input into
  a shutdown, and exiting with `Encoder::exit_code()` belong to the `recode` crate. The
  specification describes that behaviour; nothing here enforces it.
- **Overdub links are deduced, and often missing.** `AgentEvent::OverdubStarted` carries no
  tool call id. The encoder links an overdub to a call only when it can be sure, looking only at
  calls that are running (`ToolStarted` seen, no `ToolFinished` yet): the one running call whose
  `input.description` equals the overdub's description; if several have it, the one of them with
  no overdub yet; if none has it, the only running call. Anything else gives `tool_use_id: null`,
  and the nested lines carry the overdub's id as `parent_tool_use_id`. It does not guess by tool
  name or by order. So helpers of tools without a `description` input (`needle`, `second_ear`)
  are linked only when nothing else runs beside them, and two parallel calls with the same
  description are not linked at all. This relies on the agent reporting an overdub's start while
  the tool that started it is still running. With a `call_id` on the event all of this could go.
- **`max_steps` is assumed.** The step limit is recognized by the failure code `max_steps` (or
  `max_turns`). The agent crate did not exist when this was written; it must use one of them for
  `error_max_turns` to appear.
- **Blocked calls** get no synthesized `tool_result` line. They have one only if the agent sends
  `ToolFinished` for them.
- **Tool progress** is not written. Tool input is not streamed in partial messages.
- **Input media** is checked for base64 shape and a plausible media type; it is not decoded.
- **No async helpers.** There is no tokio reader or writer; `Decoder::decode` and `to_line` are
  the pieces to use with one.
- **No third-party check.** The output was not run through another agent's stream-json reader.
  Two places where a strict reader of the common format may differ: `result.subtype` has values
  beyond `success`, `error_during_execution` and `error_max_turns`; and `permission_denials` is
  a list of objects (`tool_name`, `tool_use_id`, ...), where the research notes record Amp's
  type as a list of strings.
- **Success is the agent's word.** A turn the agent reports as finished with the stop reason
  `tool_use`, `pause_turn` or one this build does not know counts as `success`. The encoder
  cannot tell whether such a turn did what was asked; `result.stop_reason` carries the reason.
