//! Unit tests of whole turns: notes, the search helper, compaction, checkpoints and the Second Ear.

use crate::*;

#[tokio::test]
async fn notes_survive_compaction_and_redact_secrets() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "notes",
                serde_json::json!({"action": "write", "content": "Goal: fix parser"}),
            ),
            MockStep::tool(
                "notes",
                serde_json::json!({"action": "append", "content": "Next: run tests"}),
            ),
            MockStep::tool("notes", serde_json::json!({"action": "read"})),
            MockStep::text("Working."),
            MockStep::text("Goal: fix parser\nNext: run tests"),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "model", &root, temp.path()).unwrap();
    agent.turn("Start task", |_| {}).await.unwrap();
    assert!(agent.notes.lock().unwrap().contains("Goal: fix parser"));

    let cancel = CancellationToken::new();
    agent.auto_compact(50_000, &cancel).await.unwrap();
    let combined: String = agent
        .messages
        .iter()
        .map(|m| m.text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        combined.contains("[Recodeing preserved notes]"),
        "{combined}"
    );
    assert!(combined.contains("Goal: fix parser"), "{combined}");
    assert!(combined.contains("Next: run tests"), "{combined}");

    // Direct redaction check without sending a credential through ModelRequest history.
    let secret_call = ToolCall {
        id: "n_sec".into(),
        name: "notes".into(),
        input: serde_json::json!({
            "action": "write",
            "content": "token=sk-ant-api03-123456789012345678901234567890"
        }),
    };
    let mut noop = |_: &Question| unreachable!();
    let out = agent
        .call_notes(&secret_call, &notes_spec(), (false, None), &mut noop, None)
        .await
        .unwrap();
    assert!(!out.is_error, "{}", out.text());
    assert_eq!(out.data["redacted"], true);
    assert!(!agent.notes.lock().unwrap().contains("sk-ant-api03"));
}

#[tokio::test]
async fn search_subagent_returns_conclusions_without_copy_and_blocks_writes_and_secrets() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("src/engine.rs"),
        "pub fn target_entry() -> u32 { 42 }\n",
    )
    .unwrap();
    std::fs::write(root.join(".env"), "API_KEY=secretvalue\n").unwrap();
    let root = root.canonicalize().unwrap();

    let sub_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "search_code",
                serde_json::json!({"pattern": "target_entry", "path": "src"}),
            ),
            MockStep::tool("read_file", serde_json::json!({"path": ".env"})),
            MockStep::tool(
                "write_file",
                serde_json::json!({"path": "src/evil.rs", "content": "nope"}),
            ),
            MockStep::text("Conclusion: `target_entry` is defined in src/engine.rs:1."),
        ],
    ));
    let main_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "search_subagent",
                serde_json::json!({"question": "Where is target_entry defined?", "path": "src", "max_steps": 4}),
            ),
            MockStep::text("Found it."),
        ],
    ));
    let mut agent = Agent::new(main_provider.clone(), "model", &root, temp.path()).unwrap();
    agent.set_delegate_backend(sub_provider.clone(), "sub-model");
    agent.turn("Find target_entry", |_| {}).await.unwrap();

    assert!(
        !root.join("src/evil.rs").exists(),
        "search_subagent must not allow writes"
    );
    // Subagent saw only read-only tools (never write_file / patch / execute_command).
    let sub_requests = sub_provider.requests();
    let sub_tools: Vec<&str> = sub_requests[0]
        .tools
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    assert!(!sub_tools.contains(&"write_file"));
    assert!(!sub_tools.contains(&"patch"));
    assert!(!sub_tools.contains(&"search_subagent"));

    // .env read and write_file attempt inside subagent must both fail.
    let env_res = &sub_requests[2].messages.last().unwrap().blocks[0];
    assert!(matches!(env_res, Block::ToolResult { is_error: true, .. }));
    let write_res = &sub_requests[3].messages.last().unwrap().blocks[0];
    assert!(matches!(
        write_res,
        Block::ToolResult { is_error: true, .. }
    ));

    // Parent received only the concise conclusion.
    let main_requests = main_provider.requests();
    let parent_res = &main_requests[1].messages.last().unwrap().blocks[0];
    let parent_text = match parent_res {
        Block::ToolResult {
            is_error: false,
            parts,
            ..
        } => parts
            .iter()
            .filter_map(|p| match p {
                Part::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => panic!("unexpected parent tool result: {other:?}"),
    };
    assert!(parent_text.contains("src/engine.rs:1"), "{parent_text}");
}

#[tokio::test]
async fn ultraspeed_prefix_is_cache_stable_and_appends_directive() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "main-model", &root, temp.path()).unwrap();
    agent.set_ultraspeed(true);
    agent.turn("hello", |_| {}).await.unwrap();

    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].system.is_empty());
    assert!(
        requests[0].system.iter().all(|part| part.cache),
        "every system prefix part must keep cache=true for prompt caching"
    );
    assert!(
        requests[0]
            .system
            .iter()
            .any(|part| part.text.contains("UltraSpeed mode is active")),
        "ultraspeed directive missing from system prompt"
    );
}

