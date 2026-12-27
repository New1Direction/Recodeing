//! What a run does with a settings file that it cannot read, and with a setting that it does not know.
//!
//! The ceiling, the rules and the hooks of a person are in that file, so a run does not go on without them.

use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Place {
    top: tempfile::TempDir,
}

impl Place {
    fn new() -> Self {
        let top = tempfile::tempdir().unwrap();
        for folder in ["recode-home/config", "project/.recode"] {
            fs::create_dir_all(top.path().join(folder)).unwrap();
        }
        let script = json!({"format": "recode-mock@v1", "steps": [{"text": "It was sent."}]});
        fs::write(top.path().join("script.json"), script.to_string()).unwrap();
        Self { top }
    }

    fn own(&self) -> PathBuf {
        self.top.path().join("recode-home/config/settings.json")
    }

    fn of_project(&self) -> PathBuf {
        self.top.path().join("project/.recode/settings.json")
    }

    fn run(&self) -> Output {
        let top = self.top.path();
        Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(["--no-save", "--model", "mock-model", "--mock"])
            .arg(top.join("script.json"))
            .args(["-x", "go"])
            .current_dir(top.join("project"))
            .env_clear()
            .env("HOME", top)
            .env("RECODE_HOME", top.join("recode-home"))
            .env("TMPDIR", top)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
}

/// A run that ended before it sent anything, and said which file is the reason.
fn assert_refused(output: &Output, file: &Path, why: &str) {
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{said}");
    assert!(output.stdout.is_empty(), "a request was sent: {said}");
    assert!(said.contains("cannot load settings"), "{said}");
    let name = fs::canonicalize(file.parent().unwrap()).unwrap();
    let name = name.file_name().unwrap().to_string_lossy().into_owned();
    assert!(said.contains(&format!("{name}/settings.json")), "{said}");
    assert!(said.contains(why), "{said}");
}

#[test]
fn a_run_does_not_go_on_without_a_settings_file_that_it_cannot_read() {
    // A comma is missing after the ceiling.
    let typo = "{\n  \"limits\": { \"max_cost_micro_usd\": 5 }\n  \"ui\": {}\n}\n";
    for (text, why) in [(typo, "settings.json:3:"), ("[]", "must be an object")] {
        for file in [Place::own, Place::of_project] {
            let place = Place::new();
            fs::write(file(&place), text).unwrap();
            assert_refused(&place.run(), &file(&place), why);
        }
    }
    let place = Place::new();
    fs::create_dir(place.own()).unwrap();
    assert_refused(&place.run(), &place.own(), "cannot be used");
}

#[test]
fn a_setting_that_nothing_knows_is_named_as_the_run_starts() {
    let place = Place::new();
    let text = "{\n  \"limts\": { \"max_cost_micro_usd\": 5 }\n}\n";
    fs::write(place.own(), text).unwrap();

    let output = place.run();

    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert!(
        said.contains("settings.json:2:3: unknown setting `limts`"),
        "{said}"
    );
}

#[test]
fn an_empty_settings_file_and_none_at_all_are_no_reason_to_stop() {
    let place = Place::new();
    assert!(place.run().status.success());
    fs::write(place.own(), "// nothing yet\n").unwrap();
    let output = place.run();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "It was sent."
    );
}
