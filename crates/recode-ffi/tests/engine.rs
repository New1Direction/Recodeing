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
