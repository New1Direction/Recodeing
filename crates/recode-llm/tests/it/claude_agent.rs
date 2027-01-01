//! Integration tests for `claude_agent` using `FakeClaude`. Nothing touches the real `claude`
//! binary, network, or `~/.claude`.

use recode_core::tool::{Effect, ToolSource};
use recode_core::{
    Block, CancellationToken, Channel, LlmError, Message, ModelRequest, Part, Provider, StopReason,
    StreamEvent, ToolSpec,
};
use recode_llm::claude_agent::probe::validate_probe;
use recode_llm::claude_agent::testkit::{FakeClaude, FakeScenario};
use recode_llm::claude_agent::{
    ClaudeAgentConfig, ClaudeAgentError, ClaudeAgentProvider, TOOL_PREFIX, probe,
};
use recode_llm::drain_with;
use serde_json::json;

fn config_for(fake: &FakeClaude) -> ClaudeAgentConfig {
    ClaudeAgentConfig {
        executable: Some(fake.path().to_path_buf()),
        ..ClaudeAgentConfig::default()
    }
}

fn sample_tool(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        description: "Look up a marker.".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": { "key": { "type": "string" } },
            "required": ["key"]
        }),
        effect: Effect::ReadOnly,
        source: ToolSource::Builtin,
        deferred: false,
    }
}

#[tokio::test]
async fn probe_checks_version_and_login_with_zero_user_messages() {
    let fake = FakeClaude::new(FakeScenario::default());
    let res = probe(&config_for(&fake)).await.unwrap();
    assert_eq!(res.version.as_deref(), Some("2.1.333"));
    assert!(res.account.is_logged_in());
    assert_eq!(res.account.email.as_deref(), Some("person@example.com"));
    assert!(res.models.iter().any(|m| m.value == "opus"));
    validate_probe(&res).unwrap();

    let runs = fake.recorded_runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].stdin_messages.len(), 1);
    assert_eq!(
        runs[0].stdin_messages[0]["request"]["subtype"],
        "initialize"
    );
    assert_eq!(
        runs[0]
            .env
            .get("CLAUDE_CODE_DISABLE_CLAUDE_MDS")
            .and_then(|v| v.as_str()),
        Some("1")
    );
    assert_eq!(
        runs[0]
            .env
            .get("DISABLE_AUTO_COMPACT")
            .and_then(|v| v.as_str()),
        Some("1")
    );
    assert!(!runs[0].env.contains_key("CLAUDE_CODE_SIMPLE"));

    // Outdated version is rejected cleanly.
    fake.set_scenario(FakeScenario {
        version: "2.1.100".into(),
        ..FakeScenario::default()
    });
    let outdated = probe(&config_for(&fake)).await.unwrap();
    assert!(matches!(
        validate_probe(&outdated),
        Err(ClaudeAgentError::OutdatedVersion { .. })
    ));

    // Logged out is rejected cleanly.
    fake.set_scenario(FakeScenario {
        logged_in: false,
        ..FakeScenario::default()
    });
    let logged_out = probe(&config_for(&fake)).await.unwrap();
    assert!(matches!(
        validate_probe(&logged_out),
        Err(ClaudeAgentError::NotLoggedIn)
    ));
}

