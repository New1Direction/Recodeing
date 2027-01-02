//! The persistent mode with a ChatGPT plan, through a stand-in for the `codex` program that prints what version 0.180.0
//! printed on 2027-01-01. Nothing here reaches OpenAI, and the person's own Codex is not started.

mod goes_wrong;
mod long_task;

use crate::chatgpt::{auth_at, sign_in};
use recode_core::content::{ImageSource, Part};
use recode_core::{
    Block, CancellationToken, Channel, Coded, Completion, Effect, Effort, LlmError, Message,
    MessageKind, ModelRequest, Origin, Provider, StopReason, StreamEvent, ToolSpec, Usage,
};
use recode_llm::HttpOptions;
use recode_llm::chatgpt::ChatGptProvider;
use recode_llm::chatgpt::codex::testkit::{CodexProgram, FakeCodex, Started, TIME, Turn};
use recode_llm::chatgpt::testkit::{FakeOpenAi, completed_stream};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;

const MODEL: &str = "gpt-6.3-astra";
/// 2100-01-01 22:30:00 UTC. A task may take a day from when it was written, so this must not go by while the tests are used.
const WRITTEN: u64 = 4_102_525_800_000;
const HOUR: u64 = 3_600_000;

struct Place {
    openai: FakeOpenAi,
    codex: CodexProgram,
    provider: ChatGptProvider,
    _folder: TempDir,
}

async fn place(codex: FakeCodex) -> Place {
    let openai = FakeOpenAi::start().await;
    let folder = TempDir::new().unwrap();
    let auth = auth_at(&openai, &folder);
    sign_in(&openai, &auth).await.unwrap();
    let codex = CodexProgram::new(&codex);
    let provider = ChatGptProvider::new(auth, &HttpOptions::default()).unwrap();
    Place {
        openai,
        provider: provider.with_codex(Some(codex.path())),
        codex,
        _folder: folder,
    }
}

/// The program is started once for each of `runs`, and each has its turns.
fn with_runs(runs: Vec<Vec<Turn>>) -> FakeCodex {
    FakeCodex {
        runs,
        ..FakeCodex::default()
    }
}

fn with_turn(turn: Turn) -> FakeCodex {
    with_runs(vec![vec![turn]])
}

impl Place {
    /// Every event of a reply in short words, and how it ended.
    async fn ask(&self, request: ModelRequest) -> (Vec<String>, Result<Completion, LlmError>) {
        let mut events = Vec::new();
        let asked = async {
            let cancel = CancellationToken::new();
            let stream = self.provider.stream(request, cancel).await?;
            recode_llm::drain_with(stream, |event| events.push(told(event))).await
        };
        // No reply of the stand-in takes that long. One that waits for ever has to fail.
        let reply = tokio::time::timeout(Duration::from_secs(30), asked).await;
        let reply = reply.unwrap_or_else(|_| panic!("no end after {events:?}"));
        (events, reply)
    }

    async fn reply(&self, request: ModelRequest) -> Completion {
        let (events, reply) = self.ask(request).await;
        reply.unwrap_or_else(|error| panic!("{error:?} after {events:?}"))
    }

    async fn error(&self, request: ModelRequest) -> LlmError {
        self.ask(request).await.1.unwrap_err()
    }

    /// The reply to `request` with another effort, which OpenAI gives itself.
    async fn reply_of_openai(&self, mut request: ModelRequest, channel: Channel) -> Completion {
        let answer = completed_stream(MODEL, "Hi.");
        let answer = (200, "text/event-stream".into(), answer);
        self.openai.with(|state| state.responses = answer);
        request.effort = Some(Effort::High);
        request.channel = channel;
        self.reply(request).await
    }
}

