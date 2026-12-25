//! Replies that hold something shaped like a credential, and ordinary code that only looks like it.

use recode_agent::{Agent, AgentError, Update};
use recode_core::{Coded, MessageKind, TakeId};
use recode_llm::{MockProvider, MockStep};
use recode_store::Store;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

const SECRET: &str = "API_TOKEN=abcdefghijklmnopqrstuvwx";

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    store: Arc<Store>,
    provider: Arc<MockProvider>,
    agent: Agent,
    take: TakeId,
    notices: Vec<String>,
}

impl World {
    async fn new(steps: Vec<MockStep>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let provider = Arc::new(MockProvider::with_steps("mock", steps));
        let mut agent = Agent::new(provider.clone(), "model", &root, &root).unwrap();
        let take = agent.attach_store(store.clone(), None).await.unwrap();
        World {
            _dir: dir,
            root,
            store,
            provider,
            agent,
            take,
            notices: Vec::new(),
        }
    }

    async fn turn(&mut self, prompt: &str) -> Result<(), AgentError> {
        let notices = &mut self.notices;
        let see = |update: Update<'_>| {
            if let Update::Notice(text) = update {
                notices.push(text.to_string());
            }
        };
        self.agent.turn(prompt, see).await
    }

    fn read(&self, file: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(file)).ok()
    }

    /// Everything that was saved, sent or shown.
    fn kept(&self) -> String {
        let saved = self.store.messages(&self.take).unwrap();
        let calls = self.store.model_calls(&self.take).unwrap();
        let sent = self.provider.requests();
        format!("{saved:?} {calls:?} {sent:?} {:?}", self.notices)
    }
}

fn write(file: &str, content: &str) -> MockStep {
    MockStep::tool("write_file", json!({"path": file, "content": content}))
}

#[tokio::test]
async fn the_model_is_told_what_was_found_and_can_write_it_another_way() {
    let mut world = World::new(vec![
        write("de.json", "{\"password\": \"Kennwort\"}"),
        write("de.json", "{\"password_label\": \"Passwort\"}"),
        MockStep::text("Done."),
        MockStep::text("Still here."),
    ])
    .await;
    world.turn("Translate the labels").await.unwrap();
    assert_eq!(
        world.read("de.json").unwrap(),
        "{\"password_label\": \"Passwort\"}"
    );
    let asked = world.provider.requests()[1]
        .messages
        .last()
        .unwrap()
        .clone();
    assert_eq!(asked.meta.kind, MessageKind::Harness);
    assert!(asked.text().contains("a quoted field called password"));
    assert_eq!(world.notices.len(), 1);
    assert!(world.notices[0].contains("not saved or run") && world.notices[0].contains("1 of 2"));
    assert!(!world.kept().contains("Kennwort"));
    // The conversation goes on.
    world.turn("And now?").await.unwrap();
}

#[tokio::test]
async fn a_model_that_keeps_writing_a_credential_is_stopped_with_the_reason() {
    let secret = || write("secret.txt", SECRET);
    let mut world = World::new(vec![secret(), secret(), secret(), MockStep::text("No.")]).await;
    let error = world.turn("Write the token down").await.unwrap_err();
    assert!(matches!(error, AgentError::ReplyWithheld(_)));
    assert_eq!(error.code(), "redaction_blocked");
    assert!(error.to_string().contains("ends in PASSWORD, SECRET"));
    assert_eq!(world.provider.requests().len(), 3);
    assert!(world.read("secret.txt").is_none());
    let everything = format!("{} {error}", world.kept());
    assert!(!everything.contains("abcdefghijklmnopqrstuvwx"));
}

#[tokio::test]
async fn the_last_request_a_turn_may_make_is_not_followed_by_another() {
    const MOST: usize = 100;
    let mut steps = vec![MockStep::tool("list_files", json!({})); MOST - 1];
    steps.push(write("secret.txt", SECRET));
    steps.push(MockStep::text("No."));
    let mut world = World::new(steps).await;
    let error = world.turn("Write the token down").await.unwrap_err();
    assert_eq!(error.code(), "redaction_blocked");
    assert_eq!(world.provider.requests().len(), MOST);
    assert!(!world.notices.iter().any(|n| n.contains("Asking")));
}

#[tokio::test]
async fn code_that_only_names_a_secret_is_written_and_read_as_it_is() {
    let files = [
        ("form.js", "const PLOTS = 240;\nconst MIN_PASSWORD = 10;\n"),
        (
            "release.yml",
            "env:\n  GH_TOKEN: ${{ github.token }}\n  NPM_TOKEN: ${{ secrets.NPM_TOKEN }}\n",
        ),
        (
            "config.py",
            "import os\n\nDB_PASSWORD = os.environ[\"DB_PASSWORD\"]\n",
        ),
        (
            "compose.yml",
            "DATABASE_URL: postgres://app:${DB_PASSWORD}@db/app\n",
        ),
    ];
    let mut steps: Vec<MockStep> = files.iter().map(|(name, text)| write(name, text)).collect();
    steps.push(MockStep::tool("read_file", json!({"path": "release.yml"})));
    steps.push(MockStep::text("Done."));
    let mut world = World::new(steps).await;
    world.turn("Set the project up").await.unwrap();
    for (name, text) in files {
        assert_eq!(world.read(name).as_deref(), Some(text));
    }
    assert!(world.notices.is_empty(), "{:?}", world.notices);
    assert!(!world.kept().contains("REDACTED"));
}
