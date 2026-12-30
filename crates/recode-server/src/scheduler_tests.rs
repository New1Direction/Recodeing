//! The scheduler and its state files: it runs nothing that it could not record.

use crate::automations_api::runs::{ended_within, start_run};
use crate::automations_api::{Automation, approve_command, ready_made, tick_due_automations};
use crate::tests::automation_state;
use crate::{Shared, trace_vault_api};
use recode_tape::preference::{CandidateTrace, PREFERENCE_SCHEMA, PreferencePair};
use recode_tape::preference::{append_preference_pair, make_pair_id};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A project with one due job that runs `command`, which the person approved.
fn due_job(command: &str) -> (tempfile::TempDir, PathBuf, Arc<Shared>) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let folder = project.join(".recode");
    fs::create_dir_all(&folder).unwrap();
    let jobs = json!([{
        "id": "auto-1", "name": "Check", "prompt": "Check", "command": command,
        "schedule_label": "Every 1m", "interval_minutes": 1, "enabled": true, "mode": "smart",
        "last_run_at_ms": 0, "last_status": "idle"
    }]);
    fs::write(folder.join("automations.json"), jobs.to_string()).unwrap();
    let state = automation_state(&project, temp.path());
    approve_command(&state, &project, command).unwrap();
    (temp, project, Arc::new(state))
}

#[tokio::test]
async fn nothing_runs_while_the_record_of_runs_is_damaged() {
    let (_temp, project, state) = due_job("echo ran >> ran.txt");
    let runs = project.join(".recode/automation_runs.json");
    fs::write(&runs, "[{\"id\": \"run-1\",").unwrap();
    let jobs = fs::read(project.join(".recode/automations.json")).unwrap();
    tick_due_automations(&state).await;
    tick_due_automations(&state).await;
    assert!(!project.join("ran.txt").exists(), "a job ran unrecorded");
    assert_eq!(fs::read_to_string(&runs).unwrap(), "[{\"id\": \"run-1\",");
    let after = fs::read(project.join(".recode/automations.json")).unwrap();
    assert_eq!(after, jobs);

    // Put right by hand, the job runs at the next tick, once.
    fs::write(&runs, "[]").unwrap();
    tick_due_automations(&state).await;
    tick_due_automations(&state).await;
    let ran = fs::read_to_string(project.join("ran.txt")).unwrap();
    assert_eq!(ran, "ran\n");
}

#[tokio::test]
async fn a_run_that_cannot_be_recorded_is_not_repeated_at_every_tick() {
    // The job keeps what its own entry says while it runs. The run can end the server, and then that
    // is all that is left of it.
    let damage = "cp .recode/automations.json while-it-ran.json; echo ran >> ran.txt; \
                  printf '[' > .recode/automation_runs.json";
    let (_temp, project, state) = due_job(damage);
    let runs = project.join(".recode/automation_runs.json");
    let before = now_ms();
    tick_due_automations(&state).await;
    let seen = fs::read(project.join("while-it-ran.json")).unwrap();
    let seen: Value = serde_json::from_slice(&seen).unwrap();
    let started = seen[0]["last_run_at_ms"].as_u64().unwrap();
    assert!(started >= before, "not noted before it ran: {seen}");
    assert_eq!(fs::read_to_string(&runs).unwrap(), "[");
    fs::write(&runs, "[]").unwrap();
    tick_due_automations(&state).await;
    let ran = fs::read_to_string(project.join("ran.txt")).unwrap();
    assert_eq!(ran, "ran\n");
}

#[tokio::test]
async fn what_is_ready_made_does_what_its_name_says_and_fits_the_folder() {
    let temp = tempfile::tempdir().unwrap();
    let offered = || -> Vec<(String, String)> {
        let offers = ready_made(temp.path());
        let word = |offer: &Value, field: &str| offer[field].as_str().unwrap().to_owned();
        offers
            .iter()
            .map(|offer| (word(offer, "name"), word(offer, "command")))
            .collect()
    };
    assert_eq!(offered(), []);
    fs::write(
        temp.path().join("package.json"),
        r#"{"scripts":{"test":"node --test"}}"#,
    )
    .unwrap();
    assert_eq!(
        offered(),
        [("Run the tests".to_owned(), "npm test".to_owned())]
    );
    fs::create_dir(temp.path().join(".git")).unwrap();
    let names: Vec<_> = offered().into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["Run the tests", "List what is not committed"]);
}

