use recode_agent::{Agent, AgentError, Update};
use recode_core::{Answer, Block, CancellationToken, ModelCaps, StopReason, Usage};
use recode_llm::{MockProvider, MockScript, MockStep};
use serde_json::json;
use std::fs;
use std::sync::Arc;

#[allow(dead_code)]
#[path = "../../recode-llm/tests/it/common.rs"]
mod test_server;

struct SubstitutedModelProvider;

struct UnsafeStopProvider;

#[async_trait::async_trait]
impl recode_core::Provider for UnsafeStopProvider {
    fn family(&self) -> &'static str {
        "fixture"
    }
    fn connection(&self) -> &str {
        "fixture"
    }
    fn caps(&self, _model: &str) -> ModelCaps {
        ModelCaps::default()
    }
    async fn stream(
        &self,
        _request: recode_core::ModelRequest,
        _cancel: CancellationToken,
    ) -> Result<recode_core::EventStream, recode_core::LlmError> {
        let completion = recode_core::Completion {
            message: recode_core::Message::assistant(vec![Block::text("safe text")]),
            stop: StopReason::Refusal {
                category: None,
                explanation: Some(format!("sk-{}", "x".repeat(32))),
            },
            usage: Usage::default(),
            served_by: None,
        };
        Ok(Box::pin(futures_util::stream::iter(vec![
            Ok(recode_core::StreamEvent::Start {
                model: "requested".into(),
            }),
            Ok(recode_core::StreamEvent::Done {
                completion: Box::new(completion),
            }),
        ])))
    }
}

#[async_trait::async_trait]
impl recode_core::Provider for SubstitutedModelProvider {
    fn family(&self) -> &'static str {
        "fixture"
    }
    fn connection(&self) -> &str {
        "fixture"
    }
    fn caps(&self, _model: &str) -> ModelCaps {
        ModelCaps::default()
    }
    async fn stream(
        &self,
        _request: recode_core::ModelRequest,
        _cancel: CancellationToken,
    ) -> Result<recode_core::EventStream, recode_core::LlmError> {
        let message = recode_core::Message::assistant(vec![Block::ToolCall {
            id: "call_1".into(),
            name: "write_file".into(),
            input: json!({"path":"note.txt", "content":"changed"}),
        }]);
        let completion = recode_core::Completion {
            message,
            stop: StopReason::ToolUse,
            usage: Usage {
                input: Some(7),
                output: Some(4),
                ..Usage::default()
            },
            served_by: Some(format!("sk-{}", "x".repeat(32))),
        };
        Ok(Box::pin(futures_util::stream::iter(vec![
            Ok(recode_core::StreamEvent::Start {
                model: "requested".into(),
            }),
            Ok(recode_core::StreamEvent::Done {
                completion: Box::new(completion),
            }),
        ])))
    }
}

#[tokio::test]
async fn a_substituted_model_cannot_run_tools_or_leak_its_name_to_storage() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.txt"), "before").unwrap();
    let mut agent = Agent::new(
        Arc::new(SubstitutedModelProvider),
        "requested",
        &root,
        dir.path(),
    )
    .unwrap();
    let store = Arc::new(recode_store::Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let error = agent.turn("Update the file", |_| {}).await.unwrap_err();
    assert!(error.to_string().contains("different model"));
    assert!(
        !error
            .to_string()
            .contains(&format!("sk-{}", "x".repeat(32)))
    );
    assert_eq!(fs::read_to_string(root.join("note.txt")).unwrap(), "before");
    let records = store.model_calls(&take).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].served_by.as_deref(), Some("different model"));
    assert!(records[0].message.is_none());
    assert_eq!(
        records[0].usage.as_ref().and_then(|usage| usage.input),
        Some(7)
    );
    assert_eq!(
        records[0].usage.as_ref().and_then(|usage| usage.output),
        Some(4)
    );
    assert_eq!(records[0].cost_micro_usd, None);
    assert!(!format!("{:?}", records).contains(&format!("sk-{}", "x".repeat(32))));
}

