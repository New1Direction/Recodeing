//! Booth settings whose default depends on what this operating system's booth can promise.

use recode_core::config::Settings;
use serde_json::json;

/// Seatbelt (macOS) can keep `<project>/.git` read-only inside the writable project. Landlock
/// (Linux) cannot, so there the protection is off unless a settings file asks for it.
#[test]
fn a_settings_file_without_protect_git_dir_protects_git_only_where_the_booth_can() {
    let unset = Settings::from_value(json!({"booth": {}})).unwrap();
    assert_eq!(unset.booth.protect_git_dir, cfg!(target_os = "macos"));
    let asked = Settings::from_value(json!({"booth": {"protect_git_dir": true}})).unwrap();
    assert!(asked.booth.protect_git_dir);
}
