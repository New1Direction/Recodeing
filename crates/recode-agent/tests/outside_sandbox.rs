//! A command that asks to run outside the sandbox, end to end through the agent: the person is
//! asked, the answer decides whether that one call leaves the booth, and "always allow" is saved
//! for the project.
//!
//! The booth here is required with no launcher, so it refuses every confined command before it
//! starts. A file the command wrote therefore proves the command left the booth.

use recode_agent::{Agent, ApprovalRequest, Update};
use recode_core::config::GateMode;
use recode_core::{Answer, CancellationToken, Question};
use recode_llm::{MockProvider, MockStep};
use recode_tools::{Booth, ExecutionOptions};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;

const ALWAYS_PRINTF: &str = "Always allow printf outside the sandbox";

/// A model that runs each command in turn and then stops.
fn runs(commands: &[(&str, bool)]) -> Arc<MockProvider> {
    let mut steps: Vec<MockStep> = commands
        .iter()
        .map(|(command, outside)| {
            let mut input = json!({"command": command});
            if *outside {
                input["outside_sandbox"] = json!(true);
            }
            MockStep::tool("execute_command", input)
        })
        .collect();
    steps.push(MockStep::text("Done."));
    Arc::new(MockProvider::with_steps("mock", steps))
}

/// An agent in `workspace` mode whose booth refuses every confined command.
fn confined_agent(provider: Arc<MockProvider>, project: &Path) -> Agent {
    let mut agent = Agent::new(provider, "mock", project, project).unwrap();
    agent.set_gate_mode(GateMode::Workspace).unwrap();
    agent.set_execution_options(ExecutionOptions {
        booth: Booth::Required,
        launcher: None,
        ..ExecutionOptions::default()
    });
    agent
}

/// Run one turn with a live front end that gives `answers` in order. Returns the questions it
/// was asked.
async fn live_turn(agent: &mut Agent, answers: &[&str]) -> Vec<Question> {
    let (choices, _choice_receiver) = mpsc::channel(1);
    let (approvals, mut receiver) = mpsc::channel::<ApprovalRequest>(1);
    let turn = agent.turn_observed_with_interactions(
        "Run the commands",
        |_| {},
        |_| {},
        choices,
        Some(approvals),
        CancellationToken::new(),
    );
    let answering = async {
        let mut asked = Vec::new();
        let mut answers = answers.iter();
        while let Some(request) = receiver.recv().await {
            asked.push(request.question.clone());
            let value = answers.next().expect("an unexpected question");
            request
                .answer(Answer::Chose {
                    value: (*value).to_string(),
                })
                .unwrap();
        }
        asked
    };
    let (result, asked) = tokio::join!(turn, answering);
    result.unwrap();
    asked
}

#[tokio::test]
async fn an_approved_command_leaves_the_sandbox_and_the_next_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let provider = runs(&[
        ("printf one > one.txt", true),
        ("printf two > two.txt", false),
    ]);
    let mut agent = confined_agent(provider, dir.path());

    let asked = live_turn(&mut agent, &["Allow once"]).await;

    assert_eq!(
        asked.len(),
        1,
        "only the command that asked is put to the person"
    );
    assert_eq!(asked[0].title, "Run this command outside the sandbox?");
    assert_eq!(asked[0].options, ["Allow once", ALWAYS_PRINTF, "Deny"]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("one.txt")).unwrap(),
        "one"
    );
    assert!(
        !dir.path().join("two.txt").exists(),
        "a command that did not ask stays in the booth"
    );
}

#[tokio::test]
async fn a_denied_command_does_not_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = confined_agent(runs(&[("printf one > one.txt", true)]), dir.path());

    let asked = live_turn(&mut agent, &["Deny"]).await;

    assert_eq!(asked.len(), 1);
    assert!(!dir.path().join("one.txt").exists());
}

#[tokio::test]
async fn always_allow_is_saved_for_the_project_and_answers_from_then_on() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let other = dir.path().join("other");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let saved = dir.path().join("data/outside-sandbox.json");

    // The first conversation: asked once, then not again.
    let provider = runs(&[
        ("printf one > one.txt", true),
        ("printf two > two.txt", true),
    ]);
    let mut agent = confined_agent(provider, &project);
    agent.set_outside_sandbox_file(saved.clone());
    let asked = live_turn(&mut agent, &[ALWAYS_PRINTF]).await;
    assert_eq!(asked.len(), 1);
    assert!(project.join("one.txt").exists());
    assert!(project.join("two.txt").exists());

    // What was saved, and for which project.
    let file: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    let key = project.canonicalize().unwrap().display().to_string();
    assert_eq!(file["projects"][&key], json!(["printf"]));

    // A later conversation in the same project is not asked.
    let mut later = confined_agent(runs(&[("printf three > three.txt", true)]), &project);
    later.set_outside_sandbox_file(saved.clone());
    let asked = live_turn(&mut later, &[]).await;
    assert!(asked.is_empty());
    assert!(project.join("three.txt").exists());

    // Another project is asked.
    let mut elsewhere = confined_agent(runs(&[("printf x > x.txt", true)]), &other);
    elsewhere.set_outside_sandbox_file(saved);
    let asked = live_turn(&mut elsewhere, &["Deny"]).await;
    assert_eq!(asked.len(), 1);
    assert!(!other.join("x.txt").exists());
}

