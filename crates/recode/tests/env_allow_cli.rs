//! `booth.env_allow` through the real program: a command gets the variables a person named, and their
//! values stay out of what the model is told and what is saved.
#![cfg(unix)]

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Looks like no credential the redactor knows, so only its being named can hide it.
const TOKEN: &str = "zq7Vn3xK9-correct-horse-Lp2";

struct Person {
    folder: tempfile::TempDir,
}

impl Person {
    fn new(settings: &Value) -> Self {
        let folder = tempfile::tempdir().unwrap();
        for name in ["home", "project", "state/config"] {
            std::fs::create_dir_all(folder.path().join(name)).unwrap();
        }
        let file = folder.path().join("state/config/settings.json");
        std::fs::write(file, settings.to_string()).unwrap();
        Self { folder }
    }

    fn allowing(names: &[&str]) -> Self {
        Self::new(&json!({"booth": {"env_allow": names}}))
    }

    fn project(&self) -> PathBuf {
        self.folder.path().join("project")
    }

    fn recode(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        command
            .current_dir(self.project())
            .env("HOME", self.folder.path().join("home"))
            .env("RECODE_HOME", self.folder.path().join("state"))
            .env("DEPLOY_THING", TOKEN)
            .env("NOBODY_NAMED", "this-one-was-not-named")
            .env("TOOLS_HOME", self.project());
        command
    }

    /// Let the agent run `command`, without the sandbox so that this works everywhere.
    fn run(&self, command: &str) -> Output {
        self.run_in("off", command)
    }

    fn run_in(&self, booth: &str, command: &str) -> Output {
        let script = self.folder.path().join("script.json");
        let call = json!({"name": "execute_command", "input": {"command": command}});
        let steps = json!([{"tool_calls": [call]}, {"text": "done"}]);
        let text = json!({"format": "recode-mock@v1", "steps": steps}).to_string();
        std::fs::write(&script, text).unwrap();
        let mut recode = self.recode();
        recode.arg("--mock").arg(&script);
        recode.args([
            "--gate",
            "free",
            "--booth",
            booth,
            "--stream-json",
            "-x",
            "go",
        ]);
        recode.output().unwrap()
    }

    /// Every file under the person's folders that holds `text`.
    fn files_with(&self, text: &str) -> Vec<PathBuf> {
        fn look(folder: &Path, text: &[u8], found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    look(&path, text, found);
                } else if let Ok(bytes) = std::fs::read(&path)
                    && bytes.windows(text.len()).any(|part| part == text)
                {
                    found.push(path);
                }
            }
        }
        let mut found = Vec::new();
        look(self.folder.path(), text.as_bytes(), &mut found);
        found
    }
}

fn said(out: &Output) -> String {
    let both = [&out.stdout[..], &out.stderr[..]].concat();
    String::from_utf8_lossy(&both).into_owned()
}

#[test]
fn a_command_gets_a_named_variable_and_its_value_is_kept_from_everyone_else() {
    let confined = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny);
    for booth in ["off", "required"]
        .into_iter()
        .take(1 + usize::from(confined))
    {
        only_the_command_has_it(booth);
    }
}

fn only_the_command_has_it(booth: &str) {
    let person = Person::allowing(&["DEPLOY_THING", "TOOLS_HOME", "NOT_SET_HERE"]);
    let show = "echo length ${#DEPLOY_THING}; echo value $DEPLOY_THING; printenv DEPLOY_THING >&2; \
                echo home $TOOLS_HOME; echo other ${NOBODY_NAMED-missing}";
    let out = person.run_in(booth, show);
    let text = said(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains(&format!("length {}", TOKEN.len())),
        "the command has it: {text}"
    );
    assert!(text.contains("value [REDACTED:DEPLOY_THING]"), "{text}");
    assert!(
        text.contains("other missing"),
        "a variable nobody named stays out: {text}"
    );
    let home = person.project();
    assert!(
        text.contains(&format!("home {}", home.display())),
        "a folder is no secret: {text}"
    );
    // The run says what commands get. It names, and does not show.
    assert!(text.contains("DEPLOY_THING, TOOLS_HOME"), "{text}");
    assert!(text.contains("NOT_SET_HERE"), "{text}");
    assert!(!text.contains(TOKEN), "{text}");
    // Nor is it in what was saved: the conversation, or the live output.
    assert_eq!(person.files_with(TOKEN), Vec::<PathBuf>::new());
    assert!(
        !person.files_with("[REDACTED:DEPLOY_THING]").is_empty(),
        "it was looked for"
    );
}

#[test]
fn without_the_setting_a_command_gets_no_such_variable() {
    let person = Person::new(&json!({}));
    let text = said(&person.run("echo ${DEPLOY_THING-missing}"));
    assert!(text.contains("missing"), "{text}");
}

#[test]
fn a_name_that_cannot_be_passed_on_stops_the_run() {
    for (name, why) in [
        ("AWS_*", "exact"),
        ("A=b", "exact"),
        ("", "exact"),
        ("RECODE_HOME", "Recodeing"),
        ("LD_PRELOAD", "loads"),
        ("DYLD_INSERT_LIBRARIES", "loads"),
        ("GIT_EDITOR", "fixed"),
    ] {
        let person = Person::allowing(&["DEPLOY_THING", name]);
        let out = person.run("touch ran");
        let text = said(&out);
        assert!(!out.status.success(), "{name}: {text}");
        assert!(
            text.contains("booth_env_allow_invalid") && text.contains(why),
            "{name}: {text}"
        );
        assert!(!person.project().join("ran").exists(), "{name}");
    }
}

#[test]
fn a_project_gets_variables_only_once_it_is_trusted() {
    let person = Person::new(&json!({}));
    let folder = person.project().join(".recode");
    std::fs::create_dir(&folder).unwrap();
    let settings = json!({"booth": {"env_allow": ["DEPLOY_THING"]}}).to_string();
    std::fs::write(folder.join("settings.json"), settings).unwrap();
    let show = "echo length ${#DEPLOY_THING}";
    assert!(said(&person.run(show)).contains("length 0"));

    let trust = |args: &[&str]| -> Value {
        let mut recode = person.recode();
        let out = recode
            .args(["mcp", "project-trust"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", said(&out));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let review = trust(&["inspect"]);
    let id = review["settings_review_id"].as_str().expect("a review id");
    trust(&["grant", "--settings-review-id", id]);
    assert!(said(&person.run(show)).contains(&format!("length {}", TOKEN.len())));
}