#[tokio::test]
async fn credential_like_stop_details_are_not_stored_or_exposed() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = Agent::new(
        Arc::new(UnsafeStopProvider),
        "requested",
        dir.path(),
        dir.path(),
    )
    .unwrap();
    let store = Arc::new(recode_store::Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let mut text = String::new();
    let error = agent
        .turn("Inspect", |update| {
            if let Update::Text(value) = update {
                text.push_str(value)
            }
        })
        .await
        .unwrap_err();
    assert!(matches!(error, AgentError::Redaction));
    assert!(text.is_empty());
    let records = store.model_calls(&take).unwrap();
    assert_eq!(records.len(), 1);
    assert!(records[0].message.is_none());
    assert_eq!(
        records[0].stop,
        Some(StopReason::Other {
            name: "details_withheld".into()
        })
    );
    let secret = format!("sk-{}", "x".repeat(32));
    assert!(!format!("{records:?}").contains(&secret));
}

#[tokio::test]
async fn warns_once_when_observed_input_is_near_a_known_context_limit() {
    let dir = tempfile::tempdir().unwrap();
    let usage = Usage {
        input: Some(95),
        cache_read: None,
        cache_write: None,
        ..Usage::default()
    };
    let script = MockScript::new()
        .with_caps(ModelCaps {
            context_window: Some(100),
            ..ModelCaps::default()
        })
        .step(MockStep::tool("list_files", json!({})).with_usage(usage))
        .step(MockStep::text("Done.").with_usage(usage));
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    let mut notices = Vec::new();
    agent
        .turn("Inspect", |event| {
            if let Update::Notice(notice) = event {
                notices.push(notice.to_owned());
            }
        })
        .await
        .unwrap();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("at least 95"));
    assert!(notices[0].contains("100"));
    assert!(notices[0].contains("compaction"));
    assert!(notices[0].contains("not saved"));
}

#[tokio::test]
async fn saved_conversation_warning_points_to_reviewed_compaction_after_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let script = MockScript::new()
        .with_caps(ModelCaps {
            context_window: Some(100),
            ..ModelCaps::default()
        })
        .step(MockStep::text("Done.").with_usage(Usage {
            input: Some(90),
            ..Usage::default()
        }));
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    let store = Arc::new(recode_store::Store::open_in_memory().unwrap());
    agent.attach_store(store, None).await.unwrap();
    let mut notices = Vec::new();
    agent
        .turn("Inspect", |event| {
            if let Update::Notice(notice) = event {
                notices.push(notice.to_owned());
            }
        })
        .await
        .unwrap();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("After the turn finishes"));
    assert!(notices[0].contains("recode compact"));
}

#[tokio::test]
async fn unknown_or_low_context_usage_is_not_guessed() {
    let dir = tempfile::tempdir().unwrap();
    let script = MockScript::new()
        .with_caps(ModelCaps {
            context_window: Some(100),
            ..ModelCaps::default()
        })
        .step(MockStep::text("Done.").with_usage(Usage {
            input: Some(20),
            cache_read: None,
            cache_write: None,
            ..Usage::default()
        }));
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    let mut notices = Vec::new();
    agent
        .turn("Inspect", |event| {
            if let Update::Notice(notice) = event {
                notices.push(notice.to_owned());
            }
        })
        .await
        .unwrap();
    assert!(notices.is_empty());
}

#[tokio::test]
async fn cancelling_a_model_request_stops_the_turn_without_retrying() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Too late.").after_ms(5000)],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        trigger.cancel();
    });
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        agent.turn_asking_with_cancel("Inspect", |_| {}, false, |_| Answer::Unavailable, cancel),
    )
    .await
    .expect("cancellation did not stop the request");
    assert!(result.is_err());
    assert_eq!(provider.request_count(), 1);
}

#[tokio::test]
async fn cancelling_a_running_command_stops_it_and_does_not_retry() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "execute_command",
                json!({"command":"printf started > started; sleep 10; printf done > done"}),
            ),
            MockStep::text("Should not be requested."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let marker = dir.path().join("started");
    let waiter = tokio::spawn(async move {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !marker.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("command did not start");
        trigger.cancel();
    });
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(7),
        agent.turn_asking_with_cancel(
            "Run the command",
            |_| {},
            false,
            |_| Answer::Unavailable,
            cancel,
        ),
    )
    .await
    .expect("cancelled command did not stop");
    waiter.await.unwrap();
    assert!(result.is_err());
    assert_eq!(provider.request_count(), 1);
    assert!(!dir.path().join("done").exists());
}