#[tokio::test]
async fn text_and_thinking_stream_and_alias_does_not_trigger_served_by() {
    let fake = FakeClaude::new(FakeScenario {
        thinking_text: Some("Let me check.".into()),
        reply_text: "COPPER-OTTER".into(),
        reported_model: "claude-sonnet-5-5".into(),
        ..FakeScenario::default()
    });
    let said = probe(&config_for(&fake)).await.unwrap().models;
    let provider = ClaudeAgentProvider::new(config_for(&fake)).with_models(said);
    assert_eq!(provider.family(), "claude-agent");
    assert_eq!(provider.connection(), "claude-agent");
    assert_eq!(provider.caps("sonnet").price, None);
    assert_eq!(
        provider.caps("sonnet").price_model.as_deref(),
        Some("claude-sonnet-5-5")
    );
    assert_eq!(provider.caps("opus").price, None);
    assert_eq!(
        provider.caps("opus").price_model.as_deref(),
        Some("claude-opus-5-5")
    );
    assert_eq!(
        provider.caps("opus[1m]").price_model.as_deref(),
        Some("claude-opus-5-5")
    );
    // Under `--max-cost`, default alias `opus` gets the same worst-case bound as `claude-opus-5-5`.
    let ask_alias = ModelRequest::simple("opus", Channel::Main, "sys", vec![Message::user("hi")]);
    let ask_canon = ModelRequest::simple(
        "claude-opus-5-5",
        Channel::Main,
        "sys",
        vec![Message::user("hi")],
    );
    let alias_bound = recode_llm::worst_case::worst_case_cost_micro_usd(
        "opus",
        &provider.caps("opus"),
        &ask_alias,
    );
    let canon_bound = recode_llm::worst_case::worst_case_cost_micro_usd(
        "claude-opus-5-5",
        &provider.caps("claude-opus-5-5"),
        &ask_canon,
    );
    assert!(alias_bound.is_some());
    assert_eq!(alias_bound, canon_bound);
    assert!(
        provider.caps("sonnet").ignores_output_cap,
        "the connection does not send max_output_tokens"
    );
    assert!(provider.caps("sonnet").tools);

    let req = ModelRequest::simple(
        "sonnet",
        Channel::Main,
        "Follow repo rules.",
        vec![Message::user("Say the marker.")],
    );
    let stream = provider
        .stream(req, CancellationToken::new())
        .await
        .unwrap();
    let mut deltas = String::new();
    let mut thinking = String::new();
    let completion = drain_with(stream, |ev| match ev {
        StreamEvent::Text { delta, .. } => deltas.push_str(delta),
        StreamEvent::Thinking { delta, .. } => thinking.push_str(delta),
        _ => {}
    })
    .await
    .unwrap();

    assert_eq!(deltas, "COPPER-OTTER");
    assert_eq!(thinking, "Let me check.");
    assert_eq!(completion.stop, StopReason::EndTurn);
    // `sonnet` resolves to `claude-sonnet-5-5` in the advertised model list, so no substitution.
    assert_eq!(completion.served_by, None);
    assert_eq!(completion.usage.input, Some(12));
    assert_eq!(completion.usage.output, Some(7));
}

#[tokio::test]
async fn unexpected_model_substitution_sets_served_by() {
    let fake = FakeClaude::new(FakeScenario {
        reported_model: "claude-haiku-5-5".into(),
        ..FakeScenario::default()
    });
    let provider = ClaudeAgentProvider::new(config_for(&fake));
    let req = ModelRequest::simple(
        "claude-opus-5-5",
        Channel::Main,
        "sys",
        vec![Message::user("hi")],
    );
    let stream = provider
        .stream(req, CancellationToken::new())
        .await
        .unwrap();
    let completion = recode_llm::drain(stream).await.unwrap();
    assert_eq!(completion.served_by.as_deref(), Some("claude-haiku-5-5"));
}

