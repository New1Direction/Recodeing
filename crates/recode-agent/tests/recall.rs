//! `recall_search`, when the memory files have no match and the saved conversations are searched.

use recode_agent::Agent;
use recode_core::{Block, Message, ModelRef, Part};
use recode_llm::{MockProvider, MockStep};
use recode_store::{NewTake, Store};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

struct Place {
    _top: tempfile::TempDir,
    root: PathBuf,
    memory: PathBuf,
    store: Arc<Store>,
}

impl Place {
    fn new() -> Self {
        let top = tempfile::tempdir().unwrap();
        let folder = top.path().canonicalize().unwrap();
        let root = folder.join("project");
        std::fs::create_dir(&root).unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        Self {
            _top: top,
            root,
            memory: folder.join("memory"),
            store,
        }
    }

    /// Save a conversation in `folder` in which the person said `text`. Returns its id.
    fn save(&self, folder: &str, text: &str) -> String {
        let model = ModelRef::new("mock", "scripted");
        let take = NewTake::new(folder, folder, Default::default(), model);
        let id = self.store.create_take(&take).unwrap().id;
        self.store
            .append_message(&id, &Message::user(text))
            .unwrap();
        id.to_string()
    }

    fn own(&self, text: &str) -> String {
        self.save(&self.root.display().to_string(), text)
    }

    /// What the agent is told when it searches: whether it failed, and the text.
    async fn search(&self, input: Value) -> (bool, String) {
        self.search_after("go on", input).await
    }

    /// Like `search`, in a conversation in which the person said `text`.
    async fn search_after(&self, text: &str, input: Value) -> (bool, String) {
        let steps = vec![
            MockStep::tool("recall_search", input),
            MockStep::text("Done."),
        ];
        let provider = Arc::new(MockProvider::with_steps("mock", steps));
        let mut agent = Agent::new(provider.clone(), "model", &self.root, &self.root).unwrap();
        agent.set_memory_dir(self.memory.clone());
        agent.attach_store(self.store.clone(), None).await.unwrap();
        agent.turn(text, |_| {}).await.unwrap();
        let request = provider.requests().pop().unwrap();
        let results = request.messages.iter().flat_map(|message| &message.blocks);
        let mut answers = results.filter_map(|block| match block {
            Block::ToolResult {
                is_error, parts, ..
            } => match &parts[..] {
                [Part::Text { text }] => Some((*is_error, text.clone())),
                _ => None,
            },
            _ => None,
        });
        answers.next().unwrap()
    }

    /// The conversations a search finds, best first.
    async fn found(&self, input: Value) -> Vec<String> {
        let (failed, text) = self.search(input).await;
        assert!(!failed, "{text}");
        let answer: Value = serde_json::from_str(&text).unwrap();
        let matches = answer["matches"].as_array().unwrap().iter();
        matches
            .map(|found| found["take_id"].as_str().unwrap().to_string())
            .collect()
    }
}

#[tokio::test]
async fn other_projects_do_not_hide_what_was_said_in_this_one() {
    let place = Place::new();
    let own = place
        .own("Somewhere in a longer plan for the garden we also said to plant the beans in May.");
    // Shorter, so each is the better match.
    for _ in 0..600 {
        place.save("/elsewhere", "beans");
    }
    let found = place.found(json!({"query": "beans"})).await;
    assert_eq!(found, std::slice::from_ref(&own));
    let all = place
        .found(json!({"query": "beans", "scope": "all", "limit": 25}))
        .await;
    assert_eq!(all.len(), 25);
    assert!(!all.contains(&own));
}

#[tokio::test]
async fn as_many_are_found_as_were_asked_for() {
    let place = Place::new();
    for _ in 0..30 {
        place.own("beans");
    }
    for limit in [3, 25] {
        let found = place.found(json!({"query": "beans", "limit": limit})).await;
        assert_eq!(found.len(), limit);
    }
}

#[tokio::test]
async fn the_words_are_text_and_not_the_filters_of_another_search() {
    for query in [
        "error: cannot find `Bean`",
        "src/garden.rs",
        "\"rust: 1.92",
        "garden.rs -> error:",
    ] {
        let place = Place::new();
        let text =
            "It says error: cannot find `Bean` in src/garden.rs, and \"rust: 1.92\" is needed.";
        let own = place.own(text);
        place.own("something else");
        let found = place.found(json!({"query": query})).await;
        assert_eq!(found, [own], "{query}");
    }
    // A filter would list every conversation of the project, and so would no word at all.
    for query in ["kind:any", "->"] {
        let place = Place::new();
        place.own("something else");
        let found = place.found(json!({"query": query})).await;
        assert_eq!(found, [""; 0], "{query}");
    }
}

#[tokio::test]
async fn a_search_that_failed_does_not_say_that_nothing_was_found() {
    let place = Place::new();
    place.own("a b c");
    let (failed, text) = place.search(json!({"query": "a ".repeat(100)})).await;
    assert!(failed && text.contains("fewer words"), "{text}");
}

/// What the agent does is written to the memory files, its searches as well. So the words are there the
/// next time, and the conversation that was found the first time is not.
#[tokio::test]
async fn a_search_finds_the_same_conversation_again() {
    let place = Place::new();
    let own = place.own("We said to plant the beans in May.");
    for time in 1..=9 {
        let found = place.found(json!({"query": "beans"})).await;
        let times = found.iter().filter(|take| **take == own).count();
        assert_eq!(times, 1, "search {time}: {found:?}");
    }
}

#[tokio::test]
async fn memory_and_the_saved_conversations_share_the_matches() {
    let place = Place::new();
    for _ in 0..20 {
        place.own("beans");
    }
    // Conversations that both have: the person says the word, and memory is written after each turn.
    for _ in 0..8 {
        let input = json!({"query": "beans", "limit": 1});
        place.search_after("What about the beans?", input).await;
    }
    // The matches in memory and those in the saved conversations, by conversation. A match in an index
    // of memory names none.
    let shares = async |input: Value| -> [Vec<Option<String>>; 2] {
        let (_, text) = place.search(input).await;
        let answer: Value = serde_json::from_str(&text).unwrap();
        let matches = answer["matches"].as_array().unwrap();
        [false, true].map(|saved| {
            let of = matches
                .iter()
                .filter(|found| (found["file"] == "recode.db") == saved);
            of.map(|found| found["take_id"].as_str().map(str::to_owned))
                .collect()
        })
    };
    let [memory, saved] = shares(json!({"query": "beans", "limit": 10})).await;
    assert_eq!((memory.len(), saved.len()), (5, 5));

    // With room for all, no conversation comes from both.
    let [memory, saved] = shares(json!({"query": "What about the beans", "limit": 25})).await;
    assert!(memory.iter().flatten().count() >= 8, "{memory:?}");
    for take in &saved {
        assert!(!memory.contains(take), "{take:?} twice");
    }
}
