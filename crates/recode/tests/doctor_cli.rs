//! `recode --doctor` names what a run with the same flags would use: the provider, its key and the model.

use recode_core::paths::Dirs;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const KEY: &str = "a-saved-key-for-this-test";

struct Scratch {
    top: tempfile::TempDir,
    project: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let top = tempfile::tempdir().unwrap();
        let project = top.path().join("project");
        fs::create_dir(&project).unwrap();
        Self { top, project }
    }

    fn dirs(&self) -> Dirs {
        let root = self.top.path().join("recode-home");
        Dirs {
            home: self.top.path().to_path_buf(),
            config: root.join("config"),
            data: root.join("data"),
            cache: root.join("cache"),
        }
    }

    /// As `recode setup` and the dashboard save it.
    fn save_key(&self, name: &str) {
        recode_ext::secrets::set(&self.dirs(), name, Some(KEY)).unwrap();
    }

    fn settings(&self, text: &str) {
        let file = self.dirs().settings_file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// What the doctor says, with only the scratch home to look in.
    fn doctor(&self, vars: &[(&str, &str)], args: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_recode"))
            .arg("--doctor")
            .args(args)
            .current_dir(&self.project)
            .env_clear()
            .env("HOME", self.top.path())
            .env("RECODE_HOME", self.top.path().join("recode-home"))
            .env("TMPDIR", self.top.path())
            .env("PATH", "/usr/bin:/bin")
            .envs(vars.iter().copied())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert!(
            !said.contains(KEY) && !stderr.contains(KEY),
            "a key is shown"
        );
        said
    }
}

#[test]
fn a_saved_key_counts_for_every_provider_that_has_one() {
    for (provider, key, line) in [
        ("anthropic", "ANTHROPIC_API_KEY", "Anthropic credential"),
        ("anthropic", "ANTHROPIC_AUTH_TOKEN", "Anthropic credential"),
        ("openai", "OPENAI_API_KEY", "OPENAI_API_KEY"),
        ("gemini", "GEMINI_API_KEY", "Gemini credential"),
        ("deepseek", "DEEPSEEK_API_KEY", "DEEPSEEK_API_KEY"),
        ("openrouter", "OPENROUTER_API_KEY", "OPENROUTER_API_KEY"),
    ] {
        let scratch = Scratch::new();
        let missing = scratch.doctor(&[], &["--provider", provider]);
        assert!(
            missing.contains(&format!("{line}: missing; set {key}")) || key.ends_with("TOKEN"),
            "{missing}"
        );

        scratch.save_key(key);

        let saved = scratch.doctor(&[], &["--provider", provider]);
        assert!(
            saved.contains(&format!("{line}: configured (value not shown).")),
            "{key}: {saved}"
        );
    }
}

#[test]
fn without_flags_the_doctor_follows_the_run() {
    let scratch = Scratch::new();
    let first = scratch.doctor(&[], &[]);
    assert!(first.contains("Provider: none chosen yet."), "{first}");
    assert!(!first.contains("credential"), "{first}");

    scratch.save_key("ANTHROPIC_API_KEY");
    let with_key = scratch.doctor(&[], &[]);
    assert!(
        with_key.contains("Provider: Anthropic\nAnthropic credential: configured"),
        "{with_key}"
    );
    assert!(
        with_key.contains("Model: the provider's default, claude-sonnet-5-5;"),
        "{with_key}"
    );

    // A saved default comes before the key.
    scratch.settings(&json!({"ui": {"default_provider": "openrouter"}}).to_string());
    let with_default = scratch.doctor(&[], &[]);
    assert!(
        with_default.contains("Provider: OpenRouter\nOPENROUTER_API_KEY: missing;"),
        "{with_default}"
    );
    assert!(
        with_default.contains("Model: missing; pass --model"),
        "{with_default}"
    );
}

#[test]
fn the_doctor_names_both_models_of_a_pair() {
    let scratch = Scratch::new();
    scratch.save_key("ANTHROPIC_API_KEY");

    let said = scratch.doctor(&[], &["--pair", "opus+neon"]);

    assert!(
        said.contains("Provider: Anthropic\nAnthropic credential: configured"),
        "{said}"
    );
    let (_, partner) = said
        .split_once("The other model of --pair opus+neon:\n")
        .unwrap();
    assert!(
        partner.starts_with("Provider: Google Gemini\nGemini credential: missing;"),
        "{said}"
    );
}

#[test]
fn what_stops_a_run_stops_it_for_the_doctor_too() {
    let scratch = Scratch::new();
    let wrong = [("RECODE_LOCAL_CHAT_URL", "https://example.com/v1")];
    let local = scratch.doctor(&wrong, &["--provider", "local", "--model", "m"]);
    assert!(
        local.contains("Local chat endpoint: RECODE_LOCAL_CHAT_URL must be a loopback HTTP(S) URL"),
        "{local}"
    );

    scratch.settings("{ not json");
    let settings = scratch.doctor(&[], &["--provider", "openai"]);
    assert!(
        settings.contains("Settings: a run would stop here: cannot load settings"),
        "{settings}"
    );
}
