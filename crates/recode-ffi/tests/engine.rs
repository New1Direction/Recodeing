use recode_ffi::{Glob, LocateRung, Regex, locate, locate_exact};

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
fn locator_reports_whitespace_adjustments_and_nearest_lines() {
    let result = locate(
        b"fn main() {\r\n    old();\r\n    next();\r\n}\r\n",
        b"old();\nnext();\n",
        LocateRung::Indentation,
    )
    .unwrap();
    assert_eq!(result.rung, LocateRung::Indentation);
    assert_eq!(result.indent_delta.as_deref(), Some("    "));
    assert_eq!(result.matches.len(), 1);
    assert_eq!(
        (result.matches[0].line_start, result.matches[0].line_end),
        (2, 3)
    );

    let unmatched = locate(b"alpha\nbeta\n", b"betta\n", LocateRung::Indentation).unwrap();
    assert!(unmatched.matches.is_empty());
    assert_eq!(unmatched.nearest.unwrap().line_start, 2);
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
fn compiled_globs_match_paths_and_reject_bad_patterns() {
    let glob = Glob::new("**/*.{rs,c}").unwrap();
    assert!(glob.matches("src/main.rs").unwrap());
    assert!(glob.matches("main.c").unwrap());
    assert!(!glob.matches("src/main.cpp").unwrap());
    assert!(Glob::new("[").is_err());
}

#[test]
fn fuzzy_ranking_preserves_candidate_identity_and_smart_case() {
    use recode_ffi::fuzzy_rank_indices;

    let paths = [
        "src/main.rs",
        "src/MaIn.rs",
        "tests/other.rs",
        "src/İfoo.rs",
        "src/İFoo.rs",
    ];
    let lower = fuzzy_rank_indices(&paths, "main", 10).unwrap();
    assert_eq!(lower.len(), 2);
    assert!(lower.contains(&0) && lower.contains(&1));
    assert_eq!(fuzzy_rank_indices(&paths, "MaIn", 10).unwrap(), vec![1]);
    assert_eq!(fuzzy_rank_indices(&paths, "İf", 10).unwrap(), vec![3]);
    assert!(
        fuzzy_rank_indices(&paths, "no-such-name", 10)
            .unwrap()
            .is_empty()
    );
    assert!(fuzzy_rank_indices(&["ambiguous\nname"], "name", 10).is_err());
    assert!(fuzzy_rank_indices(&[""], "name", 10).is_err());
    assert!(fuzzy_rank_indices(&paths, "", 10).is_err());
    assert!(fuzzy_rank_indices(&paths, "main", 0).is_err());
    assert!(fuzzy_rank_indices(&paths, "main", recode_ffi::FUZZY_MAX_RESULTS + 1).is_err());
    let too_many = vec!["file"; recode_ffi::FUZZY_MAX_CANDIDATES + 1];
    assert!(fuzzy_rank_indices(&too_many, "file", 1).is_err());
    let too_large = "x".repeat(recode_ffi::FUZZY_MAX_INPUT_BYTES);
    assert!(fuzzy_rank_indices(&[&too_large], "x", 1).is_err());
    assert!(
        fuzzy_rank_indices(
            &paths,
            &"x".repeat(recode_ffi::FUZZY_MAX_QUERY_BYTES + 1),
            1
        )
        .is_err()
    );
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
    assert_eq!(
        recode_ffi::EngineError::GlobPattern("bad".into()).code(),
        "invalid_glob"
    );
    assert_eq!(
        recode_ffi::EngineError::FuzzyInput.code(),
        "invalid_fuzzy_input"
    );
}