#[tokio::test]
async fn the_saved_answer_survives_a_change_of_permission_level() {
    let dir = tempfile::tempdir().unwrap();
    let saved = dir.path().join("data/outside-sandbox.json");
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let mut first = confined_agent(runs(&[("printf one > one.txt", true)]), &project);
    first.set_outside_sandbox_file(saved.clone());
    live_turn(&mut first, &[ALWAYS_PRINTF]).await;

    let mut agent = confined_agent(runs(&[("printf two > two.txt", true)]), &project);
    agent.set_outside_sandbox_file(saved);
    // Changing the level builds a new gate; the saved programs go with it.
    agent.set_gate_mode(GateMode::Ask).unwrap();
    agent.set_gate_mode(GateMode::Workspace).unwrap();
    let asked = live_turn(&mut agent, &[]).await;

    assert!(asked.is_empty());
    assert!(project.join("two.txt").exists());
}

#[tokio::test]
async fn with_the_sandbox_off_nobody_is_asked() {
    let dir = tempfile::tempdir().unwrap();
    let provider = runs(&[("printf one > one.txt", true)]);
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    agent.set_gate_mode(GateMode::Workspace).unwrap();

    let asked = live_turn(&mut agent, &[]).await;

    assert!(asked.is_empty(), "there is no sandbox to leave");
    assert!(dir.path().join("one.txt").exists());
}

#[tokio::test]
async fn a_run_that_cannot_ask_keeps_the_command_in_and_tells_the_model_how_to_go_on() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = confined_agent(runs(&[("printf one > one.txt", true)]), dir.path());
    let mut results = Vec::new();

    agent
        .turn("Run the command", |update| {
            if let Update::ToolResult(output) = update {
                results.push(output.text());
            }
        })
        .await
        .unwrap();

    assert!(!dir.path().join("one.txt").exists());
    assert_eq!(results.len(), 1);
    assert!(
        results[0].contains("without `outside_sandbox`"),
        "{}",
        results[0]
    );
}

#[tokio::test]
async fn a_terminal_front_end_is_offered_every_answer() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = confined_agent(
        runs(&[
            ("printf one > one.txt", true),
            ("printf two > two.txt", true),
        ]),
        dir.path(),
    );
    let mut asked: Vec<Vec<String>> = Vec::new();

    agent
        .turn_asking(
            "Run the commands",
            |_| {},
            true,
            |question| {
                asked.push(question.options.clone());
                Answer::Chose {
                    value: ALWAYS_PRINTF.to_string(),
                }
            },
        )
        .await
        .unwrap();

    assert_eq!(
        asked,
        [[
            "Allow once",
            "Allow this exact command for the rest of the take",
            ALWAYS_PRINTF,
            "Deny"
        ]]
    );
    assert!(dir.path().join("two.txt").exists());
}

#[tokio::test]
async fn a_saved_list_that_cannot_be_read_allows_nothing_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let saved = dir.path().join("outside-sandbox.json");
    std::fs::write(&saved, "{ not json").unwrap();
    let mut agent = confined_agent(runs(&[("printf one > one.txt", true)]), &project);
    agent.set_outside_sandbox_file(saved.clone());
    let mut notices = Vec::new();
    let mut asked = 0;

    agent
        .turn_asking(
            "Run the command",
            |update| {
                if let Update::Notice(text) = update {
                    notices.push(text.to_string());
                }
            },
            true,
            |_| {
                asked += 1;
                Answer::Chose {
                    value: ALWAYS_PRINTF.to_string(),
                }
            },
        )
        .await
        .unwrap();

    assert_eq!(asked, 1, "nothing was allowed by the unreadable list");
    assert!(
        project.join("one.txt").exists(),
        "the answer still counts now"
    );
    assert_eq!(
        std::fs::read_to_string(&saved).unwrap(),
        "{ not json",
        "a list that cannot be read is not overwritten"
    );
    assert!(
        notices
            .iter()
            .any(|notice| notice.contains("outside-sandbox.json")
                && notice.contains("this conversation only")),
        "{notices:?}"
    );
}