#[tokio::test]
async fn interactive_turns_keep_the_prior_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text("First answer"),
            MockStep::text("Second answer"),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("First question", |_| {}).await.unwrap();
    agent.turn("Follow-up", |_| {}).await.unwrap();
    let requests = provider.requests();
    let messages = &requests[1].messages;
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].text(), "First question");
    assert_eq!(messages[1].text(), "First answer");
    assert_eq!(messages[2].text(), "Follow-up");
}

#[tokio::test]
async fn reads_a_file_writes_a_change_and_returns_a_final_answer() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("hello.txt"), "before\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"hello.txt"})),
            MockStep::tool(
                "write_file",
                json!({"path":"hello.txt", "content":"after\n"}),
            ),
            MockStep::text("Updated the file."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let mut text = String::new();
    agent
        .turn("Update hello.txt", |event| {
            if let Update::Text(delta) = event {
                text.push_str(delta);
            }
        })
        .await
        .unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
        "after\n"
    );
    assert_eq!(text, "Updated the file.");
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    let read_result = requests[1].messages.last().unwrap();
    assert!(
        matches!(&read_result.blocks[0], Block::ToolResult { is_error: false, parts, .. } if format!("{parts:?}").contains("1: before"))
    );
    let write_result = requests[2].messages.last().unwrap();
    assert!(matches!(
        &write_result.blocks[0],
        Block::ToolResult {
            is_error: false,
            ..
        }
    ));
}

#[tokio::test]
async fn agent_reads_a_page_and_receives_a_whitespace_aware_edit_diff() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut original = (1..=210)
        .map(|number| format!("line {number}\r\n"))
        .collect::<String>();
    original.push_str("    if ready {\r\n      old();\r\n    }\r\n");
    fs::write(root.join("code.txt"), original).unwrap();
    let edits = json!([{"path":"code.txt","old_text":"if ready {\n  old();\n}\n","new_text":"if ready {\n  new();\n}\n"}]);
    let prev = recode_core::ToolCall {
        id: "p".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let review_id = recode_tools::prepare(&prev, &root).unwrap().run(&root).data["review_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "read_file",
                json!({"path":"code.txt","offset":201,"limit":15}),
            ),
            MockStep::tool("patch", json!({"dry_run":true,"edits":edits.clone()})),
            MockStep::tool(
                "patch",
                json!({"dry_run":false,"review_id":review_id,"edits":edits}),
            ),
            MockStep::text("Updated the file."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &root).unwrap();
    agent.turn("Update code.txt", |_| {}).await.unwrap();
    let requests = provider.requests();
    let read = format!("{:?}", requests[1].messages.last().unwrap().blocks);
    assert!(read.contains("201: line 201"));
    assert!(!read.contains("200: line 200"));
    let previewed = format!("{:?}", requests[2].messages.last().unwrap().blocks);
    assert!(previewed.contains("-      old();"));
    assert!(previewed.contains("+      new();"));
    let applied = format!("{:?}", requests[3].messages.last().unwrap().blocks);
    assert!(applied.contains("Applied 1 edit(s) across 1 file(s)"));
    assert!(
        fs::read_to_string(root.join("code.txt"))
            .unwrap()
            .ends_with("    if ready {\r\n      new();\r\n    }\r\n")
    );
}

#[tokio::test]
async fn agent_can_edit_a_large_project_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let prefix = "ordinary filler text\n".repeat(15_000);
    fs::write(root.join("large.rs"), format!("{prefix}fn old() {{}}\n")).unwrap();
    let edits = json!([{"path":"large.rs", "old_text":"fn old()", "new_text":"fn new()"}]);
    let prev = recode_core::ToolCall {
        id: "p".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let review_id = recode_tools::prepare(&prev, &root).unwrap().run(&root).data["review_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "read_file",
                json!({"path":"large.rs", "offset":15000, "limit":5}),
            ),
            MockStep::tool("patch", json!({"dry_run":true, "edits":edits.clone()})),
            MockStep::tool(
                "patch",
                json!({"dry_run":false, "review_id":review_id, "edits":edits}),
            ),
            MockStep::text("Updated the function."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &root).unwrap();
    agent.turn("Rename the function", |_| {}).await.unwrap();
    let previewed = format!(
        "{:?}",
        provider.requests()[2].messages.last().unwrap().blocks
    );
    assert!(previewed.contains("-fn old()"));
    assert!(previewed.contains("+fn new()"));
    let output = format!(
        "{:?}",
        provider.requests()[3].messages.last().unwrap().blocks
    );
    assert!(output.contains("Applied 1 edit(s) across 1 file(s)"));
    assert_eq!(
        fs::read_to_string(root.join("large.rs")).unwrap(),
        format!("{prefix}fn new() {{}}\n")
    );
}