fn told(event: &StreamEvent) -> String {
    match event {
        StreamEvent::Start { model } => format!("start {model}"),
        StreamEvent::Text { index, delta } => format!("text{index} {delta}"),
        StreamEvent::Thinking { index, delta } => format!("thinking{index} {delta}"),
        StreamEvent::ToolCallStart { index, id, name } => format!("call{index} {id} {name}"),
        StreamEvent::ToolCallInput { index, delta } => format!("input{index} {delta}"),
        StreamEvent::BlockEnd { index } => format!("end{index}"),
        StreamEvent::Usage { .. } => "usage".into(),
        StreamEvent::Repair { label } => format!("repair {label}"),
        StreamEvent::Waiting { message } => format!("waiting {message}"),
        StreamEvent::Done { .. } => "done".into(),
    }
}

fn written(text: &str) -> Message {
    written_at(text, WRITTEN)
}

fn written_at(text: &str, created_ms: u64) -> Message {
    let mut message = Message::user(text);
    message.meta.created_ms = created_ms;
    message
}

fn tool(name: &str) -> ToolSpec {
    let schema = json!({"type":"object","properties":{"path":{"type":"string"}}});
    ToolSpec::builtin(name, "Read a file", schema, Effect::ReadOnly)
}

fn asked(messages: Vec<Message>) -> ModelRequest {
    let mut request = ModelRequest::simple(MODEL, Channel::Main, "You are an agent.", messages);
    request.effort = Some(Effort::Persistent);
    request.show_thinking = true;
    request.tools.push(tool("read_file"));
    request
}

fn result(call: &str, text: &str) -> Message {
    Message::tool_results(vec![Block::tool_result_text(call, text, false)])
}

fn message(role: &str, kind: &str, text: &str) -> Value {
    json!({"type":"message","role":role,"content":[{"type":kind,"text":text}]})
}

fn said(text: &str) -> Value {
    message("user", "input_text", text)
}

fn deadline() -> Value {
    deadline_at("22:30")
}

fn deadline_at(time: &str) -> Value {
    let text = format!(
        "The person chose persistent mode for this task. It may take until 2100-01-02 {time} UTC."
    );
    message("developer", "input_text", &text)
}

/// One call of `read_file`, and the answer after it.
fn a_call_and_an_answer() -> Turn {
    Turn::new()
        .thinks("I look.")
        .calls("c1", "read_file", json!({"path": "a.txt"}))
        .counts(1_000, 10)
        .says(&["Done."])
        .counts(2_000, 20)
        .ends()
}

#[tokio::test]
async fn the_mode_goes_through_the_codex_program_and_looks_like_any_reply() {
    let turn = Turn::new().tells_the_time().thinks("I look.");
    let place = place(with_turn(
        turn.says(&["All ", "done."]).counts(1_000, 10).ends(),
    ))
    .await;

    let (events, reply) = place.ask(asked(vec![written("go")])).await;

    assert_eq!(
        events,
        [
            "start gpt-6.3-astra",
            "thinking0 I look.",
            "end0",
            "text1 All ",
            "text1 done.",
            "end1",
            "usage",
            "done"
        ]
    );
    let reply = reply.unwrap();
    assert_eq!(reply.stop, StopReason::EndTurn);
    assert_eq!(reply.served_by, None);
    // 1,000 tokens were read, 100 of them from the cache, and 50 were written to it.
    assert_eq!(
        reply.usage,
        Usage {
            input: Some(850),
            output: Some(10),
            cache_read: Some(100),
            cache_write: Some(50),
            reasoning: Some(1),
            web_searches: Some(0),
            ..Usage::default()
        }
    );
    assert!(place.openai.api_requests().is_empty());
    // What the model was told of the time belongs to the conversation, and Codex's own notes do not.
    let origin = reply.message.origin.unwrap();
    assert_eq!(origin.family, "openai-responses");
    let wire = origin.wire.as_array().unwrap();
    assert_eq!(wire[0], deadline());
    assert_eq!(wire[1], message("developer", "input_text", TIME));
    assert_eq!(wire[2]["encrypted_content"], "sealed rs_2");
    assert!(wire[2].get("content").is_none(), "{}", wire[2]);
    assert_eq!(wire[3]["content"][0]["text"], "All done.");
    assert_eq!(wire.len(), 4);
    assert!(!origin.wire.to_string().contains("passthrough"));
}

