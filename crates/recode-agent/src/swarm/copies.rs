//! The copies that helpers work in, and whether what two of them changed is the same.

use super::snapshot::{self, SnapshotStats};
use super::{EDIT_OVERLAP_COMPARE_BYTES, EDIT_OVERLAP_COMPARE_SECONDS, EditableCopy};
use recode_core::paths::Dirs;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Create a bounded filtered copy for an opt-in read-only helper.
pub(crate) fn readonly_copy(
    project: &std::path::Path,
    home: &std::path::Path,
    parent: &std::path::Path,
    dirs: &Dirs,
) -> Result<(PathBuf, SnapshotStats), String> {
    let snapshot = snapshot::create_workers(project, home, parent, Some(dirs))?;
    Ok((snapshot.base, snapshot.stats))
}

pub(super) fn compare_source_paths_with_limits(
    baseline: &std::path::Path,
    source: &std::path::Path,
    paths: &[String],
    max_paths: usize,
    max_bytes: u64,
    max_time: Duration,
) -> Value {
    let started = Instant::now();
    let mut remaining = max_bytes;
    let mut comparisons = Vec::with_capacity(paths.len().min(max_paths));
    for path in paths.iter().take(max_paths) {
        let (comparison, reason) = if started.elapsed() >= max_time {
            (
                snapshot::ContentComparison::Unknown,
                Some(snapshot::ComparisonUnknown::TimeLimit),
            )
        } else {
            snapshot::compare_helper_contents(&[baseline, source], path, &mut remaining)
        };
        let (mode, mode_reason) = if started.elapsed() >= max_time {
            (
                snapshot::ModeComparison::Unknown,
                Some(snapshot::ComparisonUnknown::TimeLimit),
            )
        } else {
            snapshot::compare_helper_modes(&[baseline, source], path)
        };
        comparisons.push(
            serde_json::json!({"content_comparison":comparison,"unknown_reason":reason,
            "mode_comparison":mode,"mode_unknown_reason":mode_reason}),
        );
    }
    serde_json::json!({"scope":"listed_changed_paths", "comparison_authenticated":false,
        "comparison_read_limit_bytes":max_bytes, "comparison_time_limit_seconds":max_time.as_secs(),
        "comparisons":comparisons})
}

/// Inspect only the bounded displayed exact-path overlaps, after all helpers settle.
pub(crate) fn compare_edit_overlaps(
    copies: &[EditableCopy],
    ids: &[String],
    changes: &[(Vec<String>, String, bool)],
    max_paths: usize,
) -> Result<Value, String> {
    compare_edit_overlaps_with_limits(
        copies,
        ids,
        changes,
        max_paths,
        EDIT_OVERLAP_COMPARE_BYTES,
        Duration::from_secs(EDIT_OVERLAP_COMPARE_SECONDS),
    )
}

fn compare_edit_overlaps_with_limits(
    copies: &[EditableCopy],
    ids: &[String],
    changes: &[(Vec<String>, String, bool)],
    max_paths: usize,
    max_bytes: u64,
    max_time: Duration,
) -> Result<Value, String> {
    if copies.len() != ids.len() || changes.len() != ids.len() {
        return Err("editable helper comparison inputs are incomplete".into());
    }
    let mut changed_by = BTreeMap::<String, Vec<usize>>::new();
    for (index, (paths, _, _)) in changes.iter().enumerate() {
        for path in paths {
            changed_by.entry(path.clone()).or_default().push(index);
        }
    }
    let matching: Vec<_> = changed_by
        .into_iter()
        .filter(|(_, indices)| indices.len() > 1)
        .collect();
    let count = matching.len();
    let omitted = count.saturating_sub(max_paths);
    let started = Instant::now();
    let mut remaining = max_bytes;
    let mut paths = Vec::with_capacity(count.min(max_paths));
    for (path, indices) in matching.into_iter().take(max_paths) {
        let helpers: Vec<_> = indices.iter().map(|index| ids[*index].clone()).collect();
        let roots: Vec<_> = indices.iter().map(|index| copies[*index].work()).collect();
        let (comparison, reason) = if started.elapsed() >= max_time {
            (
                snapshot::ContentComparison::Unknown,
                Some(snapshot::ComparisonUnknown::TimeLimit),
            )
        } else {
            snapshot::compare_helper_contents(&roots, &path, &mut remaining)
        };
        paths.push(serde_json::json!({"path":path,"helpers":helpers,
            "content_comparison":comparison,"unknown_reason":reason}));
    }
    Ok(
        serde_json::json!({"exact_paths_only":true,"path_count":count,
        "paths_omitted":omitted,"paths":paths,
        "content_comparison":"final_copy_bytes", "comparison_authenticated":false,
        "comparison_read_limit_bytes":max_bytes,
        "comparison_time_limit_seconds":max_time.as_secs()}),
    )
}