#[tokio::test]
async fn agent_reads_a_late_page_of_a_larger_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut content = "line\n".repeat(280_000);
    content.push_str("later section\n");
    fs::write(dir.path().join("large.txt"), content).unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "read_file",
                json!({"path":"large.txt", "offset":280001, "limit":1}),
            ),
            MockStep::text("Read the later section."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Read the later section", |_| {}).await.unwrap();
    let requests = provider.requests();
    let output = format!("{:?}", requests[1].messages.last().unwrap().blocks);
    assert!(output.contains("280001: later section"));
}

#[tokio::test]
async fn agent_can_continue_reading_a_long_line() {
    let dir = tempfile::tempdir().unwrap();
    let contents = format!("{}🦀the end", "x".repeat(1999));
    fs::write(dir.path().join("long.txt"), contents).unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"long.txt"})),
            MockStep::tool(
                "read_file",
                json!({"path":"long.txt", "offset":1, "limit":1, "line_byte_offset":1999}),
            ),
            MockStep::text("Read the whole line."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Read the long line", |_| {}).await.unwrap();
    let requests = provider.requests();
    let first = format!("{:?}", requests[1].messages.last().unwrap().blocks);
    let second = format!("{:?}", requests[2].messages.last().unwrap().blocks);
    assert!(first.contains("line_byte_offset=1999"));
    assert!(second.contains("1: 🦀the end"));
}

#[tokio::test]
async fn edit_diff_is_redacted_before_it_returns_to_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "abcdefghijklmnopqrstuvwx";
    fs::write(
        dir.path().join("note.txt"),
        format!("API_TOKEN={secret}\nold\n"),
    )
    .unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"note.txt"})),
            MockStep::tool(
                "patch",
                json!({"dry_run":true, "edits":[{"path":"note.txt","old_text":"old","new_text":"new"}]}),
            ),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Update the note", |_| {}).await.unwrap();
    let requests = provider.requests();
    let read_result = format!("{:?}", requests[1].messages.last().unwrap().blocks);
    assert!(!read_result.contains(secret));
    let patch_result = format!("{:?}", requests[2].messages.last().unwrap().blocks);
    // The edit leaves the token as it was, so the preview is shown, redacted.
    assert!(!patch_result.contains(secret));
    assert!(patch_result.contains("+new"), "{patch_result}");
    assert!(
        fs::read_to_string(dir.path().join("note.txt"))
            .unwrap()
            .contains("old")
    );
}

#[tokio::test]
async fn a_previewed_multi_file_patch_can_be_approved_and_applied() {
    use recode_core::config::GateMode;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.txt"), "first and third").unwrap();
    fs::write(root.join("b.txt"), "second").unwrap();
    let edits = json!([
        {"path":"a.txt", "replacements":[
            {"old_text":"third", "new_text":"3"},
            {"old_text":"first", "new_text":"one"}
        ]},
        {"path":"b.txt", "old_text":"second", "new_text":"two"}
    ]);
    let preview = recode_core::ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let expected = recode_tools::prepare(&preview, &root).unwrap().run(&root);
    let review_id = expected.data["review_id"].as_str().unwrap().to_owned();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"a.txt"}))
                .tool_call("read_file", json!({"path":"b.txt"})),
            MockStep::tool("patch", json!({"dry_run":true, "edits":edits.clone()})),
            MockStep::tool(
                "patch",
                json!({"dry_run":false, "edits":edits, "review_id":review_id}),
            ),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &root).unwrap();
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let mut previews = Vec::new();
    let mut questions = 0;
    agent
        .turn_asking(
            "Review and update both files",
            |event| {
                if let Update::ToolResult(output) = event
                    && output.data["format"] == "recode-patch-review@v4"
                {
                    previews.push(output.text());
                    assert_eq!(
                        fs::read_to_string(root.join("a.txt")).unwrap(),
                        "first and third"
                    );
                    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "second");
                }
            },
            true,
            |_| {
                questions += 1;
                Answer::Chose {
                    value: "yes".into(),
                }
            },
        )
        .await
        .unwrap();
    assert_eq!(previews.len(), 1);
    assert!(previews[0].contains("Review ID:"));
    assert_eq!(questions, 1);
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "one and 3");
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "two");
}