#[tokio::test]
async fn every_normal_run_is_told_to_batch_and_the_advice_names_only_offered_tools() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "main-model", &root, temp.path()).unwrap();
    agent.turn("hello", |_| {}).await.unwrap();

    let requests = provider.requests();
    let advice = requests[0]
        .system
        .iter()
        .find(|part| part.text.contains("costs a model turn"))
        .expect("a normal run without --ultraspeed must still be told to batch tool calls");
    assert!(
        advice.cache,
        "the advice must keep the prompt prefix cacheable"
    );
    let offered: Vec<&str> = requests[0].tools.iter().map(|t| t.name.as_str()).collect();
    // The old UltraSpeed text named `search_files`, a tool that does not exist.
    for name in [
        "read_file",
        "search_code",
        "list_files",
        "find_files",
        "execute_command",
    ] {
        assert!(advice.text.contains(name), "the advice should name {name}");
        assert!(
            offered.contains(&name),
            "the advice names {name}, which is not offered: {offered:?}"
        );
    }
    assert!(!advice.text.contains("search_files"));
}

#[tokio::test]
async fn a_turn_can_take_more_than_twenty_model_requests() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.txt"), "a").unwrap();
    let root = root.canonicalize().unwrap();
    let mut steps: Vec<_> = (0..30)
        .map(|_| MockStep::tool("read_file", serde_json::json!({"path": "a.txt"})))
        .collect();
    steps.push(MockStep::text("Done."));
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "main-model", &root, temp.path()).unwrap();
    agent.turn("read it often", |_| {}).await.unwrap();
    assert_eq!(provider.requests().len(), 31);
}

#[tokio::test]
async fn a_chosen_effort_is_sent_with_every_request_and_none_leaves_the_default() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let effort_sent = async |effort: Option<recode_core::Effort>| {
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool("list_files", serde_json::json!({"path": "."})),
                MockStep::text("Done."),
            ],
        ));
        let mut agent = Agent::new(provider.clone(), "main-model", &root, temp.path()).unwrap();
        agent.set_effort(effort);
        agent.turn("hello", |_| {}).await.unwrap();
        provider
            .requests()
            .iter()
            .map(|r| r.effort)
            .collect::<Vec<_>>()
    };

    let high = Some(recode_core::Effort::High);
    assert_eq!(effort_sent(high).await, vec![high, high]);
    assert_eq!(effort_sent(None).await, vec![None, None]);
}

#[tokio::test]
async fn chat_visuals_guidance_is_sent_only_when_the_front_end_draws_them() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let sends_guidance = async |enabled: bool| {
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![MockStep::text("Done.")],
        ));
        let mut agent = Agent::new(provider.clone(), "main-model", &root, temp.path()).unwrap();
        agent.set_chat_visuals(enabled);
        agent.turn("hello", |_| {}).await.unwrap();
        let requests = provider.requests();
        assert!(requests[0].system.iter().all(|part| part.cache));
        requests[0]
            .system
            .iter()
            .any(|part| part.text == CHAT_VISUALS_GUIDANCE)
    };
    assert!(sends_guidance(true).await, "the dashboard's agent is told");
    assert!(!sends_guidance(false).await, "other front ends are not");
    for format in ["```chart", "```mermaid", "```timeline"] {
        assert!(CHAT_VISUALS_GUIDANCE.contains(format), "{format}");
    }
    assert!(
        CHAT_VISUALS_GUIDANCE.len() < 600,
        "the guidance stays short"
    );
}

