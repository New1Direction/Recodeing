//! Which connection is made from which settings and keys, and what is said when one is missing.

use super::*;
use recode_core::config::Connection;

fn no_headers(headers: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, String> {
    Ok(headers.clone())
}

fn lookups<'a>(credential: &'a dyn Fn(&str) -> Option<String>) -> Lookups<'a> {
    Lookups {
        credential,
        expand_headers: &no_headers,
        dirs: None,
        cwd: None,
        codex: || None,
        dashboard: false,
    }
}

#[test]
fn every_choice_reads_back_from_its_own_name() {
    for choice in Choice::ALL {
        assert_eq!(Choice::parse(choice.as_str()), Some(choice));
    }
    assert_eq!(Choice::parse(" Google "), Some(Choice::Gemini));
    assert_eq!(Choice::parse("claude-plan"), Some(Choice::ClaudeAgent));
    assert_eq!(Choice::parse("gemini-plan"), Some(Choice::GeminiAgent));
    assert_eq!(Choice::parse("bedrock"), None);
}

#[test]
fn a_key_connection_with_no_key_says_which_variable_to_set() {
    let none = |_: &str| None;
    for (choice, variable) in [
        (Choice::Anthropic, "ANTHROPIC_API_KEY"),
        (Choice::Openai, "OPENAI_API_KEY"),
        (Choice::Gemini, "GEMINI_API_KEY"),
        (Choice::Deepseek, "DEEPSEEK_API_KEY"),
        (Choice::Openrouter, "OPENROUTER_API_KEY"),
    ] {
        let error = connect(choice, &Settings::default(), &lookups(&none))
            .err()
            .unwrap_or_else(|| panic!("{choice:?} needs a key"));
        assert_eq!(error.code(), "no_credentials", "{choice:?}");
        assert!(error.to_string().contains(variable), "{error}");
    }
}

// A small build of `recode` has no dashboard, and was sent there by each of these errors.
#[test]
fn an_error_names_the_dashboard_only_for_a_program_that_has_one() {
    let none = |_: &str| None;
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().display().to_string();
    let dirs = Dirs::resolve(|name| (name == "RECODE_HOME").then(|| home.clone())).unwrap();
    for choice in [
        Choice::Anthropic,
        Choice::Openai,
        Choice::Gemini,
        Choice::Deepseek,
        Choice::Openrouter,
        Choice::Chatgpt,
    ] {
        let said = |dashboard: bool| {
            let lookups = Lookups {
                dirs: Some(&dirs),
                dashboard,
                ..lookups(&none)
            };
            connect(choice, &Settings::default(), &lookups)
                .err()
                .unwrap_or_else(|| panic!("{choice:?} is not connected"))
                .to_string()
        };
        let without = said(false);
        assert!(!without.contains("ashboard"), "{without}");
        assert!(without.contains("`recode setup`"), "{without}");
        // Google's key was never sent to the dashboard: `recode setup` works in every build.
        assert_eq!(said(true).contains("ashboard"), choice != Choice::Gemini);
    }
    let plan = connect(
        Choice::Chatgpt,
        &Settings::default(),
        &Lookups {
            dirs: Some(&dirs),
            ..lookups(&none)
        },
    );
    let plan = plan
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(plan.contains("Continue with ChatGPT"), "{plan}");
    assert!(plan.contains("never uses an API key"), "{plan}");
}

#[test]
fn the_key_comes_from_the_lookup_and_the_price_from_the_connection() {
    let key = |name: &str| (name == "OPENROUTER_API_KEY").then(|| "test-key".to_owned());
    let mut settings = Settings::default();
    let connection: Connection = serde_json::from_value(serde_json::json!({
        "kind": "openai-chat",
        "base_url": "http://127.0.0.1:9/v1",
        "price": { "input": 1, "output": 2 }
    }))
    .unwrap_or_else(|error| panic!("{error}"));
    settings
        .routing
        .connections
        .insert("openrouter".into(), connection);

    let spec = openrouter_spec(&settings, &lookups(&key)).unwrap_or_else(|e| panic!("{e}"));

    assert_eq!(spec.base_url, "http://127.0.0.1:9/v1");
    assert!(
        spec.price.is_some(),
        "the declared price travels with the spec"
    );
    assert!(connect(Choice::Openrouter, &settings, &lookups(&key)).is_ok());

    let ds_key = |name: &str| (name == "DEEPSEEK_API_KEY").then(|| "sk-ds-test".to_owned());
    let provider = connect(Choice::Deepseek, &Settings::default(), &lookups(&ds_key))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(provider.connection(), "deepseek");
    let flash_caps = provider.caps("deepseek-flash");
    assert_eq!(flash_caps.context_window, Some(1_048_576));
    assert!(flash_caps.tools);
    assert!(flash_caps.price.is_some());
}

#[test]
fn a_header_that_does_not_expand_is_a_settings_error() {
    let key = |_: &str| Some("test-key".to_owned());
    let refuse = |_: &BTreeMap<String, String>| Err("`${MISSING}` is not set".to_owned());
    let mut settings = Settings::default();
    let connection: Connection = serde_json::from_value(serde_json::json!({
        "kind": "openai-chat",
        "headers": { "x-team": "${MISSING}" }
    }))
    .unwrap_or_else(|error| panic!("{error}"));
    settings
        .routing
        .connections
        .insert("openrouter".into(), connection);
    let lookups = Lookups {
        expand_headers: &refuse,
        ..lookups(&key)
    };

    let error = connect(Choice::Openrouter, &settings, &lookups)
        .err()
        .unwrap_or_else(|| panic!("the header must be refused"));

    assert_eq!(error.code(), "invalid_settings");
    assert!(
        error
            .to_string()
            .starts_with("invalid header in connection settings")
    );
}

#[test]
fn chatgpt_without_folders_says_so_instead_of_guessing() {
    let none = |_: &str| None;
    let error = connect(Choice::Chatgpt, &Settings::default(), &lookups(&none))
        .err()
        .unwrap_or_else(|| panic!("no folders, no sign-in"));
    assert_eq!(error.code(), "invalid_settings");
}
