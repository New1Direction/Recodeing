//! Event sequences shared by the integration tests. Every id and number is fixed, so the output
//! is the same on every run.

#![allow(dead_code)]

use recode_core::tool::Display;
use recode_core::{
    AgentEvent, Block, Delivery, Effect, Gain, GateVerdict, ImageSource, Message, MessageId,
    NoticeLevel, Origin, Part, Question, RunId, StopReason, TakeId, ToolCall, ToolOutput,
    ToolProgress, Usage,
};
use recode_line::{
    Encoder, EncoderOptions, Failure, McpServerInfo, OutMessage, SessionInfo, to_line,
};
use serde_json::{Value, json};

const T0: u64 = 1_760_000_000_000;

pub fn take() -> TakeId {
    TakeId::from_parts(T0, [1; 10])
}

pub fn run(n: u8) -> RunId {
    RunId::from_parts(T0 + u64::from(n), [n; 10])
}

pub fn msg(n: u8) -> MessageId {
    MessageId::from_parts(T0 + u64::from(n), [n; 10])
}

pub fn session() -> SessionInfo {
    SessionInfo {
        tools: vec![
            "read_file".into(),
            "search_code".into(),
            "execute_command".into(),
            "overdub".into(),
            "mcp__docs__lookup".into(),
        ],
        mcp_servers: vec![McpServerInfo {
            name: "docs".into(),
            status: "connected".into(),
        }],
        cwd: Some("/work/app".into()),
        version: "0.0.0-test".into(),
    }
}

pub fn usage(input: u64, output: u64) -> Usage {
    Usage {
        input: Some(input),
        output: Some(output),
        ..Usage::default()
    }
}

pub fn opened(gain: Gain) -> AgentEvent {
    AgentEvent::TakeOpened {
        take: take(),
        gain,
        model: "mock/studio-1".into(),
        cwd: "/work/app".into(),
        title: None,
        resumed: false,
    }
}

pub fn user(n: u8, text: &str, delivery: Delivery) -> AgentEvent {
    AgentEvent::UserMessage {
        message: msg(n),
        text: text.into(),
        delivery,
    }
}

/// An assistant message as a provider adapter would hand it over.
pub fn assistant(n: u8, blocks: Vec<Block>, stop: StopReason, usage: Option<Usage>) -> Message {
    let mut message = Message::assistant(blocks);
    message.id = msg(n);
    message.origin = Some(Origin {
        family: "mock".into(),
        model: "studio-1".into(),
        wire: Value::Null,
    });
    message.meta.created_ms = T0 + u64::from(n);
    message.meta.stop = Some(stop);
    message.meta.usage = usage;
    message
}

pub fn said(r: u8, message: Message) -> AgentEvent {
    AgentEvent::AssistantMessage {
        run: run(r),
        message,
    }
}

pub fn call(id: &str, name: &str, input: Value) -> Block {
    Block::ToolCall {
        id: id.into(),
        name: name.into(),
        input,
    }
}

pub fn text_delta(r: u8, delta: &str) -> AgentEvent {
    AgentEvent::TextDelta {
        run: run(r),
        delta: delta.into(),
    }
}

pub fn thinking_delta(r: u8, delta: &str) -> AgentEvent {
    AgentEvent::ThinkingDelta {
        run: run(r),
        delta: delta.into(),
    }
}

pub fn step(r: u8, step: u32) -> AgentEvent {
    AgentEvent::StepStarted { run: run(r), step }
}

pub fn gate(r: u8, call_id: &str, verdict: GateVerdict) -> AgentEvent {
    AgentEvent::Gate {
        run: run(r),
        call_id: call_id.into(),
        verdict,
    }
}

pub fn started(r: u8, id: &str, name: &str, input: Value, effect: Effect) -> AgentEvent {
    AgentEvent::ToolStarted {
        run: run(r),
        call: ToolCall {
            id: id.into(),
            name: name.into(),
            input,
        },
        effect,
    }
}

