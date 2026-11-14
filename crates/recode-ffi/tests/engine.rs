use recode_ffi::{Regex, locate_exact};

#[test]
fn exact_locator_reports_non_overlapping_byte_ranges_and_lines() {
    let matches = locate_exact("éx\nx".as_bytes(), b"x").unwrap();
    assert_eq!(matches.len(), 2);
    assert_eq!(
        (matches[0].start, matches[0].end, matches[0].line_start),
        (2, 3, 1)
    );
    assert_eq!(
        (matches[1].start, matches[1].end, matches[1].line_start),
        (4, 5, 2)
    );
    assert!(locate_exact(b"text", b"").is_err());
}

#[test]
fn compiled_search_patterns_report_match_offsets_and_invalid_patterns() {
    let regex = Regex::new("foo[0-9]+", false, true, false).unwrap();
    assert_eq!(
        regex.find(b"prefix FOO42 suffix", 0).unwrap(),
        Some((7, 12))
    );
    assert_eq!(regex.find(b"no match", 0).unwrap(), None);
    assert!(Regex::new("(?=lookahead)", false, false, false).is_err());
}
#[test]
fn unified_diff_reports_changes_and_empty_for_identical_files() {
    let diff = recode_ffi::diff_unified(b"old\n", b"new\n", "a/file", "b/file").unwrap();
    assert!(diff.text.contains("--- a/file"));
    assert!(diff.text.contains("-old\n+new\n"));
    assert_eq!((diff.added, diff.removed), (1, 1));
    let same = recode_ffi::diff_unified(b"same", b"same", "a/file", "b/file").unwrap();
    assert!(same.text.is_empty());
    assert_eq!((same.added, same.removed), (0, 0));
    assert!(recode_ffi::diff_unified(b"a", b"b", "bad\0label", "b/file").is_err());
}
#[test]
fn engine_errors_expose_stable_codes() {
    use recode_core::Coded;
    assert_eq!(
        recode_ffi::EngineError::InvalidOutput.code(),
        "engine_invalid_output"
    );
    assert_eq!(
        recode_ffi::EngineError::Pattern("bad".into()).code(),
        "invalid_pattern"
    );
}
