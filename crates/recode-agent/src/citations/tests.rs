use super::*;
use std::fs;

fn project() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("src")).unwrap();
    fs::write(temp.path().join("src/engine.rs"), "one\ntwo\nthree\n").unwrap();
    fs::write(temp.path().join("src/open.rs"), "one\ntwo").unwrap();
    fs::write(temp.path().join(".env"), "KEY=1\n").unwrap();
    temp
}

fn checked(report: &str, root: &Path, scope: Option<&Path>) -> Vec<String> {
    let files = Files {
        root: root.to_path_buf(),
        scope: scope.map(Path::to_path_buf),
        readable: Arc::new(|path: &Path| !path.ends_with(".env")),
    };
    check(report, &files)
        .into_iter()
        .map(|bad| format!("{} | {}", bad.citation, bad.why))
        .collect()
}

#[test]
fn citations_are_found_with_ranges_and_without_urls() {
    let found: Vec<(String, bool)> = find(
        "See src/a.rs:3, `src/b.rs:10-12` and (lib.rs:7). Docs at https://example.com:443/x and localhost:8080. Again src/a.rs:3.",
    )
    .into_iter()
    .map(|citation| (citation.text, citation.bare))
    .collect();
    // A bare name is kept for now; the check drops it when no such file exists.
    assert_eq!(
        found,
        [
            ("src/a.rs:3".to_string(), false),
            ("src/b.rs:10-12".to_string(), false),
            ("lib.rs:7".to_string(), false),
            ("localhost:8080".to_string(), true),
        ]
    );
}

#[test]
fn a_column_after_the_line_is_not_part_of_the_line() {
    let found = find("at src/a.rs:3:14.");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].text, "src/a.rs:3");
    assert_eq!(found[0].lines, Some((3, 3)));
}

#[test]
fn lines_that_exist_pass_and_lines_past_the_end_do_not() {
    let temp = project();
    assert!(checked("src/engine.rs:1 and src/engine.rs:2-3", temp.path(), None).is_empty());
    assert_eq!(
        checked("src/engine.rs:4 and src/engine.rs:2-9", temp.path(), None),
        [
            "src/engine.rs:4 | src/engine.rs has 3 lines",
            "src/engine.rs:2-9 | src/engine.rs has 3 lines"
        ]
    );
}

#[test]
fn a_last_line_without_a_newline_counts() {
    let temp = project();
    assert!(checked("src/open.rs:2", temp.path(), None).is_empty());
    assert_eq!(
        checked("src/open.rs:3", temp.path(), None),
        ["src/open.rs:3 | src/open.rs has 2 lines"]
    );
}

#[test]
fn missing_outside_unreadable_and_malformed_citations_are_bad() {
    let temp = project();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("other.rs"), "x\n").unwrap();
    let escape = format!(
        "../{}/other.rs:1",
        outside.path().file_name().unwrap().to_str().unwrap()
    );
    let report = format!("src/nope.rs:1 {escape} .env:1 src/engine.rs:0 src/engine.rs:3-2 src:1");
    assert_eq!(
        checked(&report, temp.path(), None),
        [
            "src/nope.rs:1 | there is no file it could read at that path".to_string(),
            format!("{escape} | there is no file it could read at that path"),
            ".env:1 | there is no file it could read at that path".to_string(),
            "src/engine.rs:0 | line numbers start at 1".to_string(),
            "src/engine.rs:3-2 | the range ends before it starts".to_string(),
        ]
    );
}

#[test]
fn a_path_may_count_from_the_folder_it_was_asked_to_search() {
    let temp = project();
    let scope = temp.path().join("src");
    assert!(checked("engine.rs:2", temp.path(), Some(&scope)).is_empty());
    assert_eq!(checked("engine.rs:2", temp.path(), None).len(), 1);
}

#[test]
fn an_absolute_path_inside_the_folder_passes() {
    let temp = project();
    let root = temp.path().canonicalize().unwrap();
    let report = format!("{}:2", root.join("src/engine.rs").display());
    assert!(checked(&report, temp.path(), None).is_empty());
}