pub fn finished(r: u8, id: &str, name: &str, output: ToolOutput, duration_ms: u64) -> AgentEvent {
    AgentEvent::ToolFinished {
        run: run(r),
        call_id: id.into(),
        name: name.into(),
        output,
        duration_ms,
    }
}

pub fn meter(r: u8, last: Usage, total: Usage, cost: Option<u64>) -> AgentEvent {
    AgentEvent::Meter {
        run: run(r),
        last,
        total,
        cost_micro_usd: cost,
        context_used: last.context_tokens(),
        context_window: Some(200_000),
    }
}

pub fn turn_finished(r: u8, stop: StopReason) -> AgentEvent {
    AgentEvent::TurnFinished { run: run(r), stop }
}

pub fn inside(overdub: &str, event: AgentEvent) -> AgentEvent {
    AgentEvent::OverdubEvent {
        id: overdub.into(),
        event: Box::new(event),
    }
}

/// How a scenario ends.
#[derive(Clone, Debug)]
pub enum End {
    Finish(u64),
    Fail(Failure, u64),
}

/// A named event sequence.
#[derive(Clone, Debug)]
pub struct Scenario {
    pub name: &'static str,
    pub events: Vec<AgentEvent>,
    pub end: End,
}

impl Scenario {
    pub fn encode(&self, options: EncoderOptions) -> Vec<OutMessage> {
        let mut encoder = Encoder::new(options, session());
        let mut out = Vec::new();
        for event in &self.events {
            out.extend(encoder.encode(event));
        }
        out.extend(match &self.end {
            End::Finish(duration_ms) => encoder.finish(*duration_ms),
            End::Fail(failure, duration_ms) => encoder.fail(failure.clone(), *duration_ms),
        });
        out
    }

    pub fn lines(&self, options: EncoderOptions) -> Vec<String> {
        self.encode(options)
            .iter()
            .map(|message| to_line(message).expect("a message always encodes"))
            .collect()
    }
}

/// One question, one answer, no tools.
pub fn plain_answer() -> Scenario {
    let last = Usage {
        cache_read: Some(800),
        ..usage(1200, 14)
    };
    Scenario {
        name: "plain_answer",
        events: vec![
            opened(Gain::Warm),
            user(1, "What does the retry helper do?", Delivery::LineUp),
            AgentEvent::TurnStarted { run: run(1) },
            step(1, 1),
            text_delta(1, "It retries a request "),
            text_delta(1, "up to three times."),
            said(
                1,
                assistant(
                    2,
                    vec![Block::text("It retries a request up to three times.")],
                    StopReason::EndTurn,
                    Some(last),
                ),
            ),
            meter(1, last, last, Some(4_530)),
            turn_finished(1, StopReason::EndTurn),
            AgentEvent::Idle,
            AgentEvent::Closed,
        ],
        end: End::Finish(1_840),
    }
}

