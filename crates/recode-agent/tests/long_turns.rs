//! A turn that is longer than the model's window: it is made shorter while it runs, and goes on.

mod background_fixture;

use background_fixture::{fixture, start};
use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, AgentError, Update};
use recode_core::config::{BounceMode, BounceSettings};
use recode_core::paths::Dirs;
use recode_core::{
    Block, CancellationToken, ImageSource, Message, MessageKind, ModelCaps, Part, Role, Usage,
};
use recode_llm::{MockProvider, MockScript, MockStep};
use recode_store::Store;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;

/// In tokens. A conversation is made shorter from nine tenths of it on.
const WINDOW: u64 = 10_000;
const IN_THE_TURN: &str = "The conversation got long, so its older steps were summarized. The turn goes on with the summary.";

/// Longer than what a summary says of a message from an earlier turn, and in lines.
fn task() -> String {
    let rules: Vec<String> = (1..=40)
        .map(|n| format!("{n}. Keep rule number {n} of this task."))
        .collect();
    format!("Work through this list:\n{}\nThen stop.", rules.join("\n"))
}

/// `step`, from a model that read `tokens` for it.
fn used(tokens: u64, step: MockStep) -> MockStep {
    step.with_usage(Usage {
        input: Some(tokens),
        output: Some(10),
        ..Usage::default()
    })
}

fn read(path: &str) -> MockStep {
    MockStep::tool("read_file", json!({"path": path}))
}

fn write(path: &str) -> MockStep {
    MockStep::tool("write_file", json!({"path": path, "content": "new\n"}))
}

fn script(steps: Vec<MockStep>) -> MockScript {
    let caps = ModelCaps {
        context_window: Some(WINDOW),
        tools: true,
        ..ModelCaps::default()
    };
    let script = MockScript::new().with_caps(caps);
    steps.into_iter().fold(script, MockScript::step)
}

struct Place {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let place = dir.path().canonicalize().unwrap();
        let (root, home) = (place.join("project"), place.join("home"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&home).unwrap();
        for name in ["a", "b", "c"] {
            std::fs::write(
                root.join(format!("{name}.txt")),
                format!("this is {name}\n"),
            )
            .unwrap();
        }
        Self {
            _dir: dir,
            root,
            home,
        }
    }

    fn agent(&self, steps: Vec<MockStep>) -> (Agent, Arc<MockProvider>) {
        let provider = Arc::new(MockProvider::new("mock", script(steps)));
        let mut agent = Agent::new(provider.clone(), "model", &self.root, &self.home).unwrap();
        agent.set_bounce(shortens());
        (agent, provider)
    }

    fn dirs(&self) -> Dirs {
        Dirs {
            home: self.home.clone(),
            config: self.home.join("config"),
            data: self.home.join("data"),
            cache: self.home.join("cache"),
        }
    }
}

fn shortens() -> BounceSettings {
    BounceSettings {
        enabled: true,
        threshold_percent: 90,
        mode: BounceMode::Deterministic,
    }
}

async fn say(agent: &mut Agent, words: &str) -> (Result<(), AgentError>, Vec<String>) {
    let mut notices = Vec::new();
    let done = agent
        .turn(words, |update| {
            if let Update::Notice(text) = update {
                notices.push(text.to_owned());
            }
        })
        .await;
    (done, notices)
}

fn times(notices: &[String], part: &str) -> usize {
    notices
        .iter()
        .filter(|notice| notice.contains(part))
        .count()
}

/// Everything in `messages` that is text, results of tools too.
fn words(messages: &[Message]) -> String {
    let text = |block: &Block| match block {
        Block::Text { text } => text.clone(),
        Block::ToolResult { parts, .. } => {
            let text = |part: &Part| match part {
                Part::Text { text } => text.clone(),
                Part::Image { .. } => String::new(),
            };
            parts.iter().map(text).collect()
        }
        _ => String::new(),
    };
    let blocks = messages.iter().flat_map(|message| &message.blocks);
    blocks.map(text).collect::<Vec<_>>().join("\n")
}

/// What a model sees of `messages`, and which they are.
fn seen(messages: &[Message]) -> Vec<(&str, &[Block])> {
    messages
        .iter()
        .map(|message| (message.id.as_str(), message.blocks.as_slice()))
        .collect()
}