#[tokio::test]
async fn codex_gets_the_conversation_and_recodeings_tools_and_nothing_else() {
    let place = place(with_turn(
        Turn::new().says(&["Hi."]).counts(1_000, 1).ends(),
    ))
    .await;
    let mut request = asked(vec![written("go")]);
    // The model finds this one with a search of Recodeing's own.
    request.tools.push(ToolSpec {
        deferred: true,
        ..tool("rarely_used")
    });
    place.reply(request).await;

    let started = place.codex.started();
    assert_eq!(started.len(), 1);
    let started = &started[0];
    assert_eq!(
        started.args,
        [
            "app-server",
            "--listen",
            "stdio://",
            "-c",
            "model_provider=\"openai\"",
            "-c",
            "model_context_window=1000000",
            "-c",
            "model_auto_compact_token_limit=950000",
            "-c",
            "tool_output_token_limit=1000000",
            "-c",
            "analytics.enabled=false"
        ]
    );
    // Nobody but the system can put settings there, and a computer without a folder for temporary files will do.
    assert_eq!(started.folder, Path::new("/"));
    for begins in ["OPENAI", "CODEX", "ANTHROPIC", "CLAUDE", "GEMINI", "RECODE"] {
        let kept = ["CODEX_HOME", "CODEX_CA_CERTIFICATE"];
        let given = started.variables.iter();
        let mut given = given.filter(|name| !kept.contains(&name.as_str()));
        assert!(!given.any(|name| name.starts_with(begins)), "{begins}");
    }

    let thread = started.asked("thread/start")[0];
    for (name, value) in [
        ("model", json!(MODEL)),
        ("cwd", json!("/")),
        ("ephemeral", json!(true)),
        ("approvalPolicy", json!("never")),
        ("environments", json!([])),
        ("isolatedDynamicTools", json!(true)),
        ("experimentalRawEvents", json!(true)),
        ("baseInstructions", json!("You are an agent.")),
        (
            "dynamicTools",
            json!([{"type":"function","name":"read_file","description":"Read a file",
                "inputSchema":{"type":"object","properties":{"path":{"type":"string"}}}}]),
        ),
    ] {
        assert_eq!(thread[name], value, "{name}");
    }
    let words = thread["developerInstructions"].as_str().unwrap();
    assert!(words.contains("persistent mode"), "{words}");

    assert_eq!(started.given(), [&said("go"), &deadline()]);
    let turn = started.asked("turn/start")[0];
    let wanted = json!({"threadId":"thread-1","effort":"persistent","summary":"auto","input":[]});
    assert_eq!(turn, &wanted);
}