/// One model request asks for two tools; they finish out of order; a second request answers.
pub fn parallel_tools() -> Scenario {
    let first = usage(1500, 60);
    let second = usage(1900, 22);
    let mut total = first;
    total.add(&second);
    Scenario {
        name: "parallel_tools",
        events: vec![
            opened(Gain::Warm),
            user(1, "Where is the retry limit set?", Delivery::LineUp),
            AgentEvent::TurnStarted { run: run(1) },
            step(1, 1),
            said(
                1,
                assistant(
                    2,
                    vec![
                        Block::text("I'll look in two places."),
                        call("c1", "search_code", json!({"pattern": "MAX_RETRIES"})),
                        call("c2", "read_file", json!({"path": "src/retry.rs"})),
                    ],
                    StopReason::ToolUse,
                    Some(first),
                ),
            ),
            gate(1, "c1", GateVerdict::Allowed),
            gate(1, "c2", GateVerdict::Allowed),
            started(
                1,
                "c1",
                "search_code",
                json!({"pattern": "MAX_RETRIES"}),
                Effect::ReadOnly,
            ),
            started(
                1,
                "c2",
                "read_file",
                json!({"path": "src/retry.rs"}),
                Effect::ReadOnly,
            ),
            AgentEvent::ToolProgress {
                run: run(1),
                call_id: "c1".into(),
                update: ToolProgress::Status {
                    text: "searched 120 files".into(),
                },
            },
            finished(
                1,
                "c2",
                "read_file",
                ToolOutput::ok("     7\tconst MAX_RETRIES: u32 = 3;")
                    .with_data(json!({"bytes": 220, "lines": 12})),
                4,
            ),
            finished(
                1,
                "c1",
                "search_code",
                ToolOutput::ok("src/retry.rs:7: const MAX_RETRIES: u32 = 3;").with_display(
                    Display::Matches {
                        count: 1,
                        files: 1,
                        truncated: false,
                    },
                ),
                31,
            ),
            meter(1, first, first, Some(6_300)),
            step(1, 2),
            said(
                1,
                assistant(
                    3,
                    vec![Block::text(
                        "The limit is `MAX_RETRIES = 3` in src/retry.rs.",
                    )],
                    StopReason::EndTurn,
                    Some(second),
                ),
            ),
            meter(1, second, total, Some(12_440)),
            turn_finished(1, StopReason::EndTurn),
            AgentEvent::Idle,
            AgentEvent::Closed,
        ],
        end: End::Finish(5_210),
    }
}

/// The reply stream breaks in the middle of the first request.
pub fn failed_turn() -> Scenario {
    Scenario {
        name: "failed_turn",
        events: vec![
            opened(Gain::Warm),
            user(1, "Summarize the changelog.", Delivery::LineUp),
            AgentEvent::TurnStarted { run: run(1) },
            step(1, 1),
            text_delta(1, "Let me check"),
            AgentEvent::Failed {
                run: Some(run(1)),
                code: "outcome_unknown".into(),
                message: "the reply stream ended early; the outcome of the request is unknown"
                    .into(),
                retryable: false,
            },
            AgentEvent::Idle,
            AgentEvent::Closed,
        ],
        end: End::Finish(930),
    }
}

/// A tool runs, then the person cuts the turn while the second request is being written.
pub fn cut() -> Scenario {
    let first = usage(2100, 48);
    Scenario {
        name: "cut",
        events: vec![
            opened(Gain::Warm),
            user(1, "Run the tests and fix what fails.", Delivery::LineUp),
            AgentEvent::TurnStarted { run: run(1) },
            step(1, 1),
            said(
                1,
                assistant(
                    2,
                    vec![
                        Block::text("Running the tests first."),
                        call("c1", "execute_command", json!({"command": "cargo test"})),
                    ],
                    StopReason::ToolUse,
                    Some(first),
                ),
            ),
            gate(1, "c1", GateVerdict::Allowed),
            started(
                1,
                "c1",
                "execute_command",
                json!({"command": "cargo test"}),
                Effect::NonIdempotentEffect,
            ),
            finished(
                1,
                "c1",
                "execute_command",
                ToolOutput::error("test result: FAILED. 40 passed; 2 failed")
                    .with_display(Display::Command {
                        command: "cargo test".into(),
                        exit_code: Some(101),
                        background_pid: None,
                        timed_out: false,
                    })
                    .with_data(json!({"exit_code": 101})),
                6_120,
            ),
            meter(1, first, first, None),
            step(1, 2),
            text_delta(1, "Two tests fail. "),
            text_delta(1, "I will start with"),
            turn_finished(1, StopReason::Cancelled),
            AgentEvent::Idle,
            AgentEvent::Closed,
        ],
        end: End::Finish(7_300),
    }
}