/// The summary that `messages` begin with.
fn summary(messages: &[Message]) -> String {
    assert_eq!(messages[0].meta.kind, MessageKind::BounceSummary);
    messages[0].text()
}

#[tokio::test]
async fn a_turn_that_fills_the_window_goes_on_with_its_last_step() {
    for is_saved in [true, false] {
        let place = Place::new();
        let (mut agent, provider) = place.agent(vec![
            used(1_000, read("a.txt")),
            used(9_500, read("b.txt")),
            used(2_000, read("c.txt")),
            used(2_500, MockStep::text("Done.")),
            used(2_600, MockStep::text("That too.")),
        ]);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let take = match is_saved {
            true => Some(agent.attach_store(store.clone(), None).await.unwrap()),
            false => None,
        };
        let (done, notices) = say(&mut agent, &task()).await;
        done.unwrap();
        assert_eq!(times(&notices, IN_THE_TURN), 1, "{notices:#?}");

        let sent = provider.requests();
        let after = &sent[2].messages;
        assert!(summary(after).contains(&task()), "{}", summary(after));
        // The last step is there as it was. What came before it is not.
        assert_eq!(after.len(), 3, "{after:#?}");
        assert_eq!(after[1].role, Role::Assistant);
        assert!(words(&after[2..]).contains("this is b"), "{after:#?}");
        assert!(!words(after).contains("this is a"), "{after:#?}");
        assert_eq!(sent[3].messages[..3], after[..]);

        say(&mut agent, "And the rest?").await.0.unwrap();
        let Some(take) = take else { continue };
        let sent = provider.last_request().unwrap().messages;
        let (mut again, provider) = place.agent(vec![MockStep::text("Yes.")]);
        again
            .attach_store(store, Some(take.to_string()))
            .await
            .unwrap();
        say(&mut again, "Still there?").await.0.unwrap();
        let opened = provider.last_request().unwrap().messages;
        assert_eq!(seen(&opened[..sent.len()]), seen(&sent));
    }
}

