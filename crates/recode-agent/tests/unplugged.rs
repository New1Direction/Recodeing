//! Unplugged mode with the mock provider: one tool, its own prompt, a meter after each step, and
//! a context file the model edits through `execute_command`. No network, no real model.

use recode_agent::{Agent, Update};
use recode_core::{Block, LlmError, Message, MessageKind, Part};
use recode_llm::{MockProvider, MockStep};
use recode_store::Store;
use serde_json::json;
use std::sync::Arc;

/// Every tool result text in a request, joined.
fn result_text(messages: &[Message]) -> String {
    let mut out = String::new();
    for message in messages {
        for block in &message.blocks {
            match block {
                Block::ToolResult { parts, .. } => {
                    for part in parts {
                        if let Part::Text { text } = part {
                            out.push_str(text);
                            out.push('\n');
                        }
                    }
                }
                Block::Text { text } if message.meta.kind == MessageKind::ToolResults => {
                    out.push_str(text);
                    out.push('\n');
                }
                _ => {}
            }
        }
    }
    out
}

/// A shell step that sets `f` to this test's context file, found by a word only this test's
/// prompt holds. Other tests' context folders can vanish while `grep` reads them (their runs end),
/// and `grep` then exits 2 even though it found the file, so its status is not used.
fn find_comp(word: &str) -> String {
    format!(
        "f=$(grep -l {word} \"${{TMPDIR:-/tmp}}\"/recode-comp-*/context.json 2>/dev/null | head -n 1); [ -n \"$f\" ]"
    )
}

/// A command that finds this test's context file and replaces every run of 100 or more `x` in it
/// with `cut`.
fn edit_command(word: &str) -> String {
    format!(
        "{find} && sed -i.bak 's/xxxxxxxxxx\\(x\\)*/cut/g' \"$f\" && rm -f \"$f.bak\" && echo edited",
        find = find_comp(word)
    )
}

const LONG_OUTPUT: &str = "printf 'x%.0s' $(seq 1 3000); echo";

#[tokio::test]
async fn unplugged_offers_one_tool_its_own_prompt_and_a_meter_line() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("execute_command", json!({"command": "echo hi"})),
            MockStep::text("Said hi."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.set_unplugged(true);
    let mut meters = Vec::new();
    agent
        .turn("Say hi", |update| {
            if let Update::Meter(line) = update {
                meters.push(line.to_string());
            }
        })
        .await
        .unwrap();

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests.iter().all(|r| r.system_is_whole),
        "a harness with its own prompt must not put it in front of this one"
    );
    let names: Vec<_> = requests[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["execute_command"]);
    assert_eq!(
        requests[0].system.len(),
        1,
        "one system part and nothing else"
    );
    let system = &requests[0].system[0].text;
    assert!(
        system.contains("Nothing else is decided for you"),
        "{system}"
    );
    assert!(
        system.contains("recode-comp-"),
        "the prompt names the context file"
    );
    assert!(!system.contains("You are Recode,"), "{system}");
    assert_eq!(
        requests[0].system, requests[1].system,
        "the prompt stays cache-stable"
    );

    let results = result_text(&requests[1].messages);
    assert!(results.contains("hi"), "{results}");
    assert!(results.contains("[meter] step 1 · "), "{results}");
    // The person sees the same meter line the model does.
    assert_eq!(meters.len(), 1, "{meters:?}");
    assert!(meters[0].starts_with("[meter] step 1 · "), "{meters:?}");
    assert!(results.contains(&meters[0]), "{results}");
}

#[tokio::test]
async fn an_edit_to_the_context_file_is_what_the_next_request_sends_and_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let word = "unpluggedword4471";
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("execute_command", json!({"command": LONG_OUTPUT})),
            MockStep::tool("execute_command", json!({"command": edit_command(word)})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.set_unplugged(true);
    agent
        .turn(&format!("Print a long line ({word})"), |_| {})
        .await
        .unwrap();

    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    let long = "x".repeat(3000);
    assert!(result_text(&requests[1].messages).contains(&long));

    let third = &requests[2].messages;
    let sent = result_text(third);
    assert!(
        !sent.contains(&long),
        "the edited context leaves the long line out"
    );
    assert!(sent.contains("cut"), "{sent}");
    assert!(
        sent.contains("[context file] your edit is now your context"),
        "{sent}"
    );
    assert_eq!(third[0].meta.kind, MessageKind::BounceSummary);
    assert!(third[0].text().starts_with("[Recodeing comp]"));
    assert_eq!(third[1].text(), format!("Print a long line ({word})"));

    // The take keeps everything; its context is what was sent, plus the final reply.
    let stored = store.messages(&take).unwrap();
    assert!(
        stored
            .iter()
            .any(|m| result_text(std::slice::from_ref(&m.message)).contains(&long)),
        "the original output is still stored"
    );
    let context: Vec<Message> = store
        .context(&take)
        .unwrap()
        .into_iter()
        .map(|m| m.message)
        .collect();
    assert_eq!(context.len(), third.len() + 1);
    assert!(!result_text(&context).contains(&long));
    assert_eq!(context.last().unwrap().text(), "Done.");
}

#[tokio::test]
async fn a_provider_refusal_of_the_edited_context_brings_back_the_context_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let word = "unpluggedword9902";
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("execute_command", json!({"command": LONG_OUTPUT})),
            MockStep::tool("execute_command", json!({"command": edit_command(word)})),
            MockStep::fail_with(&LlmError::InvalidRequest {
                status: 400,
                message: "messages.1: thinking blocks cannot be modified".into(),
            }),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.set_unplugged(true);
    agent
        .turn(&format!("Print a long line ({word})"), |_| {})
        .await
        .unwrap();

    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    let long = "x".repeat(3000);
    assert!(!result_text(&requests[2].messages).contains(&long));
    let fourth = &requests[3].messages;
    assert!(
        result_text(fourth).contains(&long),
        "the context before the edit is back"
    );
    assert!(fourth[0].text().contains("refused"), "{}", fourth[0].text());
    assert!(
        fourth[0].text().contains("HTTP 400"),
        "{}",
        fourth[0].text()
    );
}

#[tokio::test]
async fn an_edit_that_breaks_the_rules_is_refused_and_the_model_is_told_why() {
    let dir = tempfile::tempdir().unwrap();
    let word = "unpluggedword5150";
    let delete_prompt = format!(
        "{find} && printf '{{\"format\":\"recode-context@v1\",\"items\":[]}}' > \"$f\" && echo emptied",
        find = find_comp(word)
    );
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("execute_command", json!({"command": "echo one"})),
            MockStep::tool("execute_command", json!({"command": delete_prompt})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.set_unplugged(true);
    agent
        .turn(&format!("Try to forget the task ({word})"), |_| {})
        .await
        .unwrap();

    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    let third = &requests[2].messages;
    assert_eq!(third[0].text(), format!("Try to forget the task ({word})"));
    let sent = result_text(third);
    assert!(
        sent.contains("your edit was not used: pinned item"),
        "{sent}"
    );
    assert!(sent.contains("one"), "{sent}");
}

#[tokio::test]
async fn plugged_in_agents_are_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Hello.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let mut meters = 0;
    agent
        .turn("Hi", |update| {
            if let Update::Meter(_) = update {
                meters += 1;
            }
        })
        .await
        .unwrap();
    assert_eq!(meters, 0);
    let request = &provider.requests()[0];
    assert!(!request.system_is_whole);
    assert!(request.tools.len() > 1);
    assert!(request.system[0].text.starts_with("You are Recode,"));
    assert!(!agent.is_unplugged());
}