/// The main agent hands a search to an overdub, which runs a tool of its own.
pub fn overdub() -> Scenario {
    let description = "Find callers of parse_config";
    let input = json!({
        "description": description,
        "prompt": "List every call site of parse_config with file and line."
    });
    let main_first = usage(1800, 70);
    let main_second = usage(2300, 35);
    let mut main_total = main_first;
    main_total.add(&main_second);
    let sub_first = usage(600, 30);
    let report = "Two callers: src/main.rs:12 and src/cli.rs:40.";
    Scenario {
        name: "overdub",
        events: vec![
            opened(Gain::Hot),
            user(
                1,
                "Find every caller of parse_config and summarize.",
                Delivery::LineUp,
            ),
            AgentEvent::TurnStarted { run: run(1) },
            step(1, 1),
            said(
                1,
                assistant(
                    2,
                    vec![call("c1", "overdub", input.clone())],
                    StopReason::ToolUse,
                    Some(main_first),
                ),
            ),
            gate(1, "c1", GateVerdict::Allowed),
            started(1, "c1", "overdub", input, Effect::ReadOnly),
            AgentEvent::OverdubStarted {
                run: run(2),
                id: "od_1".into(),
                description: description.into(),
                background: false,
            },
            inside("od_1", AgentEvent::TurnStarted { run: run(2) }),
            inside("od_1", step(2, 1)),
            inside(
                "od_1",
                said(
                    2,
                    assistant(
                        3,
                        vec![call(
                            "c9",
                            "search_code",
                            json!({"pattern": "parse_config\\("}),
                        )],
                        StopReason::ToolUse,
                        Some(sub_first),
                    ),
                ),
            ),
            inside("od_1", gate(2, "c9", GateVerdict::Allowed)),
            inside(
                "od_1",
                started(
                    2,
                    "c9",
                    "search_code",
                    json!({"pattern": "parse_config\\("}),
                    Effect::ReadOnly,
                ),
            ),
            inside(
                "od_1",
                finished(
                    2,
                    "c9",
                    "search_code",
                    ToolOutput::ok("src/main.rs:12\nsrc/cli.rs:40"),
                    18,
                ),
            ),
            inside("od_1", meter(2, sub_first, sub_first, Some(900))),
            inside("od_1", step(2, 2)),
            inside(
                "od_1",
                said(
                    2,
                    assistant(
                        4,
                        vec![Block::text(report)],
                        StopReason::EndTurn,
                        Some(usage(700, 20)),
                    ),
                ),
            ),
            inside("od_1", turn_finished(2, StopReason::EndTurn)),
            AgentEvent::OverdubFinished {
                id: "od_1".into(),
                ok: true,
                text: report.into(),
            },
            finished(
                1,
                "c1",
                "overdub",
                ToolOutput::ok(report).with_display(Display::Overdub {
                    description: description.into(),
                    ok: true,
                }),
                2_400,
            ),
            meter(1, main_first, main_first, Some(7_100)),
            step(1, 2),
            said(
                1,
                assistant(
                    5,
                    vec![Block::text(
                        "parse_config is called from src/main.rs:12 and src/cli.rs:40.",
                    )],
                    StopReason::EndTurn,
                    Some(main_second),
                ),
            ),
            meter(1, main_second, main_total, Some(15_900)),
            turn_finished(1, StopReason::EndTurn),
            AgentEvent::Idle,
            AgentEvent::Closed,
        ],
        end: End::Finish(9_100),
    }
}

/// A reply with a reasoning block in front of the answer.
pub fn thinking() -> Scenario {
    let last = Usage {
        reasoning: Some(9),
        ..usage(900, 21)
    };
    Scenario {
        name: "thinking",
        events: vec![
            opened(Gain::Hot),
            user(1, "Is 91 prime?", Delivery::LineUp),
            AgentEvent::TurnStarted { run: run(1) },
            step(1, 1),
            thinking_delta(1, "91 = 7 x 13."),
            text_delta(1, "No. 91 = 7 x 13."),
            said(
                1,
                assistant(
                    2,
                    vec![
                        Block::Thinking {
                            text: "91 = 7 x 13.".into(),
                        },
                        Block::text("No. 91 = 7 x 13."),
                    ],
                    StopReason::EndTurn,
                    Some(last),
                ),
            ),
            meter(1, last, last, Some(3_000)),
            turn_finished(1, StopReason::EndTurn),
            AgentEvent::Idle,
            AgentEvent::Closed,
        ],
        end: End::Finish(2_050),
    }
}

