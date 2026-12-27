//! The model that Recodeing starts with next time: the one that was chosen last on the page.
//!
//! Limits: only the person's own settings are written. A project's settings, `--model` and the variables go
//! before them at the next start.

use crate::state_reply::not_kept;
use recode_core::paths::Dirs;
use recode_ext::settings::change_settings;
use serde_json::json;

/// Blocking. Saves the choice, and answers with what the person is told when that failed.
pub(crate) fn keep(dirs: &Dirs, provider: &str, model: &str) -> Option<String> {
    let saved = change_settings(&dirs.settings_file(), |_| {
        vec![
            (vec!["ui", "default_provider"], Some(json!(provider))),
            (vec!["ui", "default_model"], Some(json!(model))),
        ]
    });
    saved.err().map(|error| not_kept(&error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_model_is_in_the_settings_and_a_failure_is_told() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().to_string_lossy().into_owned();
        let dirs =
            Dirs::resolve(|k| (k == "RECODE_HOME").then(|| root.clone())).expect("dirs resolve");

        assert_eq!(keep(&dirs, "claude-agent", "opus"), None);

        let loaded =
            recode_ext::settings::load(&dirs, None, None).expect("settings load should succeed");
        assert!(
            loaded.warnings.is_empty(),
            "warnings: {:?}",
            loaded.warnings
        );
        let ui = &loaded.merged_untrusted().ui;
        assert_eq!(ui.default_provider.as_deref(), Some("claude-agent"));
        assert_eq!(ui.default_model.as_deref(), Some("opus"));

        std::fs::write(dirs.settings_file(), "{ \"ui\": ").unwrap();
        let why = keep(&dirs, "claude-agent", "sonnet").unwrap();
        assert!(
            why.contains("settings.json") && why.contains("could not be saved"),
            "{why}"
        );
    }
}