#[test]
fn numeric_addresses_are_not_citations_and_table_cells_are() {
    let found: Vec<String> =
        find("Listens on 127.0.0.1:8080 or 0.0.0.0:3000 |src/a.rs:3| path=src/b.rs:4")
            .into_iter()
            .map(|citation| citation.text)
            .collect();
    assert_eq!(found, ["src/a.rs:3", "src/b.rs:4"]);
}

#[test]
fn a_dotted_range_and_a_huge_line_number_are_checked() {
    let found = find("src/a.rs:10..20 and src/a.rs:99999999999999999999999");
    assert_eq!(found.len(), 2);
    assert_eq!(
        (found[0].text.as_str(), found[0].lines.map(|(_, end)| end)),
        ("src/a.rs:10..20", Some(20))
    );
    assert_eq!(found[1].lines.map(|(start, _)| start), Some(u64::MAX));
    let temp = project();
    assert_eq!(
        checked("src/engine.rs:99999999999999999999999", temp.path(), None),
        ["src/engine.rs:99999999999999999999999 | src/engine.rs has 3 lines"]
    );
}

#[test]
fn a_name_in_both_folders_passes_when_either_has_the_line() {
    let temp = project();
    fs::write(temp.path().join("engine.rs"), "one\n").unwrap();
    let scope = temp.path().join("src");
    assert!(checked("engine.rs:3", temp.path(), Some(&scope)).is_empty());
    assert_eq!(
        checked("engine.rs:4", temp.path(), Some(&scope)),
        ["engine.rs:4 | engine.rs has 1 line"]
    );
}

#[test]
fn counting_stops_at_the_wanted_line_and_at_the_byte_limit() {
    let temp = project();
    let file = temp.path().join("src/engine.rs");
    assert_eq!(count_lines(&file, 2, 1), Lines::Reached);
    assert_eq!(count_lines(&file, 9, u64::MAX), Lines::Ends(3));
    let big = temp.path().join("big.txt");
    fs::write(&big, "x".repeat(20_000)).unwrap();
    assert_eq!(count_lines(&big, 2, 8_192), Lines::TooLarge(0));
    let long = temp.path().join("long.txt");
    fs::write(&long, "x\n".repeat(10_000)).unwrap();
    assert!(matches!(
        count_lines(&long, 100_000, 8_192),
        Lines::TooLarge(counted) if counted > 0 && counted < 10_000
    ));
    assert_eq!(
        count_lines(&temp.path().join("gone"), 1, 9),
        Lines::Unreadable
    );
}

#[test]
fn shown_citations_are_redacted_and_shortened() {
    let temp = project();
    let key = format!("sk-{}", "A".repeat(32));
    let long = format!("src/{}.rs:1", "b".repeat(300));
    let bad = checked(&format!("src/{key}.rs:1 {long}"), temp.path(), None);
    assert_eq!(bad.len(), 2);
    assert!(!bad[0].contains(&key), "{}", bad[0]);
    let (citation, _) = bad[1].split_once(" | ").unwrap();
    assert_eq!(citation.chars().count(), MAX_SHOWN_CHARS + 1);
    assert!(citation.ends_with('\u{2026}'));
}

#[cfg(unix)]
#[test]
fn a_path_the_helper_could_not_read_as_written_is_bad() {
    let temp = project();
    let link = tempfile::tempdir().unwrap();
    let root = link.path().join("project");
    std::os::unix::fs::symlink(temp.path(), &root).unwrap();
    let guarded = root.join("src/engine.rs");
    let files = Files {
        root: root.clone(),
        scope: None,
        readable: Arc::new(move |path: &Path| path != guarded),
    };
    let bad = check("src/engine.rs:1", &files);
    assert_eq!(bad.len(), 1);
    assert_eq!(bad[0].why, NOT_READABLE);
}

#[test]
fn a_line_that_exists_passes_when_a_later_line_of_the_same_file_does_not() {
    let temp = project();
    let report = "src/engine.rs:2 and src/engine.rs:9";
    assert_eq!(
        checked(report, temp.path(), None),
        ["src/engine.rs:9 | src/engine.rs has 3 lines"]
    );
}

