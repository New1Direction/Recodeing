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
//!
//! A read counts only while the file is still what was read. A call that replaces or deletes text
//! it did not write out is refused once something else has changed the file, in the same session or
//! while the session was closed.

use recode_agent::{Agent, Update};
use recode_llm::mock::REVIEW_ID_PLACEHOLDER;
use recode_llm::{MockProvider, MockStep};
use recode_store::Store;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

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

/// Read `a.txt`, let something else change it to `now`, then run `steps` in the next message.
/// Returns what the model was told after each of them.
async fn after_outside_change(
    dir: &Path,
    now: impl AsRef<[u8]>,
    steps: Vec<MockStep>,
) -> Vec<String> {
    fs::write(dir.join("a.txt"), FILE).unwrap();
    let mut script = vec![read_a(), MockStep::text("Read.")];
    script.extend(steps);
    script.push(MockStep::text("Done."));
    let provider = Arc::new(MockProvider::with_steps("mock", script));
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

fn read_a() -> MockStep {
    MockStep::tool("read_file", json!({"path": "a.txt"}))
}

fn rewrite_a(content: &str) -> MockStep {
    MockStep::tool("write_file", json!({"path": "a.txt", "content": content}))
}

async fn patch_twice_after_outside_change(dir: &Path, now: &str, edits: Value) -> Vec<String> {
    let patch = MockStep::tool("patch", json!({"dry_run": false, "edits": edits}));
    after_outside_change(dir, now, vec![patch.clone(), patch]).await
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

const THEIRS: &str = "keep\nold\nkeep # theirs\n";

/// A one-pixel image.
const PNG: &[u8] =
    b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\
\0\0\0\rIDATx\x9cc\xf8\xcf\xc0\xf0\x1f\0\x05\0\x01\xff\x89\x99=\x1d\0\0\0\0IEND\xaeB`\x82";

#[tokio::test]
async fn a_rewrite_of_a_file_changed_elsewhere_is_refused_until_it_is_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let steps = vec![rewrite_a("mine\n"), read_a(), rewrite_a("mine # theirs\n")];
    let results = after_outside_change(dir.path(), THEIRS, steps).await;

    assert!(refused_until_read(&results[0]), "{}", results[0]);
    assert!(
        results[0].contains("changed since you read it"),
        "{}",
        results[0]
    );
    // The other change was still there to be read, and the read opened the way.
    assert!(results[1].contains("keep # theirs"), "{}", results[1]);
    assert!(results[2].contains("is_error: false"), "{}", results[2]);
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "mine # theirs\n"
    );
}

#[tokio::test]
async fn a_delete_of_a_file_changed_elsewhere_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let edits = json!([{"path": "a.txt", "op": "delete"}]);
    let apply = json!({"dry_run": false, "review_id": REVIEW_ID_PLACEHOLDER, "edits": edits});
    let steps = vec![preview(edits), MockStep::tool("patch", apply)];
    let results = after_outside_change(dir.path(), THEIRS, steps).await;

    assert!(refused_until_read(&results[1]), "{}", results[1]);
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        THEIRS
    );
}

#[tokio::test]
async fn a_rewrite_after_an_exact_edit_that_kept_another_change_is_refused() {
    // The edit's result says the file had changed. It does not show the model what changed.
    let dir = tempfile::tempdir().unwrap();
    let patch = json!({"dry_run": false, "edits": change_old()});
    let steps = vec![MockStep::tool("patch", patch), rewrite_a("mine\n")];
    let results = after_outside_change(dir.path(), THEIRS, steps).await;

    assert!(refused_until_read(&results[1]), "{}", results[1]);
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "keep\nnew\nkeep # theirs\n"
    );
}

#[tokio::test]
async fn a_rewrite_of_a_file_that_is_no_longer_text_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let theirs = [0xff, 0xfe, 0x00, 0x01];
    let results = after_outside_change(dir.path(), theirs, vec![rewrite_a("mine\n")]).await;

    assert!(refused_until_read(&results[0]), "{}", results[0]);
    // Reading it again cannot work, so the refusal names another way on.
    assert!(results[0].contains("move it aside"), "{}", results[0]);
    assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), theirs);
}

#[tokio::test]
async fn a_text_file_that_became_an_image_can_be_rewritten_once_it_is_read_again() {
    // An image has no text hash. The hash of the text it replaced must not outlive the new read.
    let dir = tempfile::tempdir().unwrap();
    let steps = vec![rewrite_a("mine\n"), read_a(), rewrite_a("mine\n")];
    let results = after_outside_change(dir.path(), PNG, steps).await;

    assert!(refused_until_read(&results[0]), "{}", results[0]);
    assert!(results[1].contains("is_error: false"), "{}", results[1]);
    assert!(results[2].contains("is_error: false"), "{}", results[2]);
}

#[tokio::test]
async fn the_models_own_writes_never_ask_for_a_new_read() {
    let dir = tempfile::tempdir().unwrap();
    let patch = json!({"dry_run": false, "edits": [
        {"path": "a.txt", "old_text": "first", "new_text": "second"},
    ]});
    let steps = vec![
        read_a(),
        rewrite_a("first\n"),
        MockStep::tool("patch", patch),
        rewrite_a("third\n"),
        MockStep::text("Done."),
    ];
    let results = turn(dir.path(), steps).await;

    for result in &results {
        assert!(result.contains("is_error: false"), "{result}");
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "third\n"
    );
}

/// Run `first` in a saved session, doing `during` to the project after each tool result and before
/// the step is saved. Close it, do `between` to the project, then reopen the session and rewrite
/// `a.txt`. Returns what the model was told about the rewrite.
async fn rewrite_after_reopening(
    dir: &Path,
    first: Vec<MockStep>,
    during: impl Fn(&Path),
    between: impl FnOnce(&Path),
) -> String {
    let project = dir.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), FILE).unwrap();
    let store = Arc::new(Store::open(dir.join("recode.db")).unwrap());
    let provider = Arc::new(MockProvider::with_steps("mock", first));
    let mut agent = Agent::new(provider, "mock", &project, &project).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let after_result = |update: Update<'_>| {
        if matches!(update, Update::ToolResult(_)) {
            during(&project);
        }
    };
    agent.turn("Look at a.txt", after_result).await.unwrap();
    drop(agent);

    // File times may lag the clock by one kernel tick (10 ms at most).
    tokio::time::sleep(Duration::from_millis(50)).await;
    between(&project);

    let steps = vec![rewrite_a("mine\n"), MockStep::text("Done.")];
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "mock", &project, &project).unwrap();
    let take = Some(take.to_string());
    agent.attach_store(store, take).await.unwrap();
    agent.turn("Rewrite a.txt", |_| {}).await.unwrap();
    let requests = provider.requests();
    format!("{:?}", requests[1].messages.last().unwrap().blocks)
}

#[tokio::test]
async fn a_rewrite_of_a_file_changed_while_the_session_was_closed_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let first = vec![read_a(), MockStep::text("Read.")];
    let result = rewrite_after_reopening(
        dir.path(),
        first,
        |_| {},
        |project| {
            fs::write(project.join("a.txt"), THEIRS).unwrap();
        },
    )
    .await;

    assert!(refused_until_read(&result), "{result}");
    assert_eq!(
        fs::read_to_string(dir.path().join("project/a.txt")).unwrap(),
        THEIRS
    );
}

#[cfg(unix)]
#[tokio::test]
async fn an_older_file_moved_into_place_while_the_session_was_closed_counts_as_a_change() {
    // Its modification time is from before the read. Only its change time shows the move.
    let dir = tempfile::tempdir().unwrap();
    let older = dir.path().join("older.txt");
    fs::write(&older, THEIRS).unwrap();
    let first = vec![read_a(), MockStep::text("Read.")];
    let result = rewrite_after_reopening(
        dir.path(),
        first,
        |_| {},
        |project| {
            fs::rename(&older, project.join("a.txt")).unwrap();
        },
    )
    .await;

    assert!(refused_until_read(&result), "{result}");
}

#[tokio::test]
async fn reopening_a_session_keeps_its_reads_of_files_nothing_changed() {
    let read = vec![read_a(), MockStep::text("Read.")];
    let wrote = vec![read_a(), rewrite_a("first\n"), MockStep::text("Wrote.")];
    for first in [read, wrote] {
        let dir = tempfile::tempdir().unwrap();
        let result = rewrite_after_reopening(dir.path(), first, |_| {}, |_| {}).await;
        assert!(result.contains("is_error: false"), "{result}");
    }
}

#[tokio::test]
async fn a_change_made_later_in_the_step_that_read_the_file_still_counts_after_reopening() {
    // A step is saved when all its calls are done, which can be long after the read.
    let dir = tempfile::tempdir().unwrap();
    let first = vec![read_a(), MockStep::text("Read.")];
    let edit = |project: &Path| {
        std::thread::sleep(Duration::from_millis(50));
        fs::write(project.join("a.txt"), THEIRS).unwrap();
    };
    let result = rewrite_after_reopening(dir.path(), first, edit, |_| {}).await;

    assert!(refused_until_read(&result), "{result}");
}

/// One saved session reads `a.txt`. The file then changes to `now`, and a second session reads
/// that. Switch the second to the first and run `steps`. Returns what the model was told after
/// each of them.
async fn after_switching_sessions(dir: &Path, now: &str, steps: Vec<MockStep>) -> Vec<String> {
    let project = dir.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), FILE).unwrap();
    let store = Arc::new(Store::open(dir.join("recode.db")).unwrap());
    let read = vec![read_a(), MockStep::text("Read.")];
    let provider = Arc::new(MockProvider::with_steps("mock", read.clone()));
    let mut agent = Agent::new(provider, "mock", &project, &project).unwrap();
    let earlier = agent.attach_store(store.clone(), None).await.unwrap();
    agent.turn("Read a.txt", |_| {}).await.unwrap();
    drop(agent);

    tokio::time::sleep(Duration::from_millis(50)).await;
    fs::write(project.join("a.txt"), now).unwrap();
    let script = [read, steps, vec![MockStep::text("Done.")]].concat();
    let provider = Arc::new(MockProvider::with_steps("mock", script));
    let mut agent = Agent::new(provider.clone(), "mock", &project, &project).unwrap();
    agent.attach_store(store, None).await.unwrap();
    agent.turn("Read a.txt", |_| {}).await.unwrap();
    agent.resume_saved_take(earlier.as_str()).await.unwrap();
    agent.turn("Change a.txt", |_| {}).await.unwrap();
    provider
        .requests()
        .iter()
        .skip(3)
        .map(|request| format!("{:?}", request.messages.last().unwrap().blocks))
        .collect()
}

#[tokio::test]
async fn switching_sessions_does_not_carry_a_read_into_one_that_never_saw_it() {
    let dir = tempfile::tempdir().unwrap();
    let results = after_switching_sessions(dir.path(), THEIRS, vec![rewrite_a("mine\n")]).await;

    assert!(refused_until_read(&results[0]), "{}", results[0]);
}

#[tokio::test]
async fn a_read_after_switching_sessions_shows_the_file_and_not_a_pointer_to_the_other_session() {
    let dir = tempfile::tempdir().unwrap();
    let long = format!("{}keep # theirs\n", "keep\n".repeat(1000));
    let results = after_switching_sessions(dir.path(), &long, vec![read_a()]).await;

    assert!(results[0].contains("# theirs"), "{:.300}", results[0]);
}