/// Two requests whose text, reasoning and tool call arrive in pieces.
pub fn streaming() -> Scenario {
    let first = usage(1000, 30);
    let second = usage(1300, 12);
    let mut total = first;
    total.add(&second);
    Scenario {
        name: "streaming",
        events: vec![
            opened(Gain::Warm),
            user(1, "Show me the version.", Delivery::LineUp),
            AgentEvent::TurnStarted { run: run(1) },
            step(1, 1),
            thinking_delta(1, "I should read "),
            thinking_delta(1, "Cargo.toml."),
            text_delta(1, "Reading "),
            text_delta(1, ""),
            text_delta(1, "the manifest."),
            AgentEvent::ToolCallDraft {
                run: run(1),
                call_id: "c1".into(),
                name: "read_file".into(),
            },
            said(
                1,
                assistant(
                    2,
                    vec![
                        Block::Thinking {
                            text: "I should read Cargo.toml.".into(),
                        },
                        Block::text("Reading the manifest."),
                        call("c1", "read_file", json!({"path": "Cargo.toml"})),
                    ],
                    StopReason::ToolUse,
                    Some(first),
                ),
            ),
            gate(1, "c1", GateVerdict::Allowed),
            started(
                1,
                "c1",
                "read_file",
                json!({"path": "Cargo.toml"}),
                Effect::ReadOnly,
            ),
            finished(
                1,
                "c1",
                "read_file",
                ToolOutput::ok("     3\tversion = \"0.1.0\""),
                2,
            ),
            meter(1, first, first, Some(2_200)),
            step(1, 2),
            text_delta(1, "Version "),
            text_delta(1, "0.1.0."),
            said(
                1,
                assistant(
                    3,
                    vec![Block::text("Version 0.1.0.")],
                    StopReason::EndTurn,
                    Some(second),
                ),
            ),
            meter(1, second, total, Some(4_800)),
            turn_finished(1, StopReason::EndTurn),
            AgentEvent::Idle,
            AgentEvent::Closed,
        ],
        end: End::Finish(3_300),
    }
}

