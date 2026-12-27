//! A model for helpers that is not the main one: the dashboard's agent starts with it, has it review
//! what a turn changed, and uses the one of the project that is open.
#![cfg(unix)]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::Dashboard;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

const REVIEW: &str = "Changes to review:";

fn helper(model: &str) -> Value {
    json!({"provider": "anthropic", "model": "test-model",
        "subagent_provider": "anthropic", "subagent_model": model})
}

/// The models asked to review the turn's changes since `from`.
fn reviewers(dash: &Dashboard, from: usize) -> Vec<String> {
    let asked = dash.asked();
    let reviews = asked[from..]
        .iter()
        .filter(|(_, sent)| sent.contains(REVIEW));
    reviews.map(|(model, _)| model.clone()).collect()
}

fn settings(top: &Path, folder: &str, ui: Value) {
    let file = top.join(folder).join(".recode/settings.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, json!({ "ui": ui }).to_string()).unwrap();
    dashboard::trust(top, folder);
}

#[tokio::test]
async fn the_chat_works_with_a_helper_of_its_own_which_reviews_what_a_turn_changed() {
    let mut dash = Dashboard::new().await;
    let (status, chosen) = dash
        .call("orchestrator/models", helper("helper-model"))
        .await;
    assert_eq!(status, 200, "{chosen}");
    dash.turn("hello").await;
    assert_eq!(reviewers(&dash, 0), [""; 0], "nothing was changed");
    dash.turn("write new.txt").await;
    assert_eq!(reviewers(&dash, 0), ["helper-model"]);
    let (_, sent) = dash.asked().pop().unwrap();
    assert!(sent.contains("written by the agent"), "{sent}");
}

#[tokio::test]
async fn the_review_can_be_turned_off_for_the_dashboard() {
    for off in ["0", "false", "off"] {
        let dash = Dashboard::with(|_, command| {
            command.env("RECODE_SECOND_EAR", off);
        });
        let mut dash = dash.await;
        assert_eq!(
            dash.call("orchestrator/models", helper("helper-model"))
                .await
                .0,
            200
        );
        dash.turn("write new.txt").await;
        assert_eq!(reviewers(&dash, 0), [""; 0], "{off}");
    }
}

#[test]
fn the_variable_takes_the_words_people_use() {
    let home = tempfile::tempdir().unwrap();
    let run = |value: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        command.arg("--list-takes").env_clear();
        command
            .env("HOME", home.path())
            .env("RECODE_HOME", home.path());
        command.env("RECODE_SECOND_EAR", value).output().unwrap()
    };
    for value in ["1", "0", "true", "false", "yes", "no", "on", "off", ""] {
        let done = run(value);
        let said = String::from_utf8_lossy(&done.stderr).into_owned();
        assert!(done.status.success(), "{value:?}: {said}");
    }
    // A review costs money, so a word that says neither is not taken for a yes.
    assert!(!run("maybe").status.success());
}

#[tokio::test]
async fn the_helper_is_that_of_the_open_project_unless_the_person_chose_one() {
    let mut dash = Dashboard::with(|top, _| {
        for (folder, model) in [("project", "first-helper"), ("other", "second-helper")] {
            settings(
                top,
                folder,
                json!({"subagent_provider": "anthropic", "subagent_model": model}),
            );
        }
    })
    .await;
    let shown = async |dash: &Dashboard| dash.get("providers").await["subagent_model"].clone();
    assert_eq!(shown(&dash).await, "first-helper");
    for (folder, model) in [
        ("other", json!("second-helper")),
        ("plain", Value::Null),
        ("project", json!("first-helper")),
    ] {
        dash.switch_to(folder).await;
        assert_eq!(shown(&dash).await, model, "{folder}");
        let from = dash.asked().len();
        dash.turn("write new.txt").await;
        let expected: Vec<&str> = model.as_str().into_iter().collect();
        assert_eq!(reviewers(&dash, from), expected, "{folder}");
    }

    // What the person picks in the dashboard goes with them.
    assert_eq!(
        dash.call("orchestrator/models", helper("my-helper"))
            .await
            .0,
        200
    );
    dash.switch_to("other").await;
    assert_eq!(shown(&dash).await, "my-helper");
}

#[tokio::test]
async fn a_choice_that_cannot_be_saved_holds_and_the_person_is_told() {
    use std::os::unix::fs::PermissionsExt as _;
    let dash = Dashboard::with(|top, command| {
        command.stderr(std::fs::File::create(top.join("stderr")).unwrap());
    });
    let dash = dash.await;
    let folder = dash.top.path().join("state/config");
    std::fs::create_dir_all(&folder).unwrap();
    let writable = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode));
    writable(0o500).unwrap();

    let models = helper("helper-model");
    let (status, chosen) = dash.call("orchestrator/models", models).await;
    let next = json!({"provider": "anthropic", "model": "another"});
    let (switched_status, switched) = dash.call("model", next).await;
    dash.switch_to("other").await;
    writable(0o700).unwrap();

    assert_eq!((status, switched_status), (200, 200), "{switched}");
    assert_eq!(chosen["subagent_model"], "helper-model");
    assert_eq!(switched["model"], "another");
    for answer in [&chosen, &switched] {
        let why = answer["not_saved"].as_str().unwrap();
        assert!(why.contains("settings.json"), "{why}");
    }
    // Nobody waits for an answer about the list of last projects.
    let logged = std::fs::read_to_string(dash.top.path().join("stderr")).unwrap();
    let is_told = |line: &str| line.starts_with("recode: ") && line.contains("settings.json");
    assert!(logged.lines().any(is_told), "{logged}");
}
