//! The spending limit of a remote agent. The one on this computer is started for real, against a small
//! server in the place of the model.
#![cfg(unix)]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::Dashboard;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Start an agent with a limit of `cap` dollars and wait until it has ended. Its first reply calls a
/// tool and costs $10.
async fn run(cap: f64) -> (Dashboard, Value, String) {
    run_under(cap, &[]).await
}

/// Like `run`, and the dashboard was started with these variables as well.
async fn run_under(cap: f64, variables: &[(&str, &str)]) -> (Dashboard, Value, String) {
    let dash = Dashboard::with(|top, command| {
        command.env("RECODE_MODEL", "claude-sonnet-5-5");
        command.envs(variables.iter().copied());
        let project = top.join("project");
        for args in [
            &["init", "-q"][..],
            &["add", "-A"],
            &["commit", "-qm", "start"],
        ] {
            let git = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .current_dir(&project)
                .status();
            assert!(git.unwrap().success());
        }
    })
    .await;
    let ask = json!({"prompt": "costly: read a.txt", "driver": "local_orb", "spend_cap_usd": cap});
    let (status, started) = dash.call("orbs/launch", ask).await;
    assert_eq!(status, 200, "{started}");
    let id = started["orb"]["id"].as_str().unwrap().to_string();
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let listed = dash.get("orbs").await;
        let orbs = listed["orbs"].as_array().unwrap();
        let orb = orbs
            .iter()
            .find(|orb| orb["id"] == id.as_str())
            .unwrap()
            .clone();
        if !["PROVISIONING", "RUNNING"].contains(&orb["status"].as_str().unwrap()) {
            let log = dash.get(&format!("orbs/{id}/logs")).await.to_string();
            return (dash, orb, log);
        }
        assert!(Instant::now() < deadline, "{orb:#}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn an_agent_stops_at_the_limit_it_was_started_with() {
    let (dash, _, log) = run(1.0).await;
    assert_eq!(dash.asked().len(), 1, "a second request was sent: {log}");
    assert!(log.contains("spend ceiling of 1000000"), "{log}");

    let (dash, orb, log) = run(20.0).await;
    assert_eq!(dash.asked().len(), 2, "{log}");
    assert_eq!(orb["status"], "COMPLETED", "{log}");
}

/// Its limit is written down where it is started, and every place that can run it goes by that.
#[tokio::test]
async fn an_agent_gets_no_more_than_the_dashboard_may_spend() {
    let ceiling = [("RECODE_MAX_COST_MICRO_USD", "1000000")];
    let (dash, orb, log) = run_under(20.0, &ceiling).await;
    assert_eq!(orb["spend_cap_usd"], 1.0, "{orb:#}");
    assert_eq!(dash.asked().len(), 1, "a second request was sent: {log}");
}