#[tokio::test]
async fn a_compaction_summary_counts_toward_the_spend_ceiling_and_is_refused_at_it() {
    use recode_llm::{MockProvider, MockScript, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    // Input is free and output costs a micro-dollar a token, so a request's worst case is its
    // output cap: 1,024 for the turn, 4,096 for a summary. Each step reports 100 out: 100.
    let costs_200 = |step: MockStep| {
        step.with_usage(recode_core::Usage {
            input: Some(100),
            output: Some(100),
            ..recode_core::Usage::default()
        })
    };
    let mut script = MockScript::new().with_caps(recode_core::ModelCaps {
        price: Some(recode_core::model::Price {
            input: 0,
            output: 1_000_000,
            cache_read: 0,
            cache_write: 0,
        }),
        ..recode_core::ModelCaps::default()
    });
    script.steps = vec![
        costs_200(MockStep::text("Turn reply.")),
        costs_200(MockStep::text("Compacted summary.")),
        costs_200(MockStep::text("Not sent.")),
    ];
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider.clone(), "model", &root, temp.path()).unwrap();
    agent.set_bounce(recode_core::config::BounceSettings {
        enabled: true,
        threshold_percent: 90,
        mode: recode_core::config::BounceMode::Llm,
    });
    agent.set_budget(Arc::new(
        budget::RunBudget::new(budget::RunLimits {
            max_requests: 10,
            output_per_request: 1024,
            max_requested_output: None,
        })
        .unwrap()
        .with_spend_limit(Some(4_196))
        .unwrap(),
    ));
    let cancel = CancellationToken::new();

    agent.turn("First prompt", |_| {}).await.unwrap();
    // 100 spent and a summary of at most 4,096 fit in 4,196; with 200 spent, the next does not.
    agent.auto_compact(10_000, &cancel).await.unwrap();
    let refused = agent.auto_compact(10_000, &cancel).await.unwrap_err();

    assert_eq!(refused.code(), "spend_limit", "{refused}");
    assert_eq!(
        provider.requests().len(),
        2,
        "the third summary was never sent"
    );
}

#[tokio::test]
async fn auto_compact_routes_through_fast_delegate_backend_when_configured() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();

    let main_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Turn reply.")],
    ));
    let fast_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Compacted summary.")],
    ));
    let mut agent = Agent::new(main_provider.clone(), "slow-model", &root, temp.path()).unwrap();
    agent.set_delegate_backend(fast_provider.clone(), "fast-haiku");
    agent.set_bounce(recode_core::config::BounceSettings {
        enabled: true,
        threshold_percent: 90,
        mode: recode_core::config::BounceMode::Llm,
    });
    agent.turn("First prompt", |_| {}).await.unwrap();

    let cancel = CancellationToken::new();
    agent.auto_compact(10_000, &cancel).await.unwrap();

    assert_eq!(main_provider.requests().len(), 1);
    let compact_reqs = fast_provider.requests();
    assert_eq!(compact_reqs.len(), 1);
    assert_eq!(compact_reqs[0].model, "fast-haiku");
}

#[tokio::test]
async fn auto_compact_deterministic_builds_pointer_chapter_without_llm_call() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Implemented auth fix.")],
    ));
    let mut agent = Agent::new(provider.clone(), "slow-model", &root, temp.path()).unwrap();
    agent
        .turn("Fix Seatbelt bug in auth.rs", |_| {})
        .await
        .unwrap();

    let cancel = CancellationToken::new();
    agent.auto_compact(10_000, &cancel).await.unwrap();

    // Zero extra LLM summarization requests in default deterministic mode:
    assert_eq!(provider.requests().len(), 1);
    let joined: String = agent
        .messages
        .iter()
        .map(|m| m.text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("Deterministic context rollover"),
        "{joined}"
    );
    assert!(joined.contains("Fix Seatbelt bug in auth.rs"), "{joined}");
    assert!(joined.contains("recall_read("), "{joined}");
}

#[tokio::test]
async fn checkpoint_save_and_restore_recovers_mutated_files() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(root.join("src")).unwrap();
    let root = root.canonicalize().unwrap();
    std::fs::write(
        root.join("src/jsonc.rs"),
        "pub fn good() -> bool { true }\n",
    )
    .unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "checkpoint",
                serde_json::json!({
                    "action": "save",
                    "name": "clean-base",
                    "paths": ["src/jsonc.rs", "src/new_helper.rs"]
                }),
            ),
            MockStep::tool(
                "write_file",
                serde_json::json!({ "path": "src/jsonc.rs", "content": "BROKEN" }),
            ),
            MockStep::tool(
                "write_file",
                serde_json::json!({ "path": "src/new_helper.rs", "content": "TEMP" }),
            ),
            MockStep::tool(
                "checkpoint",
                serde_json::json!({ "action": "restore", "name": "clean-base" }),
            ),
            MockStep::text("Rolled back cleanly."),
        ],
    ));

    let mut agent = Agent::new(provider, "model", &root, temp.path()).unwrap();
    agent
        .turn("Test checkpoint rollback", |_| {})
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(root.join("src/jsonc.rs")).unwrap(),
        "pub fn good() -> bool { true }\n"
    );
    assert!(!root.join("src/new_helper.rs").exists());
}

