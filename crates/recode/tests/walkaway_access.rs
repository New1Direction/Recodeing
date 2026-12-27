//! What the agent of a Walk Away run may do and spend, as the dashboard hands it over. The agents are shell scripts that
//! note what they were given.
#![cfg(unix)]

#[path = "common/walkaway.rs"]
mod walkaway;

use serde_json::json;
use walkaway::Race;

const NOTES: &str = r#"echo "$@" > "$HOME/given"
echo '{"type":"result","subtype":"success","total_cost_usd":0.01}'"#;

/// The end of a `recode` that wanted to do one thing for which nobody could be asked.
const REFUSED: &str = r#"echo '{"type":"result","is_error":true,"error_code":"approval_unavailable","error":"1 action needed approval","total_cost_usd":0.1}'; exit 1"#;

/// What `agent` was given for a run with a limit of $2.50.
async fn given(race: &Race, agent: &str) -> String {
    let ask =
        json!({"prompt": "Set the answer", "provider": agent, "model": "a", "spend_cap_usd": 2.5});
    let id = race.call("launch", Some(ask)).await["runs"][0]["id"].clone();
    race.wait(id.as_str().unwrap(), "COMPLETED").await;
    std::fs::read_to_string(race.home.path().join("given")).unwrap()
}

#[tokio::test]
async fn a_recode_agent_gets_the_level_that_is_chosen_on_the_page() {
    let race = Race::with("0", &[("recode", NOTES)]).await;
    let workspace =
        "--gate workspace --booth required --booth-network deny --no-push --no-secret-reads";
    let ask = "--gate ask --booth required --booth-network deny --no-push --no-secret-reads";
    assert_eq!(level_given(&race).await, workspace, "nobody chose one yet");
    for (level, expected) in [
        ("ask", ask),
        ("workspace", workspace),
        ("dev", workspace),
        ("full_auto", workspace),
        ("free", workspace),
    ] {
        race.choose(level).await;
        assert_eq!(level_given(&race).await, expected, "{level}");
    }
}

/// What a `recode` agent was told of its level.
async fn level_given(race: &Race) -> String {
    let given = given(race, "recode").await;
    let words: Vec<&str> = given.split_whitespace().collect();
    let at = words.iter().position(|word| *word == "--gate");
    words[at.unwrap_or(words.len())..].join(" ")
}

#[tokio::test]
async fn a_run_that_goes_on_gets_the_level_that_is_on_the_page_then() {
    let at_its_limit = r#"echo "$@" > "$HOME/given"
echo '{"type":"result","is_error":true,"error_code":"spend_limit","total_cost_usd":0.4}'; exit 1"#;
    let race = Race::with("0", &[("recode", at_its_limit)]).await;
    race.choose("full_auto").await;
    let ask = json!({"prompt": "Set the answer", "provider": "Recode ", "model": "a", "spend_cap_usd": 0.5});
    let id = race.call("launch", Some(ask)).await["runs"][0]["id"].clone();
    let id = id.as_str().unwrap();
    race.wait(id, "FUSE_BLOWN").await;

    race.choose("ask").await;
    let more = json!({"new_cap_usd": 1.0});
    race.call(&format!("runs/{id}/resume"), Some(more)).await;
    race.wait(id, "FUSE_BLOWN").await;

    let given = std::fs::read_to_string(race.home.path().join("given")).unwrap();
    let level = "--gate ask --booth required --booth-network deny --no-push --no-secret-reads";
    assert!(given.trim_end().ends_with(level), "{given}");
}

#[tokio::test]
async fn a_run_that_was_refused_something_is_done_when_it_made_something_all_the_same() {
    for (work, state) in [("", "FAILED"), ("echo 42 > answer.txt; ", "COMPLETED")] {
        let race = Race::with("0", &[("recode", &format!("{work}{REFUSED}"))]).await;
        let ask = json!({"prompt": "Set the answer", "provider": "recode", "model": "a", "spend_cap_usd": 1.0});
        let id = race.call("launch", Some(ask)).await["runs"][0]["id"].clone();
        let id = id.as_str().unwrap();
        let run = race.wait(id, state).await;
        assert_eq!(run["fuse"]["spent_micro_usd"], 100_000);
        let said = run["error_message"].as_str().unwrap();
        assert!(said.ends_with("1 action needed approval"), "{said}");
    }
}