#[tokio::test]
async fn a_run_that_takes_longer_goes_on_by_itself_and_does_not_start_twice() {
    let go = "while [ ! -e go ]; do sleep 0.1; done; echo ran >> ran.txt";
    let (_temp, project, state) = due_job(go);
    let job = first_job(&project);
    let run = start_run(&state, &project, job.clone()).expect("it starts");
    assert!(
        ended_within(run, Duration::ZERO).await.is_none(),
        "it still waits for `go`"
    );
    assert!(
        start_run(&state, &project, job).is_none(),
        "it runs already"
    );
    tick_due_automations(&state).await;

    fs::write(project.join("go"), "").unwrap();
    let runs = project.join(".recode/automation_runs.json");
    for _ in 0..200 {
        if runs.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let runs: Value = serde_json::from_slice(&fs::read(&runs).unwrap()).unwrap();
    assert_eq!(
        (runs.as_array().unwrap().len(), &runs[0]["status"]),
        (1, &json!("ok"))
    );
    assert_eq!(
        fs::read_to_string(project.join("ran.txt")).unwrap(),
        "ran\n"
    );
}

fn first_job(project: &Path) -> Automation {
    let jobs = fs::read(project.join(".recode/automations.json")).unwrap();
    serde_json::from_slice::<Vec<Automation>>(&jobs)
        .unwrap()
        .remove(0)
}

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    u64::try_from(now.as_millis()).unwrap()
}

/// A Trace Vault with `state`, and one pair that was not exported yet. Returns the vault's folder.
fn vault_with_a_pair(home: &Path, state: &Value) -> PathBuf {
    let pair = PreferencePair {
        schema: PREFERENCE_SCHEMA.into(),
        id: make_pair_id("scheduler", 1),
        created_ms: 1,
        source: "human_review".into(),
        prompt: "Fix the parser".into(),
        repo_fingerprint: "abc:def".into(),
        verify_command: "true".into(),
        chosen: CandidateTrace::default(),
        rejected: CandidateTrace::default(),
        human_verdict: None,
    };
    append_preference_pair(&home.join("data/preferences"), &pair).unwrap();
    let vault = home.join("data/trace-vault");
    fs::create_dir_all(&vault).unwrap();
    fs::write(vault.join("vault_state.json"), state.to_string()).unwrap();
    vault
}

fn bundles(vault: &Path) -> usize {
    let entries = fs::read_dir(vault).unwrap().flatten();
    let is_bundle = |name: &str| name.ends_with(".zip");
    entries
        .filter(|entry| entry.file_name().to_str().is_some_and(is_bundle))
        .count()
}

#[tokio::test]
async fn an_export_that_cannot_be_noted_is_not_made() {
    let (temp, _project, state) = due_job("true");
    let home = temp.path().join("recode-home");
    let vault = vault_with_a_pair(&home, &json!({"config": {"enabled": true}}));
    // The state can be read but not changed: its lock cannot be opened.
    let lock = vault.join(".vault_state.json.lock");
    fs::create_dir(&lock).unwrap();
    for _ in 0..2 {
        trace_vault_api::tick_due_export(&state).await;
    }
    assert_eq!(bundles(&vault), 0);

    fs::remove_dir(&lock).unwrap();
    for _ in 0..2 {
        trace_vault_api::tick_due_export(&state).await;
    }
    assert_eq!(bundles(&vault), 1);
}

#[tokio::test]
async fn an_export_that_began_and_did_not_end_is_tried_again_after_an_hour() {
    const HOUR_MS: u64 = 60 * 60 * 1000;
    let (temp, _project, state) = due_job("true");
    let home = temp.path().join("recode-home");
    let began = |ms: u64| json!({"config": {"enabled": true}, "last_try_ms": ms});
    let vault = vault_with_a_pair(&home, &began(now_ms()));
    trace_vault_api::tick_due_export(&state).await;
    assert_eq!(bundles(&vault), 0);

    let held = began(now_ms() - HOUR_MS).to_string();
    fs::write(vault.join("vault_state.json"), held).unwrap();
    trace_vault_api::tick_due_export(&state).await;
    assert_eq!(bundles(&vault), 1);
    let held = fs::read_to_string(vault.join("vault_state.json")).unwrap();
    assert!(!held.contains("last_try_ms"), "{held}");
}

#[tokio::test]
async fn nothing_is_exported_while_the_vault_state_is_damaged() {
    let (temp, _project, state) = due_job("true");
    let vault = temp.path().join("recode-home/data/trace-vault");
    fs::create_dir_all(&vault).unwrap();
    let damaged = r#"{"config":{"enabled":true},"exported_takes":{"tk_1":"#;
    fs::write(vault.join("vault_state.json"), damaged).unwrap();
    trace_vault_api::tick_due_export(&state).await;
    let held = fs::read_to_string(vault.join("vault_state.json")).unwrap();
    assert_eq!(held, damaged);
    assert_eq!(fs::read_dir(&vault).unwrap().count(), 1);
}
