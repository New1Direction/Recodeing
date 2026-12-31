//! What History finds in past chats, over the dashboard's own address.

use crate::tests::{spawn_test_server, temp_dirs, test_state};
use recode_core::{Block, Gain, Message, ModelRef};
use recode_store::{NewTake, Store};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A dashboard whose open folder is `shop`, and another folder `notes`.
struct Past {
    folder: tempfile::TempDir,
    store: Store,
}

impl Past {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        for name in ["shop", "notes", "data"] {
            std::fs::create_dir(folder.path().join(name)).unwrap();
        }
        let store = Store::open(temp_dirs(folder.path()).db_file()).unwrap();
        Self { folder, store }
    }

    fn path(&self, name: &str) -> PathBuf {
        std::fs::canonicalize(self.folder.path().join(name)).unwrap()
    }

    /// A chat in the folder `name`, with a question and its answer.
    fn chat(&self, name: &str, question: &str, answer: &str) -> String {
        self.chat_at(&self.path(name), question, answer)
    }

    fn chat_at(&self, root: &Path, question: &str, answer: &str) -> String {
        let root = root.to_string_lossy().into_owned();
        let model = ModelRef::parse("anthropic/claude-sonnet-5-6").unwrap();
        let take = self
            .store
            .create_take(&NewTake::new(&root, &root, Gain::Warm, model))
            .unwrap();
        self.store
            .append_message(&take.id, &Message::user(question))
            .unwrap();
        let answer = Message::assistant(vec![Block::text(answer)]);
        self.store.append_message(&take.id, &answer).unwrap();
        take.id.to_string()
    }

    async fn asks(&self, query: &[(&str, &str)]) -> (u16, Value) {
        let dirs = temp_dirs(self.folder.path());
        let state = test_state("demo", Some(dirs.db_file()));
        let mut shared = Arc::try_unwrap(state).unwrap_or_else(|_| panic!("unique"));
        shared.dirs_override = Some(dirs);
        shared.project_dir = std::sync::RwLock::new(self.path("shop"));
        let (base, token, server) = spawn_test_server(shared).await;
        let address = format!("{base}/api/takes");
        let address = reqwest::Url::parse_with_params(&address, query).unwrap();
        let asked = reqwest::Client::new().get(address).bearer_auth(&token);
        let answer = asked.send().await.unwrap();
        let code = answer.status().as_u16();
        let body = answer.json().await.unwrap();
        server.abort();
        (code, body)
    }

    /// The ids and excerpts that `words` finds in the open folder.
    async fn finds(&self, words: &str) -> Vec<(String, String)> {
        let (code, body) = self.asks(&[("q", words)]).await;
        assert_eq!(code, 200, "{words}: {body}");
        let text = |take: &Value, name: &str| take[name].as_str().unwrap_or_default().to_owned();
        let takes = body["takes"].as_array().unwrap();
        takes
            .iter()
            .map(|take| (text(take, "id"), text(take, "excerpt")))
            .collect()
    }
}

#[tokio::test]
async fn words_find_a_chat_that_was_never_written_to_memory() {
    let past = Past::new();
    let limiter = past.chat(
        "shop",
        "Fix the limiter",
        "The boundary in rate-limit.mjs was off by one.",
    );
    past.chat("shop", "Round the prices", "Prices are rounded.");

    let found = past.finds("boundary").await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, limiter);
    assert!(found[0].1.contains("boundary"), "{found:?}");

    for (words, count) in [
        ("limiter boundary", 1),
        ("limit", 1),
        ("BOUNDARY", 1),
        ("rate-limit.mjs", 1),
        ("limiter prices", 0),
        ("\"was off by one\"", 1),
        ("\"off was by one\"", 0),
        ("nowhere", 0),
        ("??", 0),
    ] {
        assert_eq!(past.finds(words).await.len(), count, "{words}");
    }
}

