//! Integration tests for `gemini_agent` using `FakeGemini`. Nothing touches the real `gemini`
//! binary, network, or `~/.gemini`.

use recode_core::tool::{Effect, ToolSource};
use recode_core::{
    Block, CancellationToken, Channel, LlmError, Message, ModelRequest, Part, Provider, StopReason,
    StreamEvent, ToolSpec,
};
use recode_llm::drain_with;
use recode_llm::gemini_agent::probe::validate_probe;
use recode_llm::gemini_agent::testkit::{FakeGemini, FakeScenario};
use recode_llm::gemini_agent::{GeminiAgentConfig, GeminiAgentError, GeminiAgentProvider, probe};
use serde_json::json;

fn config_for(fake: &FakeGemini) -> GeminiAgentConfig {
    GeminiAgentConfig {
        executable: Some(fake.path().to_path_buf()),
        gemini_home: Some(fake.gemini_home().to_path_buf()),
        ..GeminiAgentConfig::default()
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
async fn probe_reads_account_metadata_without_api_key_or_tokens() {
    let fake = FakeGemini::new(FakeScenario::default());
    let res = probe(&config_for(&fake)).await.unwrap();
    assert_eq!(res.version.as_deref(), Some("0.22.0"));
    assert!(res.account.is_logged_in());
    assert_eq!(res.account.email.as_deref(), Some("person@gmail.com"));
    assert_eq!(res.account.auth_type.as_deref(), Some("oauth-personal"));
    assert!(res.models.iter().any(|m| m.value == "gemini-4-neon"));
    validate_probe(&res).unwrap();

    // Logged out is rejected cleanly.
    fake.set_scenario(FakeScenario {
        logged_in: false,
        email: None,
        auth_type: None,
        ..FakeScenario::default()
    });
    let logged_out = probe(&config_for(&fake)).await.unwrap();
    assert!(matches!(
        validate_probe(&logged_out),
        Err(GeminiAgentError::NotLoggedIn)
    ));

    // API-key-only auth is rejected with ApiKeyAuthOnly.
    fake.set_scenario(FakeScenario {
        logged_in: false,
        email: None,
        auth_type: Some("gemini-api-key".into()),
        ..FakeScenario::default()
    });
    let api_only = probe(&config_for(&fake)).await.unwrap();
    assert!(matches!(
        validate_probe(&api_only),
        Err(GeminiAgentError::ApiKeyAuthOnly)
    ));
}

#[tokio::test]
async fn text_streams_and_isolates_tools_and_api_keys() {
    let fake = FakeGemini::new(FakeScenario {
        reply_text: "COPPER-OTTER".into(),
        reported_model: "gemini-4-neon".into(),
        ..FakeScenario::default()
    });
    let provider = GeminiAgentProvider::new(config_for(&fake));
    assert_eq!(provider.family(), "gemini-agent");
    assert_eq!(provider.connection(), "gemini-agent");
    assert_eq!(provider.caps("gemini-4-neon").price, None);
    assert!(
        provider.caps("gemini-4-neon").ignores_output_cap,
        "the connection does not send max_output_tokens"
    );
    assert!(provider.caps("gemini-4-neon").tools);

    let req = ModelRequest::simple(
        "gemini-4-neon",
        Channel::Main,
        "Follow repo rules.",
        vec![Message::user("Say the marker.")],
    );
    let stream = provider
        .stream(req, CancellationToken::new())
        .await
        .unwrap();
    let mut deltas = String::new();
    let completion = drain_with(stream, |ev| {
        if let StreamEvent::Text { delta, .. } = ev {
            deltas.push_str(delta);
        }
    })
    .await
    .unwrap();

    assert_eq!(deltas, "COPPER-OTTER");
    assert_eq!(completion.stop, StopReason::EndTurn);
    assert_eq!(completion.usage.input, Some(18));
    assert_eq!(completion.usage.output, Some(9));
    assert_eq!(completion.usage.cache_read, Some(4));
    assert_eq!(completion.served_by, None);

    let runs = fake.recorded_runs();
    assert_eq!(runs.len(), 1);
    assert!(!runs[0].env.contains_key("GEMINI_API_KEY"));
    assert!(!runs[0].env.contains_key("GOOGLE_API_KEY"));
    assert!(runs[0].env.contains_key("GEMINI_SYSTEM_MD"));
    assert_eq!(
        runs[0]
            .system_settings
            .as_ref()
            .and_then(|s| s.get("tools"))
            .and_then(|t| t.get("core")),
        Some(&json!([]))
    );
    assert_eq!(runs[0].stdin_text.trim(), "Say the marker.");
}

#[tokio::test]
async fn consecutive_main_turns_resume_session_id() {
    let fake = FakeGemini::new(FakeScenario {
        session_id: "sess-xyz-9".into(),
        reply_text: "TURN_OK".into(),
        ..FakeScenario::default()
    });
    let provider = GeminiAgentProvider::new(config_for(&fake));

    let msg1 = Message::user("First prompt");
    let req1 = ModelRequest::simple(
        "gemini-4-neon",
        Channel::Main,
        "Be concise.",
        vec![msg1.clone()],
    );
    let c1 = drain_with(
        provider
            .stream(req1, CancellationToken::new())
            .await
            .unwrap(),
        |_| {},
    )
    .await
    .unwrap();

    let msg2 = Message::user("Second prompt");
    let req2 = ModelRequest::simple(
        "gemini-4-neon",
        Channel::Main,
        "Be concise.",
        vec![msg1, c1.message, msg2],
    );
    let _c2 = drain_with(
        provider
            .stream(req2, CancellationToken::new())
            .await
            .unwrap(),
        |_| {},
    )
    .await
    .unwrap();

    let runs = fake.recorded_runs();
    assert_eq!(runs.len(), 2);
    let resumed = runs
        .iter()
        .find(|r| r.args.windows(2).any(|w| w == ["--resume", "sess-xyz-9"]))
        .expect("second turn should pass --resume <session_id>");
    assert_eq!(resumed.stdin_text.trim(), "Second prompt");
}

#[tokio::test]
async fn mcp_bridge_roundtrip_delivers_tool_result_and_finishes_turn() {
    let fake = FakeGemini::new(FakeScenario {
        tool_calls: vec![("lookup_marker".into(), json!({"key": "alpha"}))],
        reply_text: "DONE".into(),
        ..FakeScenario::default()
    });
    let provider = GeminiAgentProvider::new(config_for(&fake));
    let tools = vec![sample_tool("lookup_marker")];

    let mut req1 = ModelRequest::simple(
        "gemini-4-neon",
        Channel::Main,
        "Use lookup_marker.",
        vec![Message::user("Look up alpha")],
    );
    req1.tools = tools.clone();

    let first = drain_with(
        provider
            .stream(req1.clone(), CancellationToken::new())
            .await
            .unwrap(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(first.stop, StopReason::ToolUse);
    let calls = first.message.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "lookup_marker");
    assert_eq!(calls[0].input, json!({"key": "alpha"}));

    let result_msg = Message::user_blocks(vec![Block::ToolResult {
        call_id: calls[0].id.clone(),
        is_error: false,
        parts: vec![Part::text("GOLD-CEDAR")],
    }]);
    let mut req2 = ModelRequest::simple(
        "gemini-4-neon",
        Channel::Main,
        "Use lookup_marker.",
        vec![req1.messages[0].clone(), first.message, result_msg],
    );
    req2.tools = tools;

    let second = drain_with(
        provider
            .stream(req2, CancellationToken::new())
            .await
            .unwrap(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(second.stop, StopReason::EndTurn);
    let reply = second.message.text();
    assert!(reply.contains("DONE"), "reply: {reply}");
    assert!(reply.contains("GOLD-CEDAR"), "reply: {reply}");
    assert_eq!(fake.recorded_runs().len(), 1);
}

#[tokio::test]
async fn maps_rate_limit_and_auth_errors() {
    let fake = FakeGemini::new(FakeScenario {
        error_mode: Some("rate_limit".into()),
        ..FakeScenario::default()
    });
    let provider = GeminiAgentProvider::new(config_for(&fake));
    let req = ModelRequest::simple(
        "gemini-4-neon",
        Channel::Main,
        "",
        vec![Message::user("hi")],
    );
    let err = drain_with(
        provider
            .stream(req.clone(), CancellationToken::new())
            .await
            .unwrap(),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err, LlmError::RateLimited { .. }));

    fake.set_scenario(FakeScenario {
        error_mode: Some("auth".into()),
        ..FakeScenario::default()
    });
    let err = drain_with(
        provider
            .stream(req, CancellationToken::new())
            .await
            .unwrap(),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err, LlmError::NoCredentials { .. }));
}

#[tokio::test]
async fn an_error_after_the_reply_began_is_not_free() {
    use recode_core::Coded;

    // A 429 after part of the reply streamed, from an error event or the process's stderr: the
    // reply may have been billed, so the failure's cost is unknown, not zero.
    for mode in ["quota_after_text", "eof_quota_after_text"] {
        let fake = FakeGemini::new(FakeScenario {
            error_mode: Some(mode.into()),
            ..FakeScenario::default()
        });
        let provider = GeminiAgentProvider::new(config_for(&fake));
        let req = ModelRequest::simple(
            "gemini-4-neon",
            Channel::Main,
            "",
            vec![Message::user("hi")],
        );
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
        assert!(
            matches!(err, LlmError::Stream { .. } | LlmError::Incomplete),
            "{mode}: {err:?}"
        );
        assert_eq!(err.failure_cost_micro_usd(), None, "{mode}: {err:?}");
        assert!(!err.retryable(), "{mode}: {err:?}");
    }
}

/// A rewritten history (unplugged mode's comp) is not resumed: `--resume` would keep the old
/// conversation the CLI stored. A fresh session is sent the history as it now is.
#[tokio::test]
async fn a_rewritten_history_starts_a_fresh_session_instead_of_resuming() {
    let fake = FakeGemini::new(FakeScenario {
        session_id: "sess-old".into(),
        reply_text: "TURN_OK".into(),
        ..FakeScenario::default()
    });
    let provider = GeminiAgentProvider::new(config_for(&fake));
    let req1 = ModelRequest::simple(
        "gemini-4-neon",
        Channel::Main,
        "Be concise.",
        vec![Message::user("First ORIGINAL-LONG-TEXT")],
    );
    let c1 = drain_with(
        provider
            .stream(req1, CancellationToken::new())
            .await
            .unwrap(),
        |_| {},
    )
    .await
    .unwrap();
    let req2 = ModelRequest::simple(
        "gemini-4-neon",
        Channel::Main,
        "Be concise.",
        vec![
            Message::user("First EDITED-SHORT"),
            c1.message,
            Message::user("Second prompt"),
        ],
    );
    drain_with(
        provider
            .stream(req2, CancellationToken::new())
            .await
            .unwrap(),
        |_| {},
    )
    .await
    .unwrap();

    let runs = fake.recorded_runs();
    assert_eq!(runs.len(), 2);
    assert!(
        runs.iter().all(|r| !r.args.iter().any(|a| a == "--resume")),
        "an edited history must not resume the stored session"
    );
    let fresh = runs
        .iter()
        .find(|r| r.stdin_text.contains("Second prompt"))
        .expect("the second run was sent the new prompt");
    assert!(
        fresh.stdin_text.contains("EDITED-SHORT"),
        "{}",
        fresh.stdin_text
    );
    assert!(
        !fresh.stdin_text.contains("ORIGINAL-LONG-TEXT"),
        "{}",
        fresh.stdin_text
    );
}