#[tokio::test]
async fn verify_before_done_nudges_once_when_edits_lack_passing_check() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "write_file",
                serde_json::json!({ "path": "lib.txt", "content": "updated" }),
            ),
            MockStep::text("All done without testing!"),
            MockStep::tool(
                "execute_command",
                serde_json::json!({ "command": "cargo test" }),
            ),
            MockStep::text("Verified with tests!"),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "model", &root, temp.path()).unwrap();
    agent.set_verify_before_done(true);
    agent.turn("Edit lib.txt", |_| {}).await.unwrap();

    assert_eq!(provider.requests().len(), 4);
    assert!(
        agent
            .messages
            .iter()
            .any(|m| m.text().contains("[Recodeing verify-before-done]"))
    );
}

#[tokio::test]
async fn second_ear_changes_required_loops_once_and_hands_findings_to_lead() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();

    let lead = Arc::new(MockProvider::with_steps(
        "lead",
        vec![
            MockStep::tool(
                "write_file",
                serde_json::json!({ "path": "auth.rs", "content": "pub fn check() -> bool { true }" }),
            ),
            MockStep::text("Implemented check()."),
            MockStep::tool(
                "write_file",
                serde_json::json!({ "path": "auth.rs", "content": "pub fn check(ok: bool) -> bool { ok }" }),
            ),
            MockStep::text("Fixed check(ok) per Second Ear review."),
        ],
    ));
    let ear = Arc::new(MockProvider::with_steps(
        "ear",
        vec![MockStep::text(
            "Verdict: CHANGES REQUIRED\nRisk: high\nConfidence: high\nFindings:\n- auth.rs:1 hardcoded `true` bypasses auth check",
        )],
    ));

    let mut agent = Agent::new(lead.clone(), "claude-opus-5-5", &root, temp.path()).unwrap();
    agent.set_second_ear_backend(ear.clone(), "gemini-4-neon");
    let mut notices = Vec::new();
    agent
        .turn("Implement auth check", |ev| {
            if let Update::Notice(n) = ev {
                notices.push(n.to_owned());
            }
        })
        .await
        .unwrap();

    assert_eq!(lead.requests().len(), 4);
    assert_eq!(ear.requests().len(), 1);
    assert_eq!(ear.requests()[0].channel, Channel::Ear);
    assert!(agent.messages.iter().any(|m| {
        m.text()
            .contains("[Recodeing Second Ear review by gemini-4-neon]")
    }));
    assert!(
        notices
            .iter()
            .any(|n| n.contains("Second Ear (gemini-4-neon): CHANGES REQUIRED"))
    );
}

#[tokio::test]
async fn second_ear_ready_finishes_without_extra_lead_turn() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();

    let lead = Arc::new(MockProvider::with_steps(
        "lead",
        vec![
            MockStep::tool(
                "write_file",
                serde_json::json!({ "path": "lib.rs", "content": "pub fn ok() -> i32 { 1 }" }),
            ),
            MockStep::text("Added ok()."),
        ],
    ));
    let ear = Arc::new(MockProvider::with_steps(
        "ear",
        vec![MockStep::text(
            "Verdict: READY\nRisk: low\nConfidence: high\nFindings:\n- None",
        )],
    ));

    let mut agent = Agent::new(lead.clone(), "claude-opus-5-5", &root, temp.path()).unwrap();
    agent.set_second_ear_backend(ear.clone(), "gemini-4-neon");
    let mut notices = Vec::new();
    agent
        .turn("Add ok()", |ev| {
            if let Update::Notice(n) = ev {
                notices.push(n.to_owned());
            }
        })
        .await
        .unwrap();

    assert_eq!(lead.requests().len(), 2);
    assert_eq!(ear.requests().len(), 1);
    assert!(
        notices
            .iter()
            .any(|n| n.contains("Second Ear (gemini-4-neon): Verdict READY"))
    );
}

