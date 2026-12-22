//! The booth's default for a project's `.git` folder.

use recode_core::config::Settings;
use serde_json::json;

/// Commands may write inside `.git`, so that they can commit, unless a settings file asks for the
/// whole folder to be read-only. Hooks and settings have a rule of their own (`booth_git.rs`).
#[test]
fn a_settings_file_without_protect_git_dir_lets_commands_commit() {
    let unset = Settings::from_value(json!({"booth": {}})).unwrap();
    assert!(!unset.booth.protect_git_dir);
    let asked = Settings::from_value(json!({"booth": {"protect_git_dir": true}})).unwrap();
    assert!(asked.booth.protect_git_dir);
}
