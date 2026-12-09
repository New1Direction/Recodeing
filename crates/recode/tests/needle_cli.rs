//! `--needle` and `routing.channels` through the real binary, on a scripted model.

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

mod common;

fn run(home: &Path, settings: Option<Value>, extra: &[&str]) -> Output {
    let script = home.join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Done."}]}).to_string(),
    )
    .unwrap();
    if let Some(settings) = settings {
        let config = home.join("recode-home/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("settings.json"), settings.to_string()).unwrap();
    }
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args([
            "--no-save",
            "--stream-json",
            "--model",
            "fixture-model",
            "--mock",
        ])
        .arg(&script)
        .args(common::pinned_modes(&[]))
        .args(extra)
        .args(["-x", "Say done"])
        .output()
        .unwrap()
}

#[test]
fn needle_on_a_connection_without_a_built_in_needle_model_says_so() {
    let temp = tempfile::tempdir().unwrap();

    let output = run(temp.path(), None, &["--provider", "local", "--needle"]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains("Needle is on, but `local` has no built-in Needle model"),
        "{stderr}"
    );
}

#[test]
fn the_needle_setting_switches_it_on_like_the_flag() {
    let temp = tempfile::tempdir().unwrap();

    let output = run(
        temp.path(),
        Some(json!({"routing": {"needle": true}})),
        &["--provider", "local"],
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("Needle is on"), "{stderr}");
}

#[test]
fn needle_on_a_connection_with_a_built_in_needle_model_needs_no_notice() {
    let temp = tempfile::tempdir().unwrap();

    let output = run(temp.path(), None, &["--provider", "anthropic", "--needle"]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(!stderr.contains("Needle"), "{stderr}");
}

#[test]
fn a_settings_file_that_names_a_removed_channel_stops_the_run() {
    let temp = tempfile::tempdir().unwrap();

    let output = run(
        temp.path(),
        Some(json!({"routing": {"channels": {"aside": {"model": "anthropic/claude-haiku-5-5"}}}})),
        &["--provider", "anthropic"],
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("routing.channels.aside"), "{stderr}");
    assert!(stderr.contains("was removed"), "{stderr}");
}