#[tokio::test]
async fn a_call_waits_for_its_result_in_the_same_program() {
    let place = place(with_turn(a_call_and_an_answer())).await;
    let mut messages = vec![written("go")];

    let (events, reply) = place.ask(asked(messages.clone())).await;
    assert_eq!(
        events[3..],
        [
            "call1 c1 read_file",
            "input1 {\"path\":\"a.txt\"}",
            "end1",
            "usage",
            "done"
        ]
    );
    let reply = reply.unwrap();
    assert_eq!(reply.stop, StopReason::ToolUse);
    assert_eq!(reply.usage.output, Some(10));
    // It is saved as the plan's other replies are, so that any later request can have it.
    let wire = reply.message.origin.as_ref().unwrap().wire.clone();
    let call = wire.as_array().unwrap().last().unwrap().clone();
    assert_eq!(
        (&call["namespace"], &call["name"]),
        (&json!("recodeing"), &json!("read_file"))
    );

    messages.push(reply.message);
    messages.push(result("c1", "the file"));
    // Typed while the tool ran.
    messages.push(written("Shorter, please.").with_kind(MessageKind::PunchIn));
    let (events, reply) = place.ask(asked(messages)).await;
    assert_eq!(events[1..], ["text0 Done.", "end0", "usage", "done"]);
    let reply = reply.unwrap();
    assert_eq!(reply.stop, StopReason::EndTurn);
    assert_eq!(reply.usage.output, Some(20));
    // The time limit is told once in a turn.
    assert!(
        !reply
            .message
            .origin
            .unwrap()
            .wire
            .to_string()
            .contains("It may take until")
    );

    let started = place.codex.started();
    assert_eq!(started.len(), 1);
    assert_eq!(
        started[0].given(),
        [&said("go"), &deadline(), &said("Shorter, please.")]
    );
    let answer = json!({"id":0,"result":{"success":true,"contentItems":[{"type":"inputText","text":"the file"}]}});
    assert_eq!(started[0].answers(), [&answer]);
    // What was typed is there before the model can answer the result.
    let told = started[0].told.iter();
    let order: Vec<_> = told.filter_map(|line| line["method"].as_str()).collect();
    assert_eq!(order.last(), Some(&"thread/inject_items"));
}

#[tokio::test]
async fn a_second_message_goes_to_the_same_program() {
    let answer = |text: &str| Turn::new().says(&[text]).counts(1_000, 1).ends();
    let place = place(with_runs(vec![vec![answer("One."), answer("Two.")]])).await;
    let mut messages = vec![written("first")];
    messages.push(place.reply(asked(messages.clone())).await.message);
    messages.push(written_at("second", WRITTEN + HOUR));
    let mut request = asked(messages);
    request.show_thinking = false;
    let reply = place.reply(request).await;
    assert_eq!(reply.message.blocks, [Block::text("Two.")]);
    let started = place.codex.started();
    assert_eq!(started.len(), 1);
    // Each task has a day of its own.
    let second = [&said("second"), &deadline_at("23:30")];
    assert_eq!(started[0].given()[..2], [&said("first"), &deadline()]);
    assert_eq!(started[0].given()[2..], second);
    let turns = started[0].asked("turn/start");
    let summaries: Vec<_> = turns.iter().map(|turn| &turn["summary"]).collect();
    assert_eq!(summaries, ["auto", "none"]);
}

#[tokio::test]
async fn a_program_that_ended_between_two_messages_is_started_again() {
    let answer = |text: &str| Turn::new().says(&[text]).counts(1_000, 1).ends();
    let runs = vec![vec![answer("One.").stops_working("")], vec![answer("Two.")]];
    let place = place(with_runs(runs)).await;
    let mut messages = vec![written("first")];
    messages.push(place.reply(asked(messages.clone())).await.message);
    assert!(!place.codex.started()[0].is_running());
    messages.push(written("second"));
    let reply = place.reply(asked(messages)).await;
    assert_eq!(reply.message.blocks, [Block::text("Two.")]);
    assert_eq!(place.codex.started()[1].given()[0], &said("first"));
}

#[tokio::test]
async fn a_program_that_ended_while_a_tool_ran_is_started_again() {
    let calls = Turn::new().calls("c1", "read_file", json!({}));
    let first = calls.is_counted(1_000, 1).asks_and_ends();
    let second = Turn::new().says(&["Read."]).counts(2_000, 2).ends();
    let place = place(with_runs(vec![vec![first], vec![second]])).await;
    let mut messages = vec![written("go")];
    let reply = place.reply(asked(messages.clone())).await;
    assert_eq!(reply.usage.output, Some(1));
    messages.extend([reply.message, result("c1", "the file")]);
    while place.codex.started()[0].is_running() {}
    // The end of the program has to be noticed here too.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let reply = place.reply(asked(messages)).await;
    assert_eq!(reply.message.blocks, [Block::text("Read.")]);
    let started = place.codex.started();
    assert_eq!(started.len(), 2);
    assert_eq!(started[1].given().last().unwrap()["output"], "the file");
}

