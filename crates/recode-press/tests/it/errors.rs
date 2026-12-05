//! Every error carries a stable code (AGENTS.md rule 11), so callers can tell them apart without
//! reading the message.

use recode_core::Coded;
use recode_press::PressError;
use recode_press::edit::EditError;
use std::collections::HashSet;

#[test]
fn every_error_has_a_stable_code() {
    let cases: Vec<(PressError, &str)> = vec![
        (PressError::NotFound, "pressings_not_found"),
        (PressError::Conflict { live: 2 }, "pressings_conflict"),
        (
            PressError::MissingBase { live: 2 },
            "pressings_missing_base",
        ),
        (PressError::Invalid("x".into()), "pressings_invalid"),
        (PressError::TooLarge("x".into()), "pressings_too_large"),
        (PressError::NotHtml, "pressings_not_html"),
        (
            PressError::NotText { path: "a".into() },
            "pressings_not_text",
        ),
        (PressError::Newer { found: 9 }, "pressings_store_too_new"),
        (PressError::NotPressings, "pressings_store_foreign"),
        (
            PressError::Edit(EditError::Empty { index: 0 }),
            "pressings_edit_empty",
        ),
        (
            PressError::Edit(EditError::NotFound { index: 0 }),
            "pressings_edit_not_found",
        ),
        (
            PressError::Edit(EditError::Ambiguous { index: 0, count: 2 }),
            "pressings_edit_ambiguous",
        ),
        (
            PressError::Edit(EditError::TooLarge),
            "pressings_edit_too_large",
        ),
        (PressError::Server("x".into()), "pressings_server"),
        (PressError::Io(std::io::Error::other("x")), "pressings_io"),
        (
            PressError::Sql(rusqlite::Error::InvalidQuery),
            "pressings_db",
        ),
    ];
    let mut seen = HashSet::new();
    for (error, code) in &cases {
        assert_eq!(error.code(), *code, "{error}");
        assert!(seen.insert(*code), "{code} is used twice");
        assert!(!error.retryable(), "{code}");
    }
    assert_eq!(EditError::TooLarge.code(), "pressings_edit_too_large");
}