#[cfg(all(test, unix))]
mod overlap_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn source_comparison_reports_mode_drift_and_unknowns_separately_from_contents() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let baseline = temp.path().join("baseline");
        let source = temp.path().join("source");
        fs::create_dir(&baseline).unwrap();
        fs::create_dir(&source).unwrap();
        for dir in [&baseline, &source] {
            fs::write(dir.join("same"), "ordinary content").unwrap();
            fs::write(dir.join("mode_changed"), "ordinary content").unwrap();
            fs::set_permissions(dir.join("same"), fs::Permissions::from_mode(0o640)).unwrap();
            fs::set_permissions(dir.join("mode_changed"), fs::Permissions::from_mode(0o640))
                .unwrap();
        }
        fs::set_permissions(
            source.join("mode_changed"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        symlink("same", source.join("link")).unwrap();
        fs::write(baseline.join("link"), "ordinary content").unwrap();
        let paths = ["same", "mode_changed", "missing", "link"].map(str::to_owned);
        let result = compare_source_paths_with_limits(
            &baseline,
            &source,
            &paths,
            4,
            1024,
            Duration::from_secs(5),
        );
        assert_eq!(result["comparisons"][0]["mode_comparison"], "identical");
        assert_eq!(result["comparisons"][1]["content_comparison"], "identical");
        assert_eq!(result["comparisons"][1]["mode_comparison"], "different");
        assert_eq!(
            result["comparisons"][2]["mode_comparison"],
            "not_applicable"
        );
        assert_eq!(result["comparisons"][3]["mode_comparison"], "unknown");
        assert_eq!(
            result["comparisons"][3]["mode_unknown_reason"],
            "unavailable"
        );
        assert!(!result.to_string().contains("ordinary content"));
        let limited = compare_source_paths_with_limits(
            &baseline,
            &source,
            &paths[1..2],
            1,
            1,
            Duration::from_secs(5),
        );
        assert_eq!(limited["comparisons"][0]["content_comparison"], "unknown");
        assert_eq!(limited["comparisons"][0]["unknown_reason"], "byte_limit");
        assert_eq!(limited["comparisons"][0]["mode_comparison"], "different");
        let timed_out =
            compare_source_paths_with_limits(&baseline, &source, &paths, 1, 1024, Duration::ZERO);
        assert_eq!(timed_out["comparisons"][0]["mode_comparison"], "unknown");
        assert_eq!(
            timed_out["comparisons"][0]["mode_unknown_reason"],
            "time_limit"
        );
    }

    #[test]
    fn source_comparison_reports_contents_presence_limits_and_omissions() {
        let temp = tempfile::tempdir().unwrap();
        let baseline = temp.path().join("baseline");
        let source = temp.path().join("source");
        fs::create_dir(&baseline).unwrap();
        fs::create_dir(&source).unwrap();
        for path in ["same", "different", "removed", "link", "hard"] {
            fs::write(baseline.join(path), "PRIVATE_SOURCE_BYTES").unwrap();
        }
        fs::write(source.join("same"), "PRIVATE_SOURCE_BYTES").unwrap();
        fs::write(source.join("different"), "changed").unwrap();
        symlink("same", source.join("link")).unwrap();
        fs::write(source.join("hard-target"), "PRIVATE_SOURCE_BYTES").unwrap();
        fs::hard_link(source.join("hard-target"), source.join("hard")).unwrap();
        let paths: Vec<String> = [
            "same",
            "different",
            "removed",
            "new",
            "link",
            "hard",
            "omitted",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let result = compare_source_paths_with_limits(
            &baseline,
            &source,
            &paths,
            6,
            1024,
            Duration::from_secs(5),
        );
        assert_eq!(result["scope"], "listed_changed_paths");
        assert_eq!(result["comparison_authenticated"], false);
        assert_eq!(
            result["comparisons"],
            serde_json::json!([
                {"content_comparison":"identical","unknown_reason":null,"mode_comparison":"identical","mode_unknown_reason":null},
                {"content_comparison":"different","unknown_reason":null,"mode_comparison":"identical","mode_unknown_reason":null},
                {"content_comparison":"different","unknown_reason":null,"mode_comparison":"not_applicable","mode_unknown_reason":null},
                {"content_comparison":"identical","unknown_reason":null,"mode_comparison":"not_applicable","mode_unknown_reason":null},
                {"content_comparison":"unknown","unknown_reason":"unavailable","mode_comparison":"unknown","mode_unknown_reason":"unavailable"},
                {"content_comparison":"unknown","unknown_reason":"unavailable","mode_comparison":"unknown","mode_unknown_reason":"unavailable"}
            ])
        );
        assert!(!result.to_string().contains("PRIVATE_SOURCE_BYTES"));
        let limited = compare_source_paths_with_limits(
            &baseline,
            &source,
            &paths,
            1,
            1,
            Duration::from_secs(5),
        );
        assert_eq!(limited["comparisons"][0]["content_comparison"], "unknown");
        assert_eq!(limited["comparisons"][0]["unknown_reason"], "byte_limit");
        let timed_out =
            compare_source_paths_with_limits(&baseline, &source, &paths, 1, 1024, Duration::ZERO);
        assert_eq!(timed_out["comparisons"][0]["content_comparison"], "unknown");
        assert_eq!(timed_out["comparisons"][0]["unknown_reason"], "time_limit");
    }

    #[test]
    fn overlap_limits_and_unavailable_files_are_reported_as_unknown() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("file"), "before").unwrap();
        let original =
            EditableCopy(snapshot::create(&project, temp.path(), temp.path(), None).unwrap());
        let copies = original.into_parallel(2).unwrap();
        for copy in &copies {
            fs::write(copy.work().join("file"), "abc").unwrap();
        }
        let changes: Vec<_> = copies.iter().map(|copy| copy.changes().unwrap()).collect();
        let ids = vec!["first".into(), "second".into()];
        let result = compare_edit_overlaps_with_limits(
            &copies,
            &ids,
            &changes,
            64,
            7,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(result["paths"][0]["content_comparison"], "unknown");
        assert_eq!(result["paths"][0]["unknown_reason"], "byte_limit");
        let result =
            compare_edit_overlaps_with_limits(&copies, &ids, &changes, 64, 100, Duration::ZERO)
                .unwrap();
        assert_eq!(result["paths"][0]["content_comparison"], "unknown");
        assert_eq!(result["paths"][0]["unknown_reason"], "time_limit");
        fs::remove_file(copies[1].work().join("file")).unwrap();
        symlink("missing", copies[1].work().join("file")).unwrap();
        let result = compare_edit_overlaps_with_limits(
            &copies,
            &ids,
            &changes,
            64,
            100,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(result["paths"][0]["content_comparison"], "unknown");
        assert_eq!(result["paths"][0]["unknown_reason"], "unavailable");
    }
}

/// Create a bounded filtered base and work copy for an opt-in editable helper.
pub(crate) fn editable_copy(
    project: &std::path::Path,
    home: &std::path::Path,
    parent: &std::path::Path,
    dirs: &Dirs,
) -> Result<EditableCopy, String> {
    snapshot::create(project, home, parent, Some(dirs)).map(EditableCopy)
}