/// Codex may begin to tell of a reply before it answers the request for it.
#[tokio::test]
async fn nothing_is_lost_that_comes_before_an_answer() {
    let turn = Turn::new().says(&["One."]).counts(1_000, 1).ends();
    let place = place(with_turn(turn.is_early())).await;
    let reply = place.reply(asked(vec![written("go")])).await;
    assert_eq!(reply.message.blocks, [Block::text("One.")]);
    assert_eq!(reply.usage.output, Some(1));
}

/// With another effort the chat goes on without the program, which would only take room.
#[tokio::test]
async fn a_message_with_another_effort_ends_the_program() {
    let answer = Turn::new().says(&["One."]).counts(1_000, 1).ends();
    let place = place(with_turn(answer)).await;
    let mut messages = vec![written("first")];
    messages.push(place.reply(asked(messages.clone())).await.message);
    assert!(place.codex.started()[0].is_running());
    messages.push(written("second"));
    place.reply_of_openai(asked(messages), Channel::Main).await;
    assert!(!place.codex.started()[0].is_running());
}

#[tokio::test]
async fn a_conversation_that_changed_goes_whole_to_a_new_program() {
    let answer = |text: &str| Turn::new().says(&[text]).counts(1_000, 1).ends();
    let runs = || with_runs(vec![vec![answer("One.")], vec![answer("Two.")]]);
    let history = |first: &str, reply: Message| vec![written(first), reply, written("second")];
    type Change = fn(&mut ModelRequest);
    let changes: [(&str, Change); 5] = [
        ("first, shortened", |_| {}),
        ("first", |request| request.tools.push(tool("list_files"))),
        ("first", |request| {
            let reply = &mut request.messages[1];
            reply.blocks = vec![Block::text("Shortened.")];
            reply.origin = None;
        }),
        ("first", |request| request.messages.truncate(2)),
        // An answer that came another way.
        ("first", |request| {
            let other = Message::assistant(vec![Block::text("Of another.")]);
            request.messages.extend([other, written("third")]);
        }),
    ];
    for (first, change) in changes {
        let place = place(runs()).await;
        let reply = place.reply(asked(vec![written("first")])).await.message;
        let mut request = asked(history(first, reply));
        change(&mut request);
        let messages = request.messages.len();
        let reply = place.reply(request).await;
        assert_eq!(reply.message.blocks, [Block::text("Two.")]);
        let started = place.codex.started();
        assert_eq!(started.len(), 2);
        assert_eq!(started[1].given()[0], &said(first));
        // The first answer took its time limit with it, where it was not rewritten.
        assert!(started[1].given().len() >= messages);
    }
}

#[tokio::test]
async fn every_other_effort_goes_to_openai_itself_as_before() {
    let place = place(with_turn(a_call_and_an_answer())).await;
    let without = ChatGptProvider::new(place.provider.auth().clone(), &HttpOptions::default());
    for provider in [&place.provider, &without.unwrap()] {
        let answer = completed_stream(MODEL, "Hi.");
        place
            .openai
            .with(|state| state.responses = (200, "text/event-stream".into(), answer));
        let mut request = asked(vec![written("go")]);
        request.effort = Some(Effort::High);
        let stream = provider.stream(request, CancellationToken::new()).await;
        recode_llm::drain(stream.unwrap()).await.unwrap();
    }
    let requests = place.openai.api_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body, requests[1].body);
    assert!(place.codex.started().is_empty());
}

