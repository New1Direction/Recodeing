//! Settings for whoever acts on them: with no file left out.

use recode_core::Coded;
use recode_core::paths::Dirs;
use recode_ext::settings::{LoadedSettings, load};

/// The settings with `text` as the person's own file.
fn with(text: &str) -> LoadedSettings {
    let top = tempfile::tempdir().unwrap();
    let folder = |name: &str| top.path().join(name);
    let dirs = Dirs {
        home: top.path().to_path_buf(),
        config: folder("config"),
        data: folder("data"),
        cache: folder("cache"),
    };
    std::fs::create_dir_all(&dirs.config).unwrap();
    std::fs::write(dirs.settings_file(), text).unwrap();
    load(&dirs, None, None).unwrap()
}

#[test]
fn whoever_acts_on_the_settings_gets_an_error_when_a_file_was_left_out() {
    let error = with("{ \"limits\": { \"max_steps\": 7 } ")
        .whole()
        .unwrap_err();

    assert_eq!(error.code(), "settings_parse_error");
    let said = error.to_string();
    assert!(said.contains("settings.json:1:"), "{said}");
    assert!(said.contains("this settings file cannot be used"), "{said}");
}

#[test]
fn a_setting_that_nothing_knows_is_named_and_is_no_reason_to_stop() {
    let whole = with("{ \"limts\": { \"max_steps\": 7 } }").whole().unwrap();

    let unknown: Vec<String> = whole.unknown_settings().collect();

    assert_eq!(unknown.len(), 1, "{unknown:?}");
    assert!(
        unknown[0].contains("unknown setting `limts`"),
        "{unknown:?}"
    );
}