#[tokio::test]
async fn without_a_question_the_newest_chats_are_listed() {
    let past = Past::new();
    let first = past.chat("shop", "One", "1");
    let second = past.chat("shop", "Two", "2");
    past.chat("notes", "Three", "3");
    let (_, body) = past.asks(&[]).await;
    let ids: Vec<_> = body["takes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|take| take["id"].clone())
        .collect();
    assert_eq!(ids.len(), 2, "{body}");
    assert!(ids.contains(&Value::from(first)) && ids.contains(&Value::from(second)));
    assert!(body["takes"][0].get("excerpt").is_none() && body["takes"][0].get("folder").is_none());
}

#[tokio::test]
async fn chats_of_other_folders_are_found_when_asked_for_and_say_where_they_are() {
    let past = Past::new();
    past.chat("shop", "Fix the limiter", "Done.");
    let other = past.chat("notes", "Write about the limiter", "Done.");
    assert_eq!(past.finds("limiter").await.len(), 1);

    let (_, body) = past.asks(&[("q", "limiter"), ("everywhere", "true")]).await;
    let takes = body["takes"].as_array().unwrap();
    assert_eq!(takes.len(), 2, "{body}");
    for take in takes {
        let folder = (take["id"] == other.as_str()).then(|| past.path("notes"));
        assert_eq!(take["folder"].as_str().map(PathBuf::from), folder, "{take}");
    }
}

#[tokio::test]
async fn a_pattern_between_slashes_is_looked_for_line_by_line() {
    let past = Past::new();
    let fixed = past.chat(
        "shop",
        "Fix it",
        "Changed src/limit.mjs\nand src/price.mjs, line 42.",
    );
    past.chat("shop", "Fix this", "Changed nothing on line forty.");
    let found = past.finds(r"/line \d+/").await;
    assert_eq!(found, [(fixed, "and src/price.mjs, line 42.".to_owned())]);
    // The model that a chat used is written above it, and was not said in it.
    assert!(past.finds("/claude-sonnet/").await.is_empty());

    let (code, body) = past.asks(&[("q", "/line (/")]).await;
    assert_eq!(code, 400);
    assert_eq!(body["error"], "bad_pattern");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("This is not a pattern: "),
        "{body}"
    );
}

#[tokio::test]
async fn a_secret_is_not_shown_where_something_was_found() {
    let past = Past::new();
    let key = format!("sk-ant-api03-{}", "a1B2".repeat(24));
    past.chat(
        "shop",
        &format!("The key for the limiter is {key}"),
        "Thank you.",
    );
    for asked in ["limiter", "/limiter/"] {
        let found = past.finds(asked).await;
        assert_eq!(found.len(), 1, "{asked}");
        assert!(
            found[0].1.contains("limiter") && !found[0].1.contains(&key),
            "{found:?}"
        );
    }
}

/// A copy that is made for a search takes more than one that is saved: a password has no shape of its own.
#[tokio::test]
async fn a_password_beside_its_name_is_not_shown_where_something_was_found() {
    let past = Past::new();
    // Made up, in the form of a real one.
    let key = format!("glpat-{}", "a1B2c3D4e5F6g7H8i9J0");
    let said = &format!("The throttle signs in with password=hunter22 and {key} today");
    past.chat("shop", said, "Thank you.");
    for asked in ["throttle", "/throttle/"] {
        let found = past.finds(asked).await;
        assert_eq!(found.len(), 1, "{asked}");
        let shown = &found[0].1;
        assert!(shown.contains("throttle"), "{shown}");
        assert!(
            !shown.contains("hunter22") && !shown.contains("glpat-a1B2"),
            "{shown}"
        );
    }
}

#[test]
fn the_chats_of_a_folder_are_listed_behind_any_number_of_others() {
    let past = Past::new();
    let link = past.path("shop").with_file_name("link");
    std::os::unix::fs::symlink(past.path("shop"), &link).unwrap();
    // The first two reads of the listing find only the newest one.
    let mut own = vec![past.chat("shop", "hello", "hello")];
    // Those of the same millisecond have no order.
    std::thread::sleep(std::time::Duration::from_millis(2));
    own.push(past.chat_at(&link, "hello", "hello"));
    for _ in 0..2_600 {
        past.chat("notes", "hello", "hello");
    }
    own.push(past.chat("shop", "hello", "hello"));
    own.reverse();
    let listed = super::find(&past.store, None, Some(&past.path("shop")), "");
    let listed = listed.unwrap_or_else(|_| panic!("the chats can be read"));
    let ids: Vec<_> = listed.iter().map(|one| one.take.id.to_string()).collect();
    assert_eq!(ids, own);
}