#[test]
fn a_bare_name_is_a_citation_when_it_names_a_file_it_could_read() {
    let temp = project();
    fs::write(temp.path().join("Makefile"), "all:\n\ttrue\n").unwrap();
    let report = "Makefile:2 and Makefile:9; note:3, localhost:8080 and 10:30 are prose";
    assert_eq!(
        checked(report, temp.path(), None),
        ["Makefile:9 | Makefile has 2 lines"]
    );
}

#[test]
fn line_anchors_are_checked() {
    let temp = project();
    let report = "src/engine.rs#L2, src/engine.rs#L2-L3, src/engine.rs#L1-3, src/engine.rs#L9 and README.md#install";
    assert_eq!(
        checked(report, temp.path(), None),
        ["src/engine.rs#L9 | src/engine.rs has 3 lines"]
    );
}

#[test]
fn windows_paths_are_checked() {
    let temp = project();
    let report = r"src\engine.rs:2 src\engine.rs:9 C:\work\engine.rs:1 C:/work/engine.rs:1";
    assert_eq!(
        checked(report, temp.path(), None),
        [
            r"src\engine.rs:9 | src/engine.rs has 3 lines".to_string(),
            format!(r"C:\work\engine.rs:1 | {NOT_READABLE}"),
            format!("C:/work/engine.rs:1 | {NOT_READABLE}"),
        ]
    );
}

#[test]
fn a_line_reference_in_a_form_that_cannot_be_checked_is_bad() {
    let temp = project();
    let report = "src/engine.rs:L2; src/engine.rs#2; src/engine.rs line 2; see line 2 of src/engine.rs. Also lines 1-2 in engine.rs.";
    let bad = checked(report, temp.path(), None);
    let cited: Vec<&str> = bad
        .iter()
        .map(|row| row.split(" | ").next().unwrap())
        .collect();
    assert_eq!(
        cited,
        [
            "src/engine.rs:L2",
            "src/engine.rs#2",
            "src/engine.rs line 2",
            "line 2 of src/engine.rs",
            "lines 1-2 in engine.rs",
        ]
    );
    assert!(bad.iter().all(|row| row.ends_with(UNCHECKABLE)), "{bad:?}");
    let prose = "Cargo.toml:dependencies, README.md#install, see line 2 below, page 4 of 9";
    assert!(checked(prose, temp.path(), None).is_empty());
}

#[test]
fn the_correction_asks_for_path_line() {
    let bad = [BadCitation {
        citation: "a.rs line 2".into(),
        why: UNCHECKABLE.into(),
    }];
    assert!(correction(&bad).contains("Write every citation as path:line or path:start-end"));
}

#[test]
fn the_rerun_prompt_holds_the_task_the_report_and_the_correction() {
    let bad = [BadCitation {
        citation: "a.rs:9".into(),
        why: "a.rs has 1 line".into(),
    }];
    let prompt = rerun_prompt("Find it.", "It is in a.rs:9.", &bad);
    assert!(prompt.starts_with("Find it.\n\nYour previous report:\nIt is in a.rs:9.\n\n"));
    assert!(prompt.ends_with(&correction(&bad)));
}

#[test]
fn the_correction_and_the_failure_list_each_bad_citation() {
    let bad = [BadCitation {
        citation: "src/engine.rs:9".into(),
        why: "src/engine.rs has 3 lines".into(),
    }];
    let correction = correction(&bad);
    assert!(correction.contains("- `src/engine.rs:9`: src/engine.rs has 3 lines"));
    let unverified = |reason| Unverified {
        reason,
        bad: bad.to_vec(),
    };
    let still = failure("search helper", &unverified(Reason::StillBad));
    assert!(still.starts_with("the search helper's report still cites"));
    assert!(still.contains("`src/engine.rs:9`"));
    let empty = failure("code helper", &unverified(Reason::EmptyCorrection));
    assert!(empty.starts_with("the code helper sent an empty report"));
    let spent = failure("code helper", &unverified(Reason::NoRequestsLeft));
    assert!(spent.contains("no requests left"));
}
