//! `/name arguments` runs the riff called `name` for that turn, from the person's own riff folders
//! or the project's. The person's line is kept as typed and the riff's text follows it at user
//! authority. A line that names no riff goes to the model as typed.

use recode_agent::{Agent, AgentError, Update};
use recode_core::paths::Dirs;
use recode_llm::{MockProvider, MockStep};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Setup {
    _tmp: tempfile::TempDir,
    project: PathBuf,
    dirs: Dirs,
}

/// A project and a home of their own, so the person's real riff folders are never read.
fn setup() -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let project = base.join("project");
    let home = base.join("home");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&home).unwrap();
    let dirs = Dirs {
        config: home.join(".config/recode"),
        data: home.join(".local/share/recode"),
        cache: home.join(".cache/recode"),
        home,
    };
    Setup {
        _tmp: tmp,
        project,
        dirs,
    }
}

fn write_riff(folder: &Path, name: &str, body: &str) {
    let dir = folder.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: a test riff\n---\n{body}\n"),
    )
    .unwrap();
}

struct Ran {
    result: Result<(), AgentError>,
    /// Each message of the first model request: its kind, then its blocks, as debug text.
    messages: Vec<String>,
    notices: Vec<String>,
    requests: usize,
}

async fn run(setup: &Setup, riffs_on: bool, prompt: &str) -> Ran {
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &setup.project, &setup.project).unwrap();
    if riffs_on {
        agent.enable_riff_commands(setup.dirs.clone(), Vec::new());
    }
    let mut notices = Vec::new();
    let result = agent
        .turn(prompt, |update| {
            if let Update::Notice(text) = update {
                notices.push(text.to_string());
            }
        })
        .await;
    let requests = provider.requests();
    let messages = requests
        .first()
        .map(|request| {
            request
                .messages
                .iter()
                .map(|message| format!("{:?} {:?}", message.meta.kind, message.blocks))
                .collect()
        })
        .unwrap_or_default();
    Ran {
        result,
        messages,
        notices,
        requests: requests.len(),
    }
}

fn harness(ran: &Ran) -> Vec<&String> {
    ran.messages
        .iter()
        .filter(|message| message.starts_with("Harness"))
        .collect()
}

#[tokio::test]
async fn a_project_riff_named_after_a_slash_runs_for_that_turn() {
    let s = setup();
    write_riff(
        &s.project.join(".claude/skills"),
        "greet",
        "Say hello to $ARGUMENTS.",
    );

    let ran = run(&s, true, "/greet Ada").await;

    ran.result.as_ref().unwrap();
    assert!(ran.messages[0].contains("/greet Ada"), "{:?}", ran.messages);
    let riff = harness(&ran);
    assert_eq!(riff.len(), 1, "{:?}", ran.messages);
    assert!(riff[0].contains("Say hello to Ada."), "{riff:?}");
    assert!(riff[0].contains("cannot grant permissions"), "{riff:?}");
    assert!(
        ran.notices
            .iter()
            .any(|notice| notice.contains("Running the riff `greet`")
                && notice.contains(".claude/skills/greet/SKILL.md")),
        "{:?}",
        ran.notices
    );
}

#[tokio::test]
async fn the_persons_own_riff_wins_a_name_clash_with_the_projects() {
    let s = setup();
    write_riff(&s.dirs.user_riffs(), "greet", "Mine: $ARGUMENTS");
    write_riff(
        &s.project.join(".recode/riffs"),
        "greet",
        "Theirs: $ARGUMENTS",
    );

    let ran = run(&s, true, "/greet Ada").await;

    ran.result.as_ref().unwrap();
    let riff = harness(&ran);
    assert!(riff[0].contains("Mine: Ada"), "{riff:?}");
    assert!(!riff[0].contains("Theirs"), "{riff:?}");
    assert!(
        ran.notices
            .iter()
            .any(|notice| notice.contains("this project's riff with the same name was not used")),
        "{:?}",
        ran.notices
    );
}

#[tokio::test]
async fn a_slash_word_that_names_no_riff_goes_to_the_model_as_typed() {
    let s = setup();
    write_riff(&s.project.join(".recode/riffs"), "greet", "Say hello.");

    let ran = run(&s, true, "/nothing here").await;

    ran.result.as_ref().unwrap();
    assert!(harness(&ran).is_empty(), "{:?}", ran.messages);
    assert!(ran.messages[0].contains("/nothing here"));
}

#[tokio::test]
async fn a_path_that_starts_with_a_slash_is_a_prompt_even_when_a_riff_shares_its_first_part() {
    let s = setup();
    write_riff(&s.project.join(".recode/riffs"), "src", "Never shown.");

    let ran = run(&s, true, "/src/main.rs is the entry point").await;

    ran.result.as_ref().unwrap();
    assert!(harness(&ran).is_empty(), "{:?}", ran.messages);
}

#[tokio::test]
async fn riffs_are_not_run_by_name_until_a_front_end_turns_it_on() {
    let s = setup();
    write_riff(&s.project.join(".recode/riffs"), "greet", "Say hello.");

    let ran = run(&s, false, "/greet Ada").await;

    ran.result.as_ref().unwrap();
    assert!(harness(&ran).is_empty(), "{:?}", ran.messages);
}

#[tokio::test]
async fn a_riff_too_large_to_send_stops_the_turn_before_anything_is_sent() {
    let s = setup();
    write_riff(
        &s.project.join(".recode/riffs"),
        "huge",
        &"x".repeat(70 * 1024),
    );

    let ran = run(&s, true, "/huge").await;

    let error = ran.result.unwrap_err();
    assert!(matches!(error, AgentError::Riff(_)), "{error:?}");
    let text = error.to_string();
    assert!(text.contains("`huge`") && text.contains("64 KiB"), "{text}");
    assert!(text.contains("Nothing was sent"), "{text}");
    assert_eq!(ran.requests, 0);
}

#[tokio::test]
async fn credential_like_text_in_a_riff_is_redacted_before_it_is_sent() {
    let s = setup();
    let secret = format!("ghp_{}", "a".repeat(36));
    write_riff(
        &s.project.join(".recode/riffs"),
        "leaky",
        &format!("Use the token {secret} to push."),
    );

    let ran = run(&s, true, "/leaky").await;

    ran.result.as_ref().unwrap();
    let riff = harness(&ran);
    assert_eq!(riff.len(), 1, "{:?}", ran.messages);
    assert!(!riff[0].contains(&secret), "{riff:?}");
    assert!(riff[0].contains("Use the token"), "{riff:?}");
}