#[tokio::test]
async fn cliff_aware_mid_turn_compaction_triggers_before_long_prompt_surcharge() {
    use recode_llm::{MockProvider, MockScript, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    std::fs::write(root.join("big.txt"), "line\n").unwrap();

    let script = MockScript::new()
        .with_caps(recode_core::ModelCaps {
            context_window: Some(1_000_000),
            tools: true,
            efforts: vec![recode_core::Effort::Low, recode_core::Effort::Medium],
            ..Default::default()
        })
        .step(
            MockStep::tool("read_file", serde_json::json!({"path": "big.txt"})).with_usage(
                recode_core::Usage {
                    input: Some(95_000),
                    output: Some(100),
                    ..Default::default()
                },
            ),
        )
        .step(MockStep::tool(
            "list_files",
            serde_json::json!({"path": "."}),
        ))
        .step(MockStep::text("Done."));

    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider.clone(), "claude-haiku-5-5", &root, temp.path()).unwrap();
    agent.set_bounce(recode_core::config::BounceSettings {
        enabled: true,
        threshold_percent: 85,
        mode: recode_core::config::BounceMode::Deterministic,
    });
    // claude-haiku-5-5 has 1M window (85% = 850k) and 100k long_prompt cliff (90% = 90k).
    assert_eq!(agent.effective_compact_ceiling(1_000_000), Some(90_000));

    let mut mid_turn_bounced = false;
    agent
        .turn("inspect", |u| {
            if matches!(u, Update::Notice(msg) if msg.contains("Mid-turn automatic context compaction"))
            {
                mid_turn_bounced = true;
            }
        })
        .await
        .unwrap();
    assert!(mid_turn_bounced);
    let reqs = provider.requests();
    assert_eq!(reqs.len(), 3);
    // Effort stays invariant across steps by default so upstream KV prompt caches stay warm.
    assert_eq!(reqs[0].effort, None);
    assert_eq!(reqs[2].effort, None);
}

#[tokio::test]
async fn saved_mid_turn_compaction_reaches_next_request_and_reopens() {
    use recode_llm::{MockProvider, MockScript, MockStep};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let db = temp.path().join("test.db");
    let store = Arc::new(recode_store::Store::open(&db).unwrap());
    let script = MockScript::new()
        .with_caps(recode_core::ModelCaps {
            tools: true,
            context_window: Some(100_000),
            ..Default::default()
        })
        .step(MockStep::text("First answer"))
        .step(
            MockStep::tool(
                "write_file",
                serde_json::json!({"path":"lib.txt","content":"updated"}),
            )
            .with_usage(recode_core::Usage {
                input: Some(95_000),
                ..Default::default()
            }),
        )
        .step(MockStep::text("Done."))
        .step(MockStep::text("No tests run."));
    let mock = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(mock.clone(), "model", &root, temp.path()).unwrap();
    agent.set_verify_before_done(true);
    agent.set_bounce(recode_core::config::BounceSettings::default());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.turn("First question", |_| {}).await.unwrap();
    agent.turn("Change lib.txt", |_| {}).await.unwrap();
    let requests = mock.requests();
    assert_eq!(requests.len(), 4);
    let nudge = requests[3].messages.last().unwrap().text();
    assert!(nudge.contains("verify-before-done") && nudge.contains("lib.txt"));
    assert_eq!(
        requests[2].messages[0].meta.kind,
        recode_core::MessageKind::BounceSummary
    );
    assert_eq!(store.bounces(&take).unwrap().len(), 1);
    assert!(
        store
            .messages(&take)
            .unwrap()
            .iter()
            .any(|m| m.message.text() == "First question")
    );
    // The store stamps new messages with their insertion time. Compare the
    // persisted view to memory, then require exact equality after restart.
    let expected: Vec<_> = store
        .context(&take)
        .unwrap()
        .into_iter()
        .map(|m| m.message)
        .collect();
    let mut live = agent.messages.clone();
    for (message, saved) in live.iter_mut().zip(&expected) {
        if message.meta.created_ms == 0 {
            message.meta.created_ms = saved.meta.created_ms;
        }
    }
    assert_eq!(live, expected);
    drop(agent);
    drop(store);
    let mut reopened = Agent::new(mock, "model", &root, temp.path()).unwrap();
    reopened
        .attach_store(
            Arc::new(recode_store::Store::open(&db).unwrap()),
            Some(take.to_string()),
        )
        .await
        .unwrap();
    assert_eq!(reopened.messages, expected);
}