#[tokio::test]
async fn what_the_person_says_in_between_stays_word_for_word_too() {
    let place = Place::new();
    let (mut agent, provider) = place.agent(vec![
        used(1_000, read("a.txt")),
        used(9_500, read("b.txt")),
        used(2_000, MockStep::text("Done.")),
    ]);
    agent
        .attach_store(Arc::new(Store::open_in_memory().unwrap()), None)
        .await
        .unwrap();
    let early = format!("Wait:\n  {}\nmind that.", "not the old file, ".repeat(30));
    let mut said = [Some(early.clone()), None, Some("And hurry.".into()), None].into_iter();
    let (choices, _questions) = mpsc::channel(1);
    agent
        .turn_observed_with_steering(
            &task(),
            (|_| {}, |_| {}, |_| {}),
            (choices, None),
            || said.next().flatten(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let after = &provider.requests()[2].messages;
    let summary = summary(after);
    let (first, second) = (summary.find(&task()), summary.find(&early));
    assert!(first.is_some() && first < second, "{summary}");
    // What came after the last step stands there still, and only there.
    assert_eq!(after.last().unwrap().text(), "And hurry.");
    assert!(!summary.contains("And hurry."), "{summary}");
}

#[tokio::test]
async fn a_second_cut_knows_what_the_first_one_knew() {
    let place = Place::new();
    std::fs::write(place.root.join("AGENTS.md"), "Use tabs everywhere.").unwrap();
    let (mut agent, provider) = place.agent(vec![
        used(1_000, write("one.txt")),
        used(1_100, MockStep::text("One is there.")),
        used(9_500, write("two.txt")),
        used(2_000, write("three.txt")),
        used(9_500, write("four.txt")),
        used(2_000, MockStep::text("Done.")),
    ]);
    agent
        .attach_store(Arc::new(Store::open_in_memory().unwrap()), None)
        .await
        .unwrap();
    agent.load_initial_guidance(place.dirs()).await.unwrap();
    say(&mut agent, "Begin with number one.").await.0.unwrap();
    let (done, notices) = say(&mut agent, &task()).await;
    done.unwrap();
    assert_eq!(times(&notices, IN_THE_TURN), 2, "{notices:#?}");
    let after = provider.last_request().unwrap().messages;
    let summary = summary(&after);
    for known in [
        "Begin with number one.",
        "`one.txt`",
        "`two.txt`",
        "`three.txt`",
    ] {
        assert!(summary.contains(known), "{known}: {summary}");
    }
    assert_eq!(summary.matches(&task()).count(), 1, "{summary}");
    assert_eq!(words(&after).matches("Use tabs everywhere.").count(), 1);
}

#[tokio::test]
async fn an_edit_that_was_cut_away_still_has_to_be_checked() {
    for is_saved in [true, false] {
        let place = Place::new();
        let (mut agent, provider) = place.agent(vec![
            used(1_000, read("a.txt")),
            used(1_000, read("b.txt")),
            used(1_000, read("c.txt")),
            used(1_000, MockStep::text("Seen.")),
            used(1_000, write("new.txt")),
            used(9_500, read("a.txt")),
            used(2_000, MockStep::text("Done.")),
            used(2_000, MockStep::text("There is nothing to check it with.")),
        ]);
        if is_saved {
            let store = Arc::new(Store::open_in_memory().unwrap());
            agent.attach_store(store, None).await.unwrap();
        }
        agent.set_verify_before_done(true);
        say(&mut agent, "Look around.").await.0.unwrap();
        let (done, notices) = say(&mut agent, "Write it.").await;
        done.unwrap();
        assert_eq!(times(&notices, IN_THE_TURN), 1, "{notices:#?}");
        assert_eq!(provider.request_count(), 8);
        let asked = provider.last_request().unwrap().messages;
        let asked = asked.last().unwrap().text();
        assert!(
            asked.contains("You modified 1 file(s) (new.txt)"),
            "{asked}"
        );
    }
}

#[tokio::test]
async fn the_second_ear_hears_what_was_asked_for() {
    let place = Place::new();
    let (mut agent, _) = place.agent(vec![
        used(1_000, write("new.rs")),
        used(9_500, read("a.txt")),
        used(2_000, MockStep::text("Done.")),
    ]);
    let verdict = "Verdict: READY\nRisk: low\nConfidence: high\nFindings:\n- None";
    let ear = Arc::new(MockProvider::with_steps(
        "ear",
        vec![MockStep::text(verdict)],
    ));
    agent.set_second_ear_backend(ear.clone(), "listener");
    say(&mut agent, "Write the parser.").await.0.unwrap();
    let heard = words(&ear.requests()[0].messages);
    assert!(heard.contains("Write the parser."), "{heard}");
    assert!(heard.contains("new.rs"), "{heard}");
}

/// Where the instructions and the last step fill the window by themselves, a cut does not help. Another one waits
/// until there is something to gain.
#[tokio::test]
async fn a_turn_that_stays_long_is_not_shortened_at_every_step() {
    for (sizes, cuts) in [
        ([9_500, 9_600, 9_650, 9_700], 1),
        ([9_100, 8_500, 9_200, 9_600], 2),
    ] {
        let place = Place::new();
        let mut steps: Vec<MockStep> = sizes
            .iter()
            .map(|size| used(*size, read("a.txt")))
            .collect();
        steps.push(used(2_000, MockStep::text("Done.")));
        let (mut agent, _) = place.agent(steps);
        let (done, notices) = say(&mut agent, "Go on.").await;
        done.unwrap();
        assert_eq!(times(&notices, IN_THE_TURN), cuts, "{sizes:?} {notices:#?}");
    }
}

#[tokio::test]
async fn a_turn_that_cannot_be_shortened_says_so_once_and_goes_on() {
    let place = Place::new();
    let (mut agent, provider) = place.agent(vec![
        used(9_200, read("a.txt")),
        used(9_300, read("b.txt")),
        used(2_000, MockStep::text("Done.")),
    ]);
    let path = place.home.join("recode.db");
    let store = Arc::new(Store::open(&path).unwrap());
    agent.attach_store(store, None).await.unwrap();
    let full = rusqlite::Connection::open(&path).unwrap();
    let refuse = "CREATE TRIGGER full BEFORE INSERT ON bounces \
                  BEGIN SELECT RAISE(ABORT, 'no room'); END";
    full.execute_batch(refuse).unwrap();
    let (done, notices) = say(&mut agent, "Go on.").await;
    done.unwrap();
    let told = "The conversation could not be shortened";
    assert_eq!(times(&notices, told), 1, "{notices:#?}");
    assert_eq!(times(&notices, IN_THE_TURN), 0, "{notices:#?}");
    assert!(words(&provider.requests()[2].messages).contains("this is a"));
}

#[tokio::test]
async fn a_picture_of_the_person_stays_beside_the_summary() {
    let place = Place::new();
    let (mut agent, provider) = place.agent(vec![
        used(1_000, read("a.txt")),
        used(9_500, read("b.txt")),
        used(2_000, MockStep::text("Done.")),
    ]);
    agent
        .attach_store(Arc::new(Store::open_in_memory().unwrap()), None)
        .await
        .unwrap();
    let picture = Block::Image {
        source: ImageSource::Base64 {
            media_type: "image/png".into(),
            data: "iVBORw0KGgo=".into(),
        },
    };
    let (choices, _questions) = mpsc::channel(1);
    agent
        .turn_blocks_observed_with_steering(
            vec![Block::text("Make it look like this."), picture.clone()],
            (|_| {}, |_| {}, |_| {}),
            (choices, None),
            || None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let after = &provider.requests()[2].messages;
    assert!(summary(after).contains("Make it look like this."));
    assert_eq!(after[0].blocks[1..], [picture]);
}

#[tokio::test]
async fn a_helper_that_still_runs_is_named_after_a_cut() {
    let steps = vec![
        used(1_000, start("Find public.txt")),
        used(
            9_500,
            MockStep::tool("read_file", json!({"path": "public.txt"})),
        ),
        used(2_000, MockStep::text("I wait for it.")),
        used(2_500, MockStep::text("Done, with its report.")),
    ];
    let limits = RunLimits {
        max_requests: 12,
        output_per_request: 1024,
        max_requested_output: None,
    };
    let (fixture, mut agent) = fixture(
        script(steps),
        vec![MockStep::text("It is there.")],
        Arc::new(RunBudget::new(limits).unwrap()),
    );
    agent.set_bounce(shortens());
    agent.enable_background_helpers();
    fixture.finish_a_helper_during_parent_request(2);
    say(&mut agent, "Look around.").await.0.unwrap();
    let sent = fixture.parent.requests();
    let after = words(&sent[2].messages);
    assert!(after.contains("bg1 (code): Find public.txt"), "{after}");
    let last = words(&sent.last().unwrap().messages);
    assert!(last.contains("It is there."), "{last}");
}

#[tokio::test]
async fn after_a_turn_its_last_answer_stays_and_so_do_all_the_rules() {
    let place = Place::new();
    let folders: Vec<String> = (0..9).map(|n| format!("part{n}")).collect();
    let mut steps = Vec::new();
    for folder in &folders {
        let at = place.root.join(folder);
        std::fs::create_dir(&at).unwrap();
        std::fs::write(at.join("AGENTS.md"), format!("The rule of {folder}.")).unwrap();
        std::fs::write(at.join("x.txt"), "x\n").unwrap();
        steps.push(used(1_000, read(&format!("{folder}/x.txt"))));
    }
    let answer = format!(
        "I would do this:\n{}Shall I?",
        "- a step of it\n".repeat(60)
    );
    steps.push(used(9_500, MockStep::text(&answer)));
    steps.push(used(2_000, MockStep::text("It is done.")));
    let (mut agent, provider) = place.agent(steps);
    agent
        .attach_store(Arc::new(Store::open_in_memory().unwrap()), None)
        .await
        .unwrap();
    agent.load_guidance_book(place.dirs()).await.unwrap();
    let (done, notices) = say(&mut agent, "What is to be done?").await;
    done.unwrap();
    assert_eq!(
        times(
            &notices,
            "The conversation got long, so its older part was summarized. The next turn goes on with the summary."
        ),
        1,
        "{notices:#?}"
    );
    say(&mut agent, "Yes please.").await.0.unwrap();
    let sent = provider.last_request().unwrap().messages;
    summary(&sent);
    assert!(sent.iter().any(|message| message.text() == answer));
    for folder in &folders {
        let rule = format!("The rule of {folder}.");
        assert_eq!(words(&sent).matches(&rule).count(), 1, "{rule}");
    }
}
