//! An edit of a file the model has not read is refused, and the refusal names every such file in
//! the call, so one round of reads is enough before the same call is sent again.
//!
//! The exception is a direct patch whose replacements each match exactly once: it writes out the
//! text it replaces, so it needs no read. A `replace_all` replacement does, and the tests below
//! that check refusals use one.
//!
//! A patch preview (`dry_run`) needs no read: it writes nothing. An apply by the `review_id` of a
//! preview this agent made needs no read either, for its replacements only: they are the regions
//! the preview matched, in a file unchanged since. Nothing else counts a preview as a read.

use recode_agent::Agent;
use recode_llm::mock::REVIEW_ID_PLACEHOLDER;
use recode_llm::{MockProvider, MockStep};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;

const FILE: &str = "keep\nold\nkeep\n";

/// Run one turn of `steps` in a project holding `a.txt`, and return the tool results the model
/// saw, one string per step after the first.
async fn turn(dir: &Path, steps: Vec<MockStep>) -> Vec<String> {
    fs::write(dir.join("a.txt"), FILE).unwrap();
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "mock", dir, dir).unwrap();
    agent.turn("Change a.txt", |_| {}).await.unwrap();
    provider
        .requests()
        .iter()
        .skip(1)
        .map(|request| format!("{:?}", request.messages.last().unwrap().blocks))
        .collect()
}

fn preview(edits: Value) -> MockStep {
    MockStep::tool("patch", json!({"dry_run": true, "edits": edits}))
}

/// Whether a tool result refuses to edit `a.txt` until it is read. A direct patch is refused by the
/// patch tool's own check and anything else by the agent's; they word it differently.
fn refused_until_read(result: &str) -> bool {
    result.contains("a.txt")
        && result.contains("with read_file before")
        && result.contains("nothing was written")
}

fn change_old() -> Value {
    json!([{"path": "a.txt", "old_text": "old", "new_text": "new"}])
}

fn change_old_everywhere() -> Value {
    json!([{"path": "a.txt", "old_text": "old", "new_text": "new", "replace_all": true}])
}

#[tokio::test]
async fn a_direct_patch_that_writes_out_the_text_it_replaces_needs_no_read() {
    // The model often reads with a shell command, which records no read. Its exact text, matched
    // once, shows it has seen what it replaces.
    let dir = tempfile::tempdir().unwrap();
    let results = turn(
        dir.path(),
        vec![
            MockStep::tool("patch", json!({"dry_run": false, "edits": change_old()})),
            MockStep::text("Done."),
        ],
    )
    .await;

    assert!(results[0].contains("Applied 1 edit(s)"), "{}", results[0]);
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "keep\nnew\nkeep\n"
    );
}

#[tokio::test]
async fn a_patch_of_unread_files_names_them_all_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(dir.path().join(name), "old\n").unwrap();
    }
    let edits: Vec<_> = ["a.txt", "b.txt", "c.txt"]
        .iter()
        .map(
            |name| json!({"path": name, "old_text": "old", "new_text": "new", "replace_all": true}),
        )
        .collect();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path": "b.txt"})),
            MockStep::tool("patch", json!({"dry_run": false, "edits": edits})),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();

    agent.turn("Change the files", |_| {}).await.unwrap();

    // A direct patch is refused by the patch tool's own check, which quotes names its own way.
    let requests = provider.requests();
    let result = format!("{:?}", requests[2].messages.last().unwrap().blocks);
    assert!(
        result.contains("a.txt") && result.contains("c.txt"),
        "{result}"
    );
    assert!(!result.contains("b.txt"), "{result}");
    assert!(result.contains("nothing was written"), "{result}");
    assert!(result.contains("send the same"), "{result}");
    for name in ["a.txt", "b.txt", "c.txt"] {
        assert_eq!(fs::read_to_string(dir.path().join(name)).unwrap(), "old\n");
    }
}

#[tokio::test]
async fn an_apply_by_the_review_id_of_its_own_dry_run_needs_no_read() {
    let dir = tempfile::tempdir().unwrap();
    let afterwards =
        json!([{"path": "a.txt", "old_text": "new", "new_text": "newer", "replace_all": true}]);
    let results = turn(
        dir.path(),
        vec![
            preview(change_old()),
            MockStep::tool(
                "patch",
                json!({"dry_run": false, "review_id": REVIEW_ID_PLACEHOLDER}),
            ),
            MockStep::tool("patch", json!({"dry_run": false, "edits": afterwards})),
            MockStep::text("Done."),
        ],
    )
    .await;

    assert!(results[0].contains("Review ID: "), "{}", results[0]);
    assert!(results[1].contains("Applied 1 edit(s)"), "{}", results[1]);
    // The apply is not a read either: a free edit of the same file still needs one.
    assert!(refused_until_read(&results[2]), "{}", results[2]);
    let after = fs::read_to_string(dir.path().join("a.txt")).unwrap();
    assert_eq!(after, "keep\nnew\nkeep\n");
}

#[tokio::test]
async fn a_free_edit_after_only_a_dry_run_is_refused_anywhere_in_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere =
        json!([{"path": "a.txt", "old_text": "keep", "new_text": "kept", "replace_all": true}]);
    let results = turn(
        dir.path(),
        vec![
            preview(change_old()),
            MockStep::tool(
                "patch",
                json!({"dry_run": false, "edits": change_old_everywhere()}),
            ),
            MockStep::tool("patch", json!({"dry_run": false, "edits": elsewhere})),
            MockStep::text("Done."),
        ],
    )
    .await;

    assert!(results[0].contains("Review ID: "), "{}", results[0]);
    for refused in &results[1..3] {
        assert!(refused_until_read(refused), "{refused}");
    }
    assert_eq!(fs::read_to_string(dir.path().join("a.txt")).unwrap(), FILE);
}

