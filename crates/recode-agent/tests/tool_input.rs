//! A tool call whose input did not parse as a JSON object never runs, and its error tells the
//! model what went wrong and to send the call again.

use recode_agent::Agent;
use recode_llm::{MockProvider, MockStep};
use serde_json::{Value, json};
use std::fs;
use std::sync::Arc;

async fn result_of_call(name: &str, input: Value) -> (String, String) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "old\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::tool(name, input), MockStep::text("Finished.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Change the file", |_| {}).await.unwrap();
    let requests = provider.requests();
    let result = format!("{:?}", requests[1].messages.last().unwrap().blocks);
    let file = fs::read_to_string(dir.path().join("a.txt")).unwrap();
    (result, file)
}

#[tokio::test]
async fn a_call_whose_input_did_not_parse_says_where_and_to_send_it_again() {
    let raw = r#"{"edits": [{"path": "a.txt", "old_text": "old", "new_text": "new"}]}}"#;

    let (result, file) = result_of_call("patch", Value::String(raw.into())).await;

    assert!(result.contains("not valid JSON"), "{result}");
    assert!(result.contains("column 69"), "{result}");
    assert!(result.contains("nothing ran"), "{result}");
    assert!(result.contains("send the call again"), "{result}");
    assert_eq!(file, "old\n");
}

#[tokio::test]
async fn a_call_whose_input_is_not_an_object_says_so_for_every_tool() {
    let (result, _) = result_of_call("read_file", json!(["a.txt"])).await;

    assert!(result.contains("must be a JSON object"), "{result}");
    assert!(result.contains("send the call again"), "{result}");
}