/// Everything the common format has no word for: a blocked call, a changed call, a question, a
/// punch-in, an unknown cost, a bounce, a new title, an image in a tool result.
pub fn extensions() -> Scenario {
    let written = json!({"path": "tests/flaky.rs", "content": "#[test]\nfn steady() {}\n"});
    let asked = json!({"title": "Regenerate the lockfile?", "options": ["Yes", "No"]});
    let first = Usage {
        input: Some(5200),
        ..Usage::default()
    };
    Scenario {
        name: "extensions",
        events: vec![
            AgentEvent::Notice {
                level: NoticeLevel::Warn,
                text: "MCP server `docs` took 4 s to start".into(),
            },
            AgentEvent::TakeOpened {
                take: take(),
                gain: Gain::Hot,
                model: "mock/studio-1".into(),
                cwd: "/work/app".into(),
                title: Some("Fix the flaky test".into()),
                resumed: true,
            },
            user(1, "Delete the lockfile and fix the test.", Delivery::LineUp),
            AgentEvent::TurnStarted { run: run(1) },
            step(1, 1),
            said(
                1,
                assistant(
                    2,
                    vec![
                        call("c1", "execute_command", json!({"command": "rm Cargo.lock"})),
                        call(
                            "c2",
                            "write_file",
                            json!({"path": "tests/flaky.rs", "content": "#[test] fn steady() {}"}),
                        ),
                        call("c3", "ask_choice", asked.clone()),
                    ],
                    StopReason::ToolUse,
                    None,
                ),
            ),
            gate(
                1,
                "c1",
                GateVerdict::Blocked {
                    code: "guarded_file".into(),
                    message: "Cargo.lock is guarded; the agent may not delete it".into(),
                    by: "floor".into(),
                },
            ),
            gate(
                1,
                "c2",
                GateVerdict::Modified {
                    by: "pedal:format".into(),
                },
            ),
            started(1, "c2", "write_file", written, Effect::IdempotentEffect),
            finished(
                1,
                "c2",
                "write_file",
                ToolOutput::ok("wrote tests/flaky.rs").with_display(Display::Diff {
                    path: "tests/flaky.rs".into(),
                    unified: "@@ -0,0 +1,2 @@\n+#[test]\n+fn steady() {}\n".into(),
                    added: 2,
                    removed: 0,
                }),
                7,
            ),
            gate(1, "c3", GateVerdict::Asking),
            gate(1, "c3", GateVerdict::Allowed),
            started(1, "c3", "ask_choice", asked, Effect::ReadOnly),
            AgentEvent::Asked {
                id: "ask_1".into(),
                question: Question {
                    kind: recode_core::QuestionKind::Permission,
                    title: "Regenerate the lockfile?".into(),
                    detail: None,
                    options: vec!["Yes".into(), "No".into()],
                    allow_other: false,
                },
            },
            AgentEvent::Pending { count: 1 },
            AgentEvent::AskClosed { id: "ask_1".into() },
            finished(1, "c3", "ask_choice", ToolOutput::ok("Yes"), 15_000),
            user(3, "Also bump the version.", Delivery::PunchIn),
            AgentEvent::Pending { count: 0 },
            meter(1, first, first, None),
            AgentEvent::Bounced {
                before_tokens: Some(181_000),
                after_tokens: None,
            },
            AgentEvent::Titled {
                title: "Fix the flaky test and bump the version".into(),
            },
            step(1, 2),
            said(
                1,
                assistant(
                    4,
                    vec![call(
                        "c4",
                        "inspect_media",
                        json!({"path": "shots/failure.png"}),
                    )],
                    StopReason::ToolUse,
                    None,
                ),
            ),
            gate(1, "c4", GateVerdict::Allowed),
            started(
                1,
                "c4",
                "inspect_media",
                json!({"path": "shots/failure.png"}),
                Effect::ReadOnly,
            ),
            finished(
                1,
                "c4",
                "inspect_media",
                ToolOutput {
                    parts: vec![
                        Part::text("A terminal showing one failing test."),
                        Part::Image {
                            source: ImageSource::Base64 {
                                media_type: "image/png".into(),
                                data: "iVBORw0KGgoAAAANSUhEUg==".into(),
                            },
                        },
                    ],
                    is_error: false,
                    display: None,
                    data: Value::Null,
                },
                640,
            ),
            step(1, 3),
            said(
                1,
                assistant(
                    5,
                    vec![Block::text(
                        "The test is fixed and the version is bumped. I left Cargo.lock alone.",
                    )],
                    StopReason::EndTurn,
                    None,
                ),
            ),
            turn_finished(1, StopReason::EndTurn),
            AgentEvent::Idle,
            AgentEvent::Closed,
        ],
        end: End::Finish(24_600),
    }
}

/// Settings do not load, so no take is ever opened.
pub fn no_take() -> Scenario {
    Scenario {
        name: "no_take",
        events: vec![AgentEvent::Notice {
            level: NoticeLevel::Error,
            text: "could not read /work/app/.recode/settings.json".into(),
        }],
        end: End::Fail(
            Failure::configuration(
                "invalid_settings",
                "settings are invalid: gate.mode: unknown variant `yolo`",
            ),
            3,
        ),
    }
}

pub fn all() -> Vec<Scenario> {
    vec![
        plain_answer(),
        parallel_tools(),
        failed_turn(),
        cut(),
        overdub(),
        thinking(),
        streaming(),
        extensions(),
        no_take(),
    ]
}

/// Every combination of the three switches.
pub fn all_options() -> Vec<EncoderOptions> {
    let mut out = Vec::new();
    for thinking in [false, true] {
        for partial_messages in [false, true] {
            for inline_media in [false, true] {
                out.push(EncoderOptions {
                    thinking,
                    partial_messages,
                    inline_media,
                });
            }
        }
    }
    out
}