#[tokio::test]
async fn names_that_codex_keeps_for_itself_come_back_as_ours() {
    let long = format!("mcp__server__{}", "x".repeat(70));
    let names = ["exec_command", "mcp__github__create_issue", long.as_str()];
    let short = "tool_mcp__github__create_issue";
    let turn = Turn::new()
        .calls("c1", short, json!({"path": "a"}))
        .counts(1_000, 1)
        .says(&["Done."])
        .counts(1_000, 1)
        .ends();
    let place = place(with_runs(vec![vec![turn.clone()], vec![turn]])).await;
    let mut request = asked(vec![written("go")]);
    request.tools = names.map(tool).to_vec();
    let (events, reply) = place.ask(request.clone()).await;
    assert_eq!(events[1], "call0 c1 mcp__github__create_issue");
    let reply = reply.unwrap().message;
    let Block::ToolCall { name, .. } = &reply.blocks[0] else {
        panic!("{:?}", reply.blocks);
    };
    assert_eq!(name, "mcp__github__create_issue");
    let wire = reply.origin.as_ref().unwrap().wire.to_string();
    assert!(!wire.contains(short), "{wire}");

    let started = &place.codex.started()[0];
    let offered = started.asked("thread/start")[0]["dynamicTools"].clone();
    let offered: Vec<_> = offered
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(offered[..2], ["tool_exec_command", short]);
    assert!(offered[2].len() <= 64 && offered[2].starts_with("tool_mcp__server__xxx"));

    // A new program gets the call by the name that it knows.
    request.messages.extend([reply, result("c1", "ok")]);
    request.messages[0] = written("go on");
    place.reply(request).await;
    let started = &place.codex.started()[1];
    let call = started
        .given()
        .into_iter()
        .find(|item| item["type"] == "function_call");
    assert_eq!(call.unwrap()["name"], short);
    assert_eq!(call.unwrap()["namespace"], "functions");
}

#[tokio::test]
async fn a_chat_that_began_elsewhere_is_told_in_the_form_codex_takes() {
    let place = place(with_turn(
        Turn::new().says(&["Hi."]).counts(1_000, 1).ends(),
    ))
    .await;
    let of_openai = |wire: Value| {
        let mut message = Message::assistant(vec![Block::text("x")]);
        message.origin = Some(Origin {
            family: "openai-responses".into(),
            model: MODEL.into(),
            wire,
        });
        message
    };
    let picture = ImageSource::Base64 {
        media_type: "image/png".into(),
        data: "AAAA".into(),
    };
    let messages = vec![
        written("one"),
        // Another provider's answer.
        Message::assistant(vec![
            Block::text("Looking."),
            Block::ToolCall {
                id: "c0".into(),
                name: "read_file".into(),
                input: json!({"path":"a"}),
            },
        ]),
        Message::tool_results(vec![Block::ToolResult {
            call_id: "c0".into(),
            is_error: true,
            parts: vec![Part::text("no such file")],
        }]),
        Message::harness("A note."),
        // Answers of OpenAI, with an API key in the persistent mode and with a plan.
        of_openai(json!([
            {"type":"reasoning_deadline","id":"rd_1","deadline":"2027-01-02T14:00:00Z","reason":"activated"},
            {"type":"reasoning","id":"rs_0","summary":[],"encrypted_content":"abc"},
            {"type":"message","id":"msg_0","role":"assistant","content":[{"type":"refusal","refusal":"No."}]}
        ])),
        Message::user_blocks(vec![Block::text("see"), Block::Image { source: picture }]),
        written("two"),
    ];
    place.reply(asked(messages)).await;
    let started = place.codex.started();
    assert_eq!(
        started[0].given(),
        [
            &said("one"),
            &message("assistant", "output_text", "Looking."),
            &json!({"type":"function_call","call_id":"c0","name":"read_file","arguments":"{\"path\":\"a\"}","namespace":"functions"}),
            &json!({"type":"function_call_output","call_id":"c0","output":"Tool error: no such file"}),
            &message("developer", "input_text", "A note."),
            &json!({"type":"reasoning","id":"rs_0","summary":[],"encrypted_content":"abc"}),
            &json!({"type":"message","id":"msg_0","role":"assistant","content":[{"type":"output_text","text":"No."}]}),
            &json!({"type":"message","role":"user","content":[
                {"type":"input_text","text":"see"},
                {"type":"input_image","image_url":"data:image/png;base64,AAAA"}
            ]}),
            &said("two"),
            &deadline(),
        ]
    );
}