#[tokio::test]
async fn a_review_id_this_agent_did_not_preview_still_needs_a_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.txt"), FILE).unwrap();
    // A preview made outside this agent, as another agent or a script could.
    let call = recode_core::ToolCall {
        id: "p".into(),
        name: "patch".into(),
        input: json!({"dry_run": true, "edits": change_old()}),
    };
    let elsewhere = recode_tools::prepare(&call, &root).unwrap().run(&root);
    let review_id = elsewhere.data["review_id"].as_str().unwrap().to_owned();
    let results = turn(
        &root,
        vec![
            MockStep::tool(
                "patch",
                json!({"dry_run": false, "review_id": review_id, "edits": change_old()}),
            ),
            MockStep::text("Done."),
        ],
    )
    .await;

    assert!(refused_until_read(&results[0]), "{}", results[0]);
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), FILE);
}

#[tokio::test]
async fn a_delete_by_review_id_still_needs_a_read() {
    // A replacement's region is text the model wrote out; a deleted file's content is not.
    let dir = tempfile::tempdir().unwrap();
    let results = turn(
        dir.path(),
        vec![
            preview(json!([{"path": "a.txt", "op": "delete"}])),
            MockStep::tool(
                "patch",
                json!({"dry_run": false, "review_id": REVIEW_ID_PLACEHOLDER}),
            ),
            MockStep::text("Done."),
        ],
    )
    .await;

    assert!(results[0].contains("Review ID: "), "{}", results[0]);
    assert!(refused_until_read(&results[1]), "{}", results[1]);
    assert_eq!(fs::read_to_string(dir.path().join("a.txt")).unwrap(), FILE);
}

#[tokio::test]
async fn agent_enforces_read_before_edit_and_allows_creating_new_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("existing.txt"), "before\n").unwrap();
    // replace_all needs a read; an exact edit matched once would not.
    let edits =
        json!([{"path":"existing.txt","old_text":"before","new_text":"after","replace_all":true}]);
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

/// Read `a.txt`, let something else change it to `now`, then send the same direct patch twice.
/// Returns what the model was told each time.
async fn patch_twice_after_outside_change(dir: &Path, now: &str, edits: Value) -> Vec<String> {
    fs::write(dir.join("a.txt"), FILE).unwrap();
    let patch = json!({"dry_run": false, "edits": edits});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path": "a.txt"})),
            MockStep::text("Read."),
            MockStep::tool("patch", patch.clone()),
            MockStep::tool("patch", patch),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir, dir).unwrap();
    agent.turn("Read a.txt", |_| {}).await.unwrap();
    fs::write(dir.join("a.txt"), now).unwrap();
    agent.turn("Change a.txt", |_| {}).await.unwrap();
    provider
        .requests()
        .iter()
        .skip(3)
        .map(|request| format!("{:?}", request.messages.last().unwrap().blocks))
        .collect()
}

#[tokio::test]
async fn an_exact_edit_applies_to_a_read_file_changed_elsewhere_and_keeps_that_change() {
    // The same edit of a file the model never read is applied, so having read it must not make
    // the edit fail.
    let dir = tempfile::tempdir().unwrap();
    let results =
        patch_twice_after_outside_change(dir.path(), "keep\nold\nkeep # theirs\n", change_old())
            .await;

    assert!(results[0].contains("Applied 1 edit(s)"), "{}", results[0]);
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "keep\nnew\nkeep # theirs\n"
    );
    assert!(
        results[0].contains("Changed by something else since you read it: `a.txt`"),
        "{}",
        results[0]
    );
}

#[tokio::test]
async fn an_edit_whose_text_was_changed_elsewhere_is_refused_and_shows_the_current_text() {
    let dir = tempfile::tempdir().unwrap();
    let theirs = "keep\nold but theirs\nkeep\n";
    let edits = json!([{"path": "a.txt", "old_text": "old\nkeep", "new_text": "new\nkeep"}]);
    let results = patch_twice_after_outside_change(dir.path(), theirs, edits).await;

    assert!(
        results[0].contains("did not match") && results[0].contains("old but theirs"),
        "{}",
        results[0]
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        theirs
    );
}

#[tokio::test]
async fn a_replace_all_of_a_file_changed_elsewhere_still_needs_a_new_read() {
    // It could reach an `old` the model never saw, even after an exact edit of the same file.
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), FILE).unwrap();
    let keep_all =
        json!([{"path": "a.txt", "old_text": "keep", "new_text": "kept", "replace_all": true}]);
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path": "a.txt"})),
            MockStep::text("Read."),
            MockStep::tool("patch", json!({"dry_run": false, "edits": change_old()})),
            MockStep::tool("patch", json!({"dry_run": false, "edits": keep_all})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Read a.txt", |_| {}).await.unwrap();
    fs::write(dir.path().join("a.txt"), "keep\nold\nkeep\nkeep # theirs\n").unwrap();
    agent.turn("Change a.txt", |_| {}).await.unwrap();

    let last = format!(
        "{:?}",
        provider.requests()[4].messages.last().unwrap().blocks
    );
    assert!(last.contains("is_error: true"), "{last}");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "keep\nnew\nkeep\nkeep # theirs\n"
    );
}