#[tokio::test]
async fn work_from_before_the_limit_does_not_make_a_refused_run_done() {
    let script = format!(
        r#"if [ ! -e "$HOME/been" ]; then touch "$HOME/been"; echo 41 > answer.txt
echo '{{"type":"result","is_error":true,"error_code":"spend_limit","total_cost_usd":0.4}}'; exit 1; fi
{REFUSED}"#
    );
    let race = Race::with("0", &[("recode", &script)]).await;
    let ask = json!({"prompt": "Set the answer", "provider": "recode", "model": "a", "spend_cap_usd": 0.5});
    let id = race.call("launch", Some(ask)).await["runs"][0]["id"].clone();
    let id = id.as_str().unwrap();
    race.wait(id, "FUSE_BLOWN").await;

    let more = json!({"new_cap_usd": 2.0});
    race.call(&format!("runs/{id}/resume"), Some(more)).await;

    let run = race.wait(id, "FAILED").await;
    assert_eq!(run["error_message"], "1 action needed approval");
}

#[tokio::test]
async fn an_untested_arm_that_was_refused_something_does_not_win() {
    // Neither can be tested, and the one that was refused something is cheaper and faster.
    let work = "rm package.json; echo 42 > answer.txt; ";
    let whole = r#"sleep 1; echo '{"type":"result","subtype":"success","total_cost_usd":0.4}'"#;
    let (refused, whole) = (format!("{work}{REFUSED}"), format!("{work}{whole}"));
    let race = Race::with("0", &[("recode", &refused), ("claude", &whole)]).await;
    std::fs::remove_file(race.project.join("package.json")).unwrap();

    let [refused, whole] = race.start_with(["recode", "claude"]).await;

    race.wait(&refused, "FAILED").await;
    let run = race.wait(&whole, "COMPLETED").await;
    let result = &run["race"];
    assert_eq!(result["winner_run_id"], whole.as_str(), "{result:#}");
}

#[tokio::test]
async fn a_run_gets_no_more_than_the_dashboard_may_spend() {
    let ceiling = [("RECODE_MAX_COST_MICRO_USD", "1000000")];
    let race = Race::under("0", &[("claude", NOTES)], &ceiling).await;
    let given = given(&race, "claude").await;
    assert!(given.contains("--max-budget-usd 1.000000"), "{given}");
}

#[tokio::test]
async fn a_run_cannot_go_on_with_more_than_the_dashboard_may_spend() {
    let ceiling = [("RECODE_MAX_COST_MICRO_USD", "1000000")];
    let step =
        r#"echo '{"type":"step_finish","part":{"type":"step-finish","cost":0.6,"tokens":{}}}'"#;
    let steps = format!("{step}; {step}");
    let race = Race::under("0", &[("opencode", &steps)], &ceiling).await;
    let ask = json!({"prompt": "Set the answer", "provider": "opencode", "model": "a", "spend_cap_usd": 2.5});
    let id = race.call("launch", Some(ask)).await["runs"][0]["id"].clone();
    let id = id.as_str().unwrap();
    let stopped = race.wait(id, "FUSE_BLOWN").await;
    assert_eq!(stopped["fuse"]["spent_micro_usd"], 1_200_000);

    let resume = format!("runs/{id}/resume");
    let (answer, said) = race.ask(&resume, Some(json!({"new_cap_usd": 5.0}))).await;
    assert_eq!(answer, 400, "{said}");
    let why = said["error"].as_str().unwrap();
    assert!(why.contains("RECODE_MAX_COST_MICRO_USD=1000000"), "{why}");
    assert_eq!(race.arm(id).await["state"], "FUSE_BLOWN");
}

/// The launcher for the tests above, run only as a child with a temporary home.
/// The process is held open until the test that owns it drops the child.
#[tokio::test]
#[ignore = "subprocess entry point for the built-in driver tests"]
async fn serve_access_fixture() {
    use recode_server::cloud_auth::CloudBindOptions;
    use recode_server::{Dashboard, DashboardConfig, SessionIntro};
    let executable = std::env::var_os("RECODE_TEST_DASHBOARD_EXE").expect("test launcher");
    let config = DashboardConfig {
        executable: executable.into(),
        project: std::env::current_dir().unwrap(),
        child_args: Vec::new(),
        intro: SessionIntro {
            mode: "live".into(),
            provider: Some("fixture".into()),
            model: Some("fixture".into()),
            gate: "workspace".into(),
            booth: "required".into(),
            editor: None,
        },
        db_path: None,
        available_models: Vec::new(),
        port: 0,
        exit_after_session: false,
        initial_theme: None,
        initial_font: None,
        initial_subagent_provider: None,
        initial_subagent_model: None,
        ui_dir: None,
        pressings_origin: None,
    };
    let options = CloudBindOptions {
        labs: Some(true),
        ..CloudBindOptions::from_env()
    };
    let dashboard = Dashboard::bind_with_cloud(config, options).await.unwrap();
    println!("{}", dashboard.url());
    dashboard.serve().await.unwrap();
}