#[tokio::test]
async fn a_paged_preview_can_be_read_before_a_review_bound_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let old = "a".repeat(6000);
    let new = "b".repeat(6000);
    fs::write(root.join("note.txt"), &old).unwrap();
    let edits = json!([{"path":"note.txt", "old_text":old, "new_text":new}]);
    let first = recode_core::ToolCall {
        id: "first".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let output = recode_tools::prepare(&first, &root).unwrap().run(&root);
    assert!(!output.is_error, "{}", output.text());
    let id = output.data["review_id"].as_str().unwrap().to_owned();
    let next = output.data["next_diff_offset"].as_u64().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"note.txt"})),
            MockStep::tool("patch", json!({"dry_run":true, "edits":edits.clone()})),
            MockStep::tool(
                "patch",
                json!({"dry_run":true, "edits":edits.clone(), "review_id":id, "diff_offset":next}),
            ),
            MockStep::tool(
                "patch",
                json!({"dry_run":false, "edits":edits, "review_id":id}),
            ),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &root).unwrap();
    let mut pages = Vec::new();
    agent
        .turn("Review and update the note", |update| {
            if let Update::ToolResult(output) = update
                && output.data["format"] == "recode-patch-review@v4"
            {
                pages.push(output.data.clone());
            }
        })
        .await
        .unwrap();
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[0]["next_diff_offset"], next);
    assert!(pages[1]["next_diff_offset"].is_null());
    assert_ne!(pages[0]["review_id"], pages[1]["review_id"]);
    assert_eq!(pages[1]["review_id"], id);
    assert_eq!(
        fs::read_to_string(root.join("note.txt")).unwrap(),
        "b".repeat(6000)
    );
}

#[tokio::test]
async fn preview_patch_cannot_read_a_guarded_file() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".env"), "fixture-private").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "patch",
                json!({"dry_run":true, "edits":[
                    {"path":".env", "old_text":"fixture-private", "new_text":"changed"}
                ]}),
            ),
            MockStep::text("Blocked."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Preview the change", |_| {}).await.unwrap();
    assert!(matches!(
        &provider.requests()[1].messages.last().unwrap().blocks[0],
        Block::ToolResult { is_error: true, .. }
    ));
    assert_eq!(
        fs::read_to_string(dir.path().join(".env")).unwrap(),
        "fixture-private"
    );
}

#[tokio::test]
async fn multi_file_patch_is_offered_and_runs_through_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.txt"), "first\n").unwrap();
    fs::write(root.join("b.txt"), "second\n").unwrap();
    let edits = json!([
        {"path":"a.txt", "old_text":"first", "new_text":"one"},
        {"path":"b.txt", "old_text":"second", "new_text":"two"}
    ]);
    let prev = recode_core::ToolCall {
        id: "p".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let review_id = recode_tools::prepare(&prev, &root).unwrap().run(&root).data["review_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"a.txt"}))
                .tool_call("read_file", json!({"path":"b.txt"})),
            MockStep::tool("patch", json!({"dry_run":true, "edits":edits.clone()})),
            MockStep::tool(
                "patch",
                json!({"dry_run":false, "review_id":review_id, "edits":edits}),
            ),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &root).unwrap();
    agent.turn("Update both files", |_| {}).await.unwrap();
    assert!(
        provider.requests()[0]
            .tools
            .iter()
            .any(|tool| tool.name == "patch")
    );
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "one\n");
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "two\n");
    assert!(matches!(
        &provider.requests()[3].messages.last().unwrap().blocks[0],
        Block::ToolResult {
            is_error: false,
            ..
        }
    ));
}