#[tokio::test]
async fn results_with_pictures_and_errors_reach_the_model_as_on_the_direct_way() {
    let place = place(with_turn(a_call_and_an_answer())).await;
    let mut messages = vec![written("go")];
    messages.push(place.reply(asked(messages.clone())).await.message);
    let picture = ImageSource::Base64 {
        media_type: "image/png".into(),
        data: "AAAA".into(),
    };
    messages.push(Message::tool_results(vec![Block::ToolResult {
        call_id: "c1".into(),
        is_error: true,
        parts: vec![Part::text("broken"), Part::Image { source: picture }],
    }]));
    place.reply(asked(messages)).await;
    assert_eq!(
        place.codex.started()[0].answers(),
        [&json!({"id":0,"result":{"success":false,"contentItems":[
            {"type":"inputText","text":"Tool error: broken"},
            {"type":"inputImage","imageUrl":"data:image/png;base64,AAAA"}
        ]}})]
    );
}

#[tokio::test]
async fn a_call_that_codex_answers_itself_is_kept_and_not_run() {
    let refused = |call: &str, text: &str| json!({"type":"function_call_output","id":"fco_1","call_id":call,"output":text});
    let turn = Turn::new()
        .writes_a_call("c1", "no_such_tool", "{}")
        .counts(1_000, 10)
        .raw(refused("c1", "in Codex's own words"))
        .prints("thread/tokenUsage/updated", json!({}))
        .says(&["Sorry."])
        .counts(2_000, 20)
        .ends();
    let place = place(with_turn(turn)).await;
    let mut messages = vec![written("go")];
    let (events, reply) = place.ask(asked(messages.clone())).await;
    assert_eq!(events, ["start gpt-6.3-astra", "usage", "done"]);
    let reply = reply.unwrap();
    // The model goes on by itself, and each answer is counted as one.
    assert_eq!(reply.stop, StopReason::PauseTurn);
    assert_eq!(reply.usage.output, Some(10));
    let is_call = |block: &Block| matches!(block, Block::ToolCall { .. });
    assert!(!reply.message.blocks.iter().any(is_call));
    let wire = reply.message.origin.as_ref().unwrap().wire.clone();
    let kinds: Vec<_> = wire
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["type"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kinds, ["message", "function_call", "function_call_output"]);
    assert_eq!(wire[2]["output"], "in Codex's own words");

    messages.push(reply.message);
    let (events, reply) = place.ask(asked(messages)).await;
    assert_eq!(events[1], "text0 Sorry.");
    let reply = reply.unwrap();
    assert_eq!(reply.stop, StopReason::EndTurn);
    assert_eq!(reply.usage.output, Some(20));
    assert_eq!(place.codex.started().len(), 1);
}

#[test]
fn the_plan_has_the_mode_when_the_program_is_there() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let place = runtime.block_on(place(FakeCodex::default()));
    let with = place.provider.caps(MODEL);
    assert!(with.efforts.contains(&Effort::Persistent));
    assert!(with.persistent_without_server_tools);
    let without = place.provider.with_codex(None).caps(MODEL);
    assert!(!without.efforts.contains(&Effort::Persistent));
}