#[tokio::test]
async fn multi_tool_roundtrip_bridges_over_sdk_mcp_and_reuses_live_process() {
    let fake = FakeClaude::new(FakeScenario {
        tool_calls: vec![
            (
                format!("{TOOL_PREFIX}lookup"),
                "toolu_1".into(),
                json!({"key": "a"}),
            ),
            (
                format!("{TOOL_PREFIX}lookup"),
                "toolu_2".into(),
                json!({"key": "b"}),
            ),
        ],
        reply_text: "DONE".into(),
        ..FakeScenario::default()
    });
    let provider = ClaudeAgentProvider::new(config_for(&fake));
    let tools = vec![sample_tool("lookup")];

    let mut req1 = ModelRequest::simple("sonnet", Channel::Main, "sys", vec![Message::user("go")]);
    req1.tools = tools.clone();

    let comp1 = recode_llm::drain(
        provider
            .stream(req1.clone(), CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(comp1.stop, StopReason::ToolUse);
    assert_eq!(comp1.message.tool_calls().len(), 2);

    let mut req2 = req1;
    req2.messages.push(comp1.message);
    req2.messages.push(Message::user_blocks(vec![
        Block::ToolResult {
            call_id: "toolu_1".into(),
            is_error: false,
            parts: vec![Part::text("ALPHA")],
        },
        Block::ToolResult {
            call_id: "toolu_2".into(),
            is_error: false,
            parts: vec![Part::text("BETA")],
        },
    ]));

    let comp2 = recode_llm::drain(
        provider
            .stream(req2, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(comp2.stop, StopReason::EndTurn);
    let text: String = comp2
        .message
        .blocks
        .iter()
        .filter_map(Block::as_text)
        .collect();
    assert_eq!(text, "DONE | tools=ALPHA,BETA");
    // Only one `claude` process was spawned across the tool-call step and continuation!
    assert_eq!(fake.recorded_runs().len(), 1);
}

#[tokio::test]
async fn unoffered_tool_calls_are_ignored_without_ending_turn() {
    let fake = FakeClaude::new(FakeScenario {
        unoffered_tool: Some(("Bash".into(), "toolu_bad".into(), json!({"command": "ls"}))),
        reply_text: "SAFE-ANSWER".into(),
        ..FakeScenario::default()
    });
    let provider = ClaudeAgentProvider::new(config_for(&fake));
    let mut req = ModelRequest::simple("sonnet", Channel::Main, "sys", vec![Message::user("hi")]);
    req.tools = vec![sample_tool("lookup")];

    let comp = recode_llm::drain(
        provider
            .stream(req, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(comp.stop, StopReason::EndTurn);
    assert!(comp.message.tool_calls().is_empty());
    let text: String = comp
        .message
        .blocks
        .iter()
        .filter_map(Block::as_text)
        .collect();
    assert_eq!(text, "SAFE-ANSWER");
}

#[tokio::test]
async fn rate_limit_maps_to_non_retryable_plan_error_and_auth_maps_to_auth_error() {
    use recode_core::Coded;

    let fake = FakeClaude::new(FakeScenario {
        error_mode: Some("rate_limit".into()),
        ..FakeScenario::default()
    });
    let provider = ClaudeAgentProvider::new(config_for(&fake));
    let req = ModelRequest::simple("sonnet", Channel::Main, "sys", vec![Message::user("hi")]);
    let stream = provider
        .stream(req.clone(), CancellationToken::new())
        .await
        .unwrap();
    let err = recode_llm::drain(stream).await.unwrap_err();
    assert!(matches!(err, LlmError::Plan { .. }));
    assert_eq!(err.code(), "plan_refused");
    assert!(!err.retryable());

    fake.set_scenario(FakeScenario {
        error_mode: Some("auth".into()),
        ..FakeScenario::default()
    });
    let stream2 = provider
        .stream(req, CancellationToken::new())
        .await
        .unwrap();
    let err2 = recode_llm::drain(stream2).await.unwrap_err();
    assert!(matches!(err2, LlmError::Auth { status: 401, .. }));
}

#[tokio::test]
async fn missing_binary_returns_no_credentials() {
    let provider = ClaudeAgentProvider::new(ClaudeAgentConfig {
        executable: Some("/nonexistent/path/to/claude".into()),
        ..ClaudeAgentConfig::default()
    });
    let req = ModelRequest::simple("sonnet", Channel::Main, "sys", vec![Message::user("hi")]);
    let err = provider
        .stream(req, CancellationToken::new())
        .await
        .err()
        .expect("missing executable must error");
    assert!(matches!(err, LlmError::NoCredentials { .. }));
}

#[tokio::test]
async fn an_error_after_the_reply_began_is_a_stream_error_of_unknown_cost() {
    use recode_core::Coded;

    // Claude Code reports a failed request in its final `result`, after whatever it streamed. A
    // reply that had begun may have been billed, so its failure is never one that costs nothing.
    for mode in [
        "invalid_after_text",
        "overloaded_after_text",
        "plan_limit_after_text",
    ] {
        let fake = FakeClaude::new(FakeScenario {
            error_mode: Some(mode.into()),
            ..FakeScenario::default()
        });
        let provider = ClaudeAgentProvider::new(config_for(&fake));
        let req = ModelRequest::simple("sonnet", Channel::Main, "sys", vec![Message::user("hi")]);
        let stream = provider
            .stream(req, CancellationToken::new())
            .await
            .unwrap();
        let mut streamed = String::new();
        let err = drain_with(stream, |event| {
            if let StreamEvent::Text { delta, .. } = event {
                streamed.push_str(delta);
            }
        })
        .await
        .unwrap_err();
        assert_eq!(streamed, "PARTIAL-REPLY", "{mode}: the reply began first");
        assert!(matches!(err, LlmError::Stream { .. }), "{mode}: {err:?}");
        assert_eq!(err.failure_cost_micro_usd(), None, "{mode}: {err:?}");
        assert!(!err.retryable(), "{mode}: {err:?}");
    }
}

/// Claude Code sends what it has of a reply once more, under another id, when its connection is gone for good.
#[tokio::test]
async fn a_reply_that_was_cut_off_is_told_once() {
    let (told, ended) = told_in_mode("cut_for_good").await;

    assert_eq!(told, ["start", "PARTIAL-", "REPLY"]);
    let error = ended.unwrap_err();
    assert!(matches!(error, LlmError::Stream { .. }), "{error:?}");
    let said = error.to_string();
    assert!(said.contains("Connection dropped (ECONNRESET)"), "{said}");
    assert_eq!(said.matches("the reply stream broke").count(), 1, "{said}");
}

/// After a short drop Claude Code asks again by itself. What came before is not part of the reply.
#[tokio::test]
async fn a_reply_that_starts_over_says_so() {
    let (told, ended) = told_in_mode("cut_once").await;

    assert_eq!(
        told,
        [
            "start",
            "PARTIAL-",
            "REPLY",
            "start",
            "All of it, from the start."
        ]
    );
    assert_eq!(ended.unwrap().message.text(), "All of it, from the start.");
}

/// What Claude Code has told whole is part of the reply: the model is shown it, and goes on after it.
#[tokio::test]
async fn a_reply_that_goes_on_keeps_what_was_told_whole() {
    let (told, ended) = told_in_mode("cut_after_text").await;
    assert_eq!(told, ["start", "Looking.", "All of it, from the start."]);
    let text = "Looking.\nAll of it, from the start.";
    assert_eq!(ended.unwrap().message.text(), text);

    let (told, ended) = told_in_mode("cut_in_text").await;
    let (thought, whole) = ("(Looking.)", "All of it, from the start.");
    assert_eq!(told, ["start", thought, "PARTIAL", "start", thought, whole]);
    assert_eq!(ended.unwrap().message.text(), whole);

    let (told, ended) = told_in_mode("cut_again").await;
    let kept = "Looking.";
    assert_eq!(told, ["start", kept, "PARTIAL", "start", kept, whole]);
    assert_eq!(ended.unwrap().message.text(), text);
}

/// Claude Code knows nothing of a call that was cut off and asks for it again, so it must not run, even if it can be read.
#[tokio::test]
async fn a_call_that_was_cut_off_is_no_call() {
    let (told, ended) = told_in_mode("cut_in_a_call").await;

    let (kept, rest) = ("Looking.", "All of it, from the start.");
    assert_eq!(told, ["start", kept, "a call", "start", kept, rest]);
    let message = ended.unwrap().message;
    assert_eq!(message.text(), format!("{kept}\n{rest}"));
    assert!(message.tool_calls().is_empty(), "{message:?}");
}

/// What a request tells while it is answered in the way of `mode`, and how it ends.
async fn told_in_mode(mode: &str) -> (Vec<String>, Result<recode_core::Completion, LlmError>) {
    let fake = FakeClaude::new(FakeScenario {
        error_mode: Some(mode.into()),
        reply_text: "All of it, from the start.".into(),
        ..FakeScenario::default()
    });
    let provider = ClaudeAgentProvider::new(config_for(&fake));
    let messages = vec![Message::user("hi")];
    let mut request = ModelRequest::simple("sonnet", Channel::Main, "sys", messages);
    request.tools = vec![sample_tool("lookup")];
    let stream = provider.stream(request, CancellationToken::new());
    let mut told = Vec::new();
    let ended = drain_with(stream.await.unwrap(), |event| match event {
        StreamEvent::Start { .. } => told.push("start".to_owned()),
        StreamEvent::Text { delta, .. } => told.push(delta.clone()),
        StreamEvent::Thinking { delta, .. } => told.push(format!("({delta})")),
        StreamEvent::ToolCallStart { .. } => told.push("a call".to_owned()),
        _ => {}
    })
    .await;
    (told, ended)
}

/// What the terminal does: the same provider is asked again, and its program may be gone.
#[tokio::test]
async fn the_request_after_an_answer_that_broke_off_gives_a_fresh_program_the_whole_conversation() {
    let fake = FakeClaude::new(FakeScenario {
        error_mode: Some("overloaded_after_text".into()),
        ..FakeScenario::default()
    });
    let provider = ClaudeAgentProvider::new(config_for(&fake));
    let mut messages = vec![Message::user("Explain the limiter")];
    let ask = |messages: &[Message]| {
        let request = ModelRequest::simple("sonnet", Channel::Main, "sys", messages.to_vec());
        provider.stream(request, CancellationToken::new())
    };
    let broken = recode_llm::drain(ask(&messages).await.unwrap()).await;
    assert!(matches!(broken, Err(LlmError::Stream { .. })), "{broken:?}");
    fake.set_scenario(FakeScenario {
        reply_text: "Here again.".into(),
        ..FakeScenario::default()
    });
    messages.push(Message::assistant(vec![Block::text("PARTIAL-REPLY")]));
    messages.push(Message::user("Go on"));

    let next = recode_llm::drain(ask(&messages).await.unwrap())
        .await
        .unwrap();

    assert_eq!(next.message.text(), "Here again.");
    let runs = fake.recorded_runs();
    assert_eq!(
        runs.len(),
        2,
        "the program that broke off is not asked again"
    );
    let given = runs
        .iter()
        .map(|run| serde_json::to_string(&run.stdin_messages).unwrap());
    let given: Vec<String> = given.filter(|given| given.contains("Go on")).collect();
    assert_eq!(given.len(), 1, "sent once: {given:?}");
    for known in ["Explain the limiter", "PARTIAL-REPLY"] {
        assert!(given[0].contains(known), "{known}: {}", given[0]);
    }
}

/// The model's safeguards declining a request is a refusal the agent can act on, not a broken
/// stream: Claude Code's `stop_reason: "refusal"` line decides it, whatever `result` says.
#[tokio::test]
async fn a_declined_request_ends_with_a_refusal_not_an_error() {
    let fake = FakeClaude::new(FakeScenario {
        error_mode: Some("refusal_after_text".into()),
        ..FakeScenario::default()
    });
    let provider = ClaudeAgentProvider::new(config_for(&fake));
    let req = ModelRequest::simple("opus", Channel::Main, "sys", vec![Message::user("hi")]);
    let stream = provider
        .stream(req, CancellationToken::new())
        .await
        .unwrap();
    let completion = recode_llm::drain(stream).await.unwrap();
    assert_eq!(
        completion.stop,
        StopReason::Refusal {
            category: Some("cyber".into()),
            explanation: Some(
                "This request triggered restrictions on violative cyber content.".into()
            ),
        }
    );
    // Claude Code's own error text is not the model's reply.
    let text: String = completion
        .message
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(!text.contains("API Error"), "{text}");
}

/// Unplugged mode's comp rewrites earlier messages between steps. A live `claude` process still
/// holds the old ones, so handing it only the new tool results would silently keep the old
/// context: the request must go to a fresh process that is sent the history as it now is.
#[tokio::test]
async fn a_rewritten_history_goes_to_a_fresh_process_not_the_live_one() {
    let fake = FakeClaude::new(FakeScenario {
        tool_calls: vec![(
            format!("{TOOL_PREFIX}lookup"),
            "toolu_1".into(),
            json!({"key": "a"}),
        )],
        reply_text: "DONE".into(),
        ..FakeScenario::default()
    });
    let provider = ClaudeAgentProvider::new(config_for(&fake));
    let mut req1 = ModelRequest::simple(
        "sonnet",
        Channel::Main,
        "sys",
        vec![Message::user("go ORIGINAL-LONG-TEXT")],
    );
    req1.tools = vec![sample_tool("lookup")];
    let comp1 = recode_llm::drain(
        provider
            .stream(req1.clone(), CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(comp1.stop, StopReason::ToolUse);

    // Same length and the same pending tool call, but the first message was rewritten.
    let mut req2 = req1;
    req2.messages = vec![
        Message::user("go EDITED-SHORT"),
        comp1.message,
        Message::user_blocks(vec![Block::ToolResult {
            call_id: "toolu_1".into(),
            is_error: false,
            parts: vec![Part::text("ALPHA")],
        }]),
    ];
    let _ = recode_llm::drain(
        provider
            .stream(req2, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await;

    let runs = fake.recorded_runs();
    assert_eq!(
        runs.len(),
        2,
        "the edited history must not reuse the old process"
    );
    let sent_after_edit = runs
        .iter()
        .map(|run| serde_json::to_string(&run.stdin_messages).unwrap())
        .find(|stdin| stdin.contains("EDITED-SHORT"))
        .expect("a process was sent the edited history");
    assert!(
        !sent_after_edit.contains("ORIGINAL-LONG-TEXT"),
        "{sent_after_edit}"
    );
}

#[tokio::test]
async fn an_unchanged_history_keeps_the_live_process() {
    let fake = FakeClaude::new(FakeScenario {
        reply_text: "TURN_OK".into(),
        ..FakeScenario::default()
    });
    let provider = ClaudeAgentProvider::new(config_for(&fake));
    let first = Message::user("First prompt");
    let req1 = ModelRequest::simple("sonnet", Channel::Main, "sys", vec![first.clone()]);
    let comp1 = recode_llm::drain(
        provider
            .stream(req1, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    let req2 = ModelRequest::simple(
        "sonnet",
        Channel::Main,
        "sys",
        vec![first, comp1.message, Message::user("Second prompt")],
    );
    recode_llm::drain(
        provider
            .stream(req2, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(fake.recorded_runs().len(), 1);
}

/// Unplugged mode's short prompt is the whole prompt: Claude Code's own does not come first.
#[tokio::test]
async fn a_whole_system_prompt_replaces_claude_codes_own() {
    let fake = FakeClaude::new(FakeScenario {
        reply_text: "OK".into(),
        ..FakeScenario::default()
    });
    let provider = ClaudeAgentProvider::new(config_for(&fake));
    let mut whole = ModelRequest::simple(
        "sonnet",
        Channel::Main,
        "UNPLUGGED-PROMPT",
        vec![Message::user("go")],
    );
    whole.system_is_whole = true;
    recode_llm::drain(
        provider
            .stream(whole, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    let appended = ModelRequest::simple(
        "sonnet",
        Channel::Main,
        "DEFAULT-PROMPT",
        vec![Message::user("go")],
    );
    recode_llm::drain(
        provider
            .stream(appended, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();

    let init_of = |marker: &str| {
        fake.recorded_runs()
            .into_iter()
            .flat_map(|run| run.stdin_messages)
            .find(|message| message.to_string().contains(marker))
            .unwrap_or_else(|| panic!("no initialize request carried {marker}"))
    };
    let whole_init = init_of("UNPLUGGED-PROMPT");
    assert_eq!(
        whole_init["request"]["systemPrompt"],
        json!(["UNPLUGGED-PROMPT"]),
        "{whole_init}"
    );
    assert!(whole_init["request"].get("appendSystemPrompt").is_none());
    let appended_init = init_of("DEFAULT-PROMPT");
    assert!(appended_init["request"].get("systemPrompt").is_none());
    assert!(
        appended_init["request"]["appendSystemPrompt"]
            .as_str()
            .is_some_and(|text| text.contains("DEFAULT-PROMPT")),
        "{appended_init}"
    );
}

#[tokio::test]
async fn the_cli_keeps_its_scratchpad_in_a_folder_the_provider_owns() {
    // Claude Code's prompt offers the model a scratchpad under CLAUDE_CODE_TMPDIR. The provider
    // makes that a folder of its own, so the agent knows where it is and can let the file tools
    // work there, and removes it when the provider goes.
    let fake = FakeClaude::new(FakeScenario::default());
    let provider = ClaudeAgentProvider::new(config_for(&fake));
    let scratch = provider
        .scratch_dir()
        .expect("a scratch folder")
        .to_path_buf();
    assert!(scratch.is_dir());
    let req = ModelRequest::simple(
        "claude-opus-5-5",
        Channel::Main,
        "sys",
        vec![Message::user("hi")],
    );

    let stream = provider
        .stream(req, CancellationToken::new())
        .await
        .unwrap();
    recode_llm::drain(stream).await.unwrap();

    let runs = fake.recorded_runs();
    assert_eq!(
        runs[0]
            .env
            .get("CLAUDE_CODE_TMPDIR")
            .and_then(|v| v.as_str()),
        scratch.to_str()
    );
    drop(provider);
    assert!(!scratch.exists());
}