#[tokio::test]
async fn multi_file_patch_respects_one_approval_for_all_targets() {
    use recode_core::config::GateMode;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.txt"), "first").unwrap();
    fs::write(root.join("b.txt"), "second").unwrap();
    let edits = json!([
        {"path":"a.txt", "old_text":"first", "new_text":"one"},
        {"path":"b.txt", "old_text":"second", "new_text":"two"}
    ]);
    let prev = recode_core::ToolCall {
        id: "p".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let review_id = recode_tools::prepare(&prev, &root).unwrap().run(&root).data["review_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"a.txt"}))
                .tool_call("read_file", json!({"path":"b.txt"})),
            MockStep::tool(
                "patch",
                json!({"dry_run":false, "review_id":review_id, "edits":edits}),
            ),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &root).unwrap();
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let mut questions = Vec::new();
    agent
        .turn_asking(
            "Update both files",
            |_| {},
            true,
            |question| {
                questions.push(question.detail.clone().unwrap_or_default());
                Answer::Chose { value: "no".into() }
            },
        )
        .await
        .unwrap();
    assert_eq!(questions.len(), 1);
    assert!(questions[0].contains("a.txt"));
    assert!(questions[0].contains("b.txt"));
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "first");
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "second");
}

#[tokio::test]
async fn a_guarded_target_blocks_the_entire_multi_file_patch() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "first").unwrap();
    fs::write(dir.path().join(".env"), "private").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "patch",
                json!({"dry_run":true, "edits":[
                    {"path":"a.txt", "old_text":"first", "new_text":"changed"},
                    {"path":".env", "old_text":"private", "new_text":"changed"}
                ]}),
            ),
            MockStep::text("Blocked."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Update both files", |_| {}).await.unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "first"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join(".env")).unwrap(),
        "private"
    );
    assert!(matches!(
        &provider.requests()[1].messages.last().unwrap().blocks[0],
        Block::ToolResult { is_error: true, .. }
    ));
}

#[tokio::test]
async fn runs_foreground_commands_and_blocks_a_guarded_write() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".env"), "original\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("execute_command", json!({"command":"printf hello"})).tool_call(
                "execute_command",
                json!({"command":"printf changed > .env"}),
            ),
            MockStep::text("Commands finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Run the checks", |_| {}).await.unwrap();
    let requests = provider.requests();
    let results = &requests[1].messages.last().unwrap().blocks;
    assert!(
        matches!(&results[0], Block::ToolResult { is_error: false, parts, .. } if format!("{parts:?}").contains("hello"))
    );
    assert!(matches!(
        &results[1],
        Block::ToolResult { is_error: true, .. }
    ));
    assert_eq!(
        fs::read_to_string(dir.path().join(".env")).unwrap(),
        "original\n"
    );
}

#[tokio::test]
async fn ask_mode_respects_the_persons_answer() {
    use recode_core::Answer;
    use recode_core::config::GateMode;

    let dir = tempfile::tempdir().unwrap();
    for (answer, should_exist) in [("no", false), ("yes", true)] {
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool("write_file", json!({"path":"answer.txt","content":"ok"})),
                MockStep::text("Finished."),
            ],
        ));
        let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
        agent.set_gate_mode(GateMode::Ask).unwrap();
        let mut questions = 0;
        agent
            .turn_asking(
                "Write the file",
                |_| {},
                true,
                |_| {
                    questions += 1;
                    Answer::Chose {
                        value: answer.into(),
                    }
                },
            )
            .await
            .unwrap();
        assert_eq!(questions, 1);
        assert_eq!(dir.path().join("answer.txt").exists(), should_exist);
    }
}

#[tokio::test]
async fn search_honors_ignore_rules_and_skips_protected_files() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(dir.path().join("ignored.txt"), "needle in ignored file\n").unwrap();
    fs::write(dir.path().join(".env"), "needle in secret file\n").unwrap();
    fs::write(dir.path().join("source.rs"), "first\nneedle in source\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("search_code", json!({"pattern":"needle"})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Find needle", |_| {}).await.unwrap();
    let requests = provider.requests();
    let result = format!("{:?}", requests[1].messages.last().unwrap().blocks);
    assert!(result.contains("source.rs\\\":2"));
    assert!(!result.contains("ignored.txt"));
    assert!(!result.contains("secret file"));
}