/// A helper works beside the main chat. Its program ends with its answer, and that of the chat goes on.
#[tokio::test]
async fn a_helper_has_a_program_of_its_own() {
    let answer = |text: &str| Turn::new().says(&[text]).counts(1_000, 1).ends();
    let runs = vec![
        vec![answer("One."), answer("Two.")],
        vec![answer("Of the helper.")],
    ];
    let place = place(with_runs(runs)).await;
    let mut messages = vec![written("first")];
    messages.push(place.reply(asked(messages.clone())).await.message);
    for _ in 0..2 {
        let mut request = asked(vec![written("look at it")]);
        request.channel = Channel::Needle;
        place.reply(request).await;
    }
    place
        .reply_of_openai(asked(vec![written("look")]), Channel::Needle)
        .await;
    let started = place.codex.started();
    let runs: Vec<_> = started.iter().map(Started::is_running).collect();
    assert_eq!(runs, [true, false, false]);
    messages.push(written("second"));
    let reply = place.reply(asked(messages)).await;
    assert_eq!(reply.message.blocks, [Block::text("Two.")]);
    let turns = |started: &Started| started.asked("turn/start").len();
    let turns: Vec<_> = place.codex.started().iter().map(turns).collect();
    assert_eq!(turns, [2, 1, 1]);
}

#[tokio::test]
async fn a_new_program_in_the_middle_of_a_task_does_not_tell_the_time_limit_again() {
    let answer = Turn::new().says(&["Done."]).counts(1_000, 1).ends();
    let runs = vec![vec![a_call_and_an_answer()], vec![answer]];
    let place = place(with_runs(runs)).await;
    let mut messages = vec![written("go")];
    messages.push(place.reply(asked(messages.clone())).await.message);
    messages.push(result("c1", "the file"));
    // Typed in the middle, which makes the task no longer.
    messages.push(written_at("and b.txt", WRITTEN + HOUR).with_kind(MessageKind::PunchIn));
    let mut request = asked(messages);
    request.tools.push(tool("list_files"));
    place.reply(request).await;
    let started = place.codex.started();
    assert_eq!(started.len(), 2);
    let given = started[1].given();
    let is_limit = |item: &&&Value| item.to_string().contains("It may take until");
    let limits: Vec<_> = given.iter().filter(is_limit).collect();
    assert_eq!(limits, [&&deadline()], "{given:?}");
    assert_eq!(given.last().unwrap(), &&said("and b.txt"));
}

/// One of two calls is for a tool that does not exist. Only the other one is run, and OpenAI refuses a conversation that
/// has a call without an answer.
#[tokio::test]
async fn a_call_beside_one_that_codex_answers_is_run_alone() {
    let refused = json!({"type":"function_call_output","id":"fco_2","call_id":"c2","output":"unsupported call: no_such_tool"});
    let turn = Turn::new()
        .calls("c1", "read_file", json!({"path": "a.txt"}))
        .writes_a_call("c2", "no_such_tool", "{}")
        .counts(1_000, 10)
        .raw(refused)
        .says(&["Done."])
        .counts(2_000, 20)
        .ends();
    let place = place(with_turn(turn)).await;
    let mut messages = vec![written("go")];
    let reply = place.reply(asked(messages.clone())).await;
    assert_eq!(reply.stop, StopReason::ToolUse);
    let calls = reply.message.blocks.iter().filter_map(|block| match block {
        Block::ToolCall { id, .. } => Some(id.as_str()),
        _ => None,
    });
    assert_eq!(calls.collect::<Vec<_>>(), ["c1"]);
    let wire = reply.message.origin.as_ref().unwrap().wire.clone();
    let answer = wire.as_array().unwrap().last().unwrap();
    assert_eq!(answer["call_id"], "c2");
    assert_eq!(answer["output"], "unsupported call: no_such_tool");

    messages.extend([reply.message, result("c1", "the file")]);
    let reply = place.reply(asked(messages)).await;
    assert_eq!(reply.message.blocks, [Block::text("Done.")]);
    // Neither answer is told a second time.
    let wire = reply.message.origin.unwrap().wire;
    assert_eq!(wire.as_array().unwrap().len(), 1, "{wire}");
    assert_eq!(place.codex.started().len(), 1);
}
