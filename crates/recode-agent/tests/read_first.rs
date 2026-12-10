//! An edit of a file the model has not read is refused, and the refusal names every such file in
//! the call, so one round of reads is enough before the same call is sent again.

use recode_agent::Agent;
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::fs;
use std::sync::Arc;

#[tokio::test]
async fn a_patch_of_unread_files_names_them_all_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(dir.path().join(name), "old\n").unwrap();
    }
    let edits: Vec<_> = ["a.txt", "b.txt", "c.txt"]
        .iter()
        .map(|name| json!({"path": name, "old_text": "old", "new_text": "new"}))
        .collect();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path": "b.txt"})),
            MockStep::tool("patch", json!({"dry_run": true, "edits": edits})),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();

    agent.turn("Change the files", |_| {}).await.unwrap();

    let requests = provider.requests();
    let result = format!("{:?}", requests[2].messages.last().unwrap().blocks);
    assert!(result.contains("`a.txt`, `c.txt`"), "{result}");
    assert!(!result.contains("b.txt"), "{result}");
    assert!(result.contains("nothing was written"), "{result}");
    assert!(result.contains("send the same call again"), "{result}");
    for name in ["a.txt", "b.txt", "c.txt"] {
        assert_eq!(fs::read_to_string(dir.path().join(name)).unwrap(), "old\n");
    }
}