#[tokio::test]
async fn agent_can_find_project_files_without_a_shell() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    fs::write(dir.path().join(".gitignore"), "ignored.rs\n").unwrap();
    fs::write(dir.path().join("ignored.rs"), "ignored\n").unwrap();
    fs::write(
        dir.path().join(".env"),
        "API_TOKEN=abcdefghijklmnopqrstuvwx\n",
    )
    .unwrap();
    fs::create_dir(dir.path().join(".ssh")).unwrap();
    fs::write(dir.path().join(".ssh/id_rsa"), "fictional private file\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("find_files", json!({"glob":"*.rs"}))
                .tool_call("find_files", json!({"glob":"*"})),
            MockStep::text("Found the project files."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Find Rust files", |_| {}).await.unwrap();
    let requests = provider.requests();
    let result = format!("{:?}", requests[1].messages.last().unwrap().blocks);
    assert!(result.contains("src/main.rs"));
    assert!(!result.contains("ignored.rs"));
    assert!(!result.contains("abcdefghijklmnopqrstuvwx"));
    assert!(!result.contains(".env"));
    assert!(!result.contains("id_rsa"));
}

#[tokio::test]
async fn agent_can_request_ranked_file_results() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a_mxxxxxxxxaxxxxxxxixxxxxxxn.rs"), "").unwrap();
    fs::write(dir.path().join("zmain.rs"), "").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "find_files",
                json!({"glob":"*.rs","query":"main","limit":1}),
            ),
            MockStep::text("Found the best match."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Find main", |_| {}).await.unwrap();
    let requests = provider.requests();
    let result = format!("{:?}", requests[1].messages.last().unwrap().blocks);
    assert!(result.contains("zmain.rs"), "{result}");
    assert!(!result.contains("a_mxxxxxxxx"), "{result}");
    assert!(result.contains("incomplete"), "{result}");
}

#[tokio::test]
async fn blocks_secret_paths_traversal_and_unknown_tools() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join(".env"), "TOP_SECRET=secret\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":".env"}))
                .tool_call(
                    "write_file",
                    json!({"path":"../escape.txt", "content":"bad"}),
                )
                .tool_call("unknown_tool", json!({"command":"echo bad"})),
            MockStep::text("Those operations were blocked."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &project, &project).unwrap();
    agent.turn("Try the tools", |_| {}).await.unwrap();

    assert!(!dir.path().join("escape.txt").exists());
    let requests = provider.requests();
    let results = &requests[1].messages.last().unwrap().blocks;
    assert_eq!(results.len(), 3);
    assert!(
        results
            .iter()
            .all(|result| matches!(result, Block::ToolResult { is_error: true, .. }))
    );
    assert!(!format!("{results:?}").contains("TOP_SECRET"));
}

#[tokio::test]
async fn does_not_execute_a_tool_call_from_a_truncated_reply() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("write_file", json!({"path":"oops.txt", "content":"bad"}))
                .with_stop(StopReason::MaxTokens),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    assert!(matches!(
        agent.turn("Try writing", |_| {}).await,
        Err(AgentError::Stop(_))
    ));
    assert!(!dir.path().join("oops.txt").exists());
    assert!(matches!(
        agent.turn("Continue", |_| {}).await,
        Err(AgentError::Stop(_))
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn blocks_symlinks_to_files_outside_the_project() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(dir.path().join("outside.txt"), "outside").unwrap();
    symlink(dir.path().join("outside.txt"), project.join("link.txt")).unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"link.txt"})),
            MockStep::text("Blocked."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &project, &project).unwrap();
    agent.turn("Read the link", |_| {}).await.unwrap();
    let requests = provider.requests();
    assert!(matches!(
        &requests[1].messages.last().unwrap().blocks[0],
        Block::ToolResult { is_error: true, .. }
    ));
}

#[tokio::test]
async fn anthropic_wire_round_trip_includes_file_results() {
    use recode_core::config::ConnectionKind;
    use recode_llm::{AnthropicProvider, ConnectionSpec, HttpOptions};
    use test_server::{Reply, TestServer};

    let first = include_bytes!("../../recode-llm/tests/fixtures/anthropic/parallel_tools.sse");
    let second = include_bytes!("../../recode-llm/tests/fixtures/anthropic/text_only.sse");
    let server = TestServer::start(vec![Reply::sse(first, 31), Reply::sse(second, 31)]).await;
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    let spec = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, server.url())
        .with_key("ANTHROPIC_API_KEY", Some("test-key"));
    let provider = Arc::new(AnthropicProvider::new(spec, &HttpOptions::default()).unwrap());
    let mut agent = Agent::new(provider, "claude-opus-5-5", dir.path(), dir.path()).unwrap();
    let mut text = String::new();
    agent
        .turn("Inspect the project", |event| {
            if let Update::Text(delta) = event {
                text.push_str(delta);
            }
        })
        .await
        .unwrap();

    assert!(text.contains("Hello, wörld"));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let follow_up = requests[1].json();
    let messages = follow_up["messages"].as_array().unwrap();
    let results = messages.last().unwrap()["content"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["type"], "tool_result");
    assert!(results[0].to_string().contains("1: fn main() {}"));
    assert_eq!(results[1]["is_error"], true);
    assert_eq!(results[2]["is_error"], true);
}

#[tokio::test]
async fn openai_tool_turn_is_journaled_and_replays_reasoning_and_file_results() {
    use recode_core::config::ConnectionKind;
    use recode_llm::{ConnectionSpec, HttpOptions, OpenAiResponsesProvider};
    use recode_store::{RunState, Store};
    use test_server::{Reply, TestServer};

    let first = json!({"status":"completed","model":"gpt-test","output":[
        {"type":"reasoning","id":"rs_1","encrypted_content":"encrypted"},
        {"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file","arguments":"{\"path\":\"note.txt\"}","status":"completed"}
    ]});
    let second = json!({"status":"completed","model":"gpt-test","output":[
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done."}]}
    ]});
    let server = TestServer::start(vec![
        Reply::json(200, &first.to_string()),
        Reply::json(200, &second.to_string()),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("note.txt"), "useful note\n").unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, server.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    let provider = Arc::new(OpenAiResponsesProvider::new(spec, &HttpOptions::default()).unwrap());
    let mut agent = Agent::new(provider, "gpt-test", dir.path(), dir.path()).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let mut text = String::new();
    agent
        .turn("Read the note", |event| {
            if let Update::Text(delta) = event {
                text.push_str(delta);
            }
        })
        .await
        .unwrap();

    assert_eq!(text, "Done.");
    let follow_up = server.requests()[1].json();
    assert_eq!(follow_up["input"][1]["encrypted_content"], "encrypted");
    assert_eq!(follow_up["input"][3]["type"], "function_call_output");
    assert!(
        follow_up["input"][3]["output"]
            .as_str()
            .unwrap()
            .contains("useful note")
    );
    let runs = store.runs(&take).unwrap();
    assert_eq!(runs[0].state, RunState::Finished);
    assert_eq!(store.tool_calls(&runs[0].id).unwrap().len(), 1);
    assert!(store.open_tool_calls(Some(&take)).unwrap().is_empty());
}

#[tokio::test]
async fn agent_enforces_read_before_edit_and_allows_creating_new_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("existing.txt"), "before\n").unwrap();
    let edits = json!([{"path":"existing.txt", "old_text":"before", "new_text":"after"}]);
    let prev = recode_core::ToolCall {
        id: "p".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let review_id = recode_tools::prepare(&prev, &root).unwrap().run(&root).data["review_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("patch", json!({"dry_run":false, "edits":edits.clone()})),
            MockStep::tool(
                "write_file",
                json!({"path":"existing.txt", "content":"overwritten\n"}),
            ),
            MockStep::tool(
                "write_file",
                json!({"path":"brand_new.txt", "content":"created\n"}),
            ),
            MockStep::tool("read_file", json!({"path":"existing.txt"})),
            MockStep::tool(
                "patch",
                json!({"dry_run":false, "review_id":review_id, "edits":edits}),
            ),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &root).unwrap();
    agent.turn("Update and create files", |_| {}).await.unwrap();
    let requests = provider.requests();
    let err_patch = format!("{:?}", requests[1].messages.last().unwrap().blocks);
    assert!(err_patch.contains("read_file"));
    let err_write = format!("{:?}", requests[2].messages.last().unwrap().blocks);
    assert!(err_write.contains("read_file"));
    assert_eq!(
        fs::read_to_string(root.join("brand_new.txt")).unwrap(),
        "created\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("existing.txt")).unwrap(),
        "after\n"
    );
}
