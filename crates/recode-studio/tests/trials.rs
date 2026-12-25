//! Studies: decisions under noise, locked measurements, and files that go back.

use recode_studio::trial::{
    Better, Lab, Metric, Outcome, Plan, Trial, decide, rank_test, read_metric,
};
use std::collections::BTreeMap;
use std::fs;

fn metric(repeats: usize, least_effect: f64) -> Metric {
    Metric {
        command: "python3 bench.py".into(),
        name: "ms".into(),
        better: Better::Lower,
        unit: "ms".into(),
        least_effect,
        repeats,
    }
}

fn plan() -> Plan {
    Plan {
        goal: "faster".into(),
        metric: metric(3, 0.02),
        guards: vec!["python3 test.py".into()],
        files: vec!["src/sort.py".into(), "src/new.py".into()],
        locked: vec![],
        final_check: String::new(),
        max_trials: 3,
    }
}

fn trial(number: usize, outcome: Outcome, values: &[f64]) -> Trial {
    Trial {
        number,
        hypothesis: "h".into(),
        change: "c".into(),
        values: values.to_vec(),
        outcome,
        reason: "r".into(),
        seconds: 0.1,
        files: BTreeMap::new(),
    }
}

#[test]
fn a_change_is_kept_only_beyond_noise_and_the_asked_effect() {
    let m = metric(3, 0.02);
    assert!(decide(&[80.0, 81.0, 82.0], &[100.0, 101.0, 99.0], &m).0);
    assert!(
        !decide(&[99.0, 98.9, 99.1], &[100.0, 100.1, 99.9], &m).0,
        "1% is under the 2% asked for"
    );
    let (kept, why) = decide(&[90.0, 104.0, 93.0], &[100.0, 92.0, 101.0], &m);
    assert!(!kept && why.contains("noise"), "{why}");
    assert!(!decide(&[110.0; 3], &[100.0; 3], &m).0);
    // Five overlapping repeats can still be a real difference.
    let five = metric(5, 0.0);
    assert!(
        decide(
            &[90.0, 91.0, 92.0, 93.0, 96.5],
            &[96.0, 97.0, 98.0, 99.0, 100.0],
            &five
        )
        .0
    );
    let up = Metric {
        better: Better::Higher,
        ..metric(1, 0.0)
    };
    assert!(
        decide(&[0.82], &[0.80], &up).0,
        "a fixed score needs no repeats"
    );
    assert!(!decide(&[0.80], &[0.80], &up).0);
}

#[test]
fn the_rank_test_matches_the_published_table() {
    let (low, high) = ([1.0, 2.0, 3.0, 4.0, 5.0], [6.0, 7.0, 8.0, 9.0, 10.0]);
    assert!((rank_test(&low, &high, Better::Lower) - 1.0 / 252.0).abs() < 1e-12);
    assert!((rank_test(&high, &low, Better::Lower) - 1.0).abs() < 1e-12);
    // U = 4 for 5 and 5 is 0.048 one-sided.
    let mixed = rank_test(
        &[1.0, 2.0, 3.0, 5.0, 8.0],
        &[4.0, 6.0, 7.0, 9.0, 10.0],
        Better::Lower,
    );
    assert!((mixed - 0.0476).abs() < 0.001, "{mixed}");
}

#[test]
fn the_named_number_is_read_from_ordinary_output() {
    for (text, value) in [
        ("warmup ms=900\nms=12.5\n", 12.5),
        ("{\"rms\": 4, \"ms\": -1.5e2}", -150.0),
        ("ms: 7 (of 9)", 7.0),
    ] {
        assert_eq!(read_metric(text, "ms"), Some(value), "{text}");
    }
    assert_eq!(read_metric("items=3", "ms"), None);
    assert_eq!(read_metric("done in 3 steps\nscore 0.91\n", ""), Some(0.91));
}

#[test]
fn the_benchmark_is_locked_and_files_go_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/sort.py"), "v1").unwrap();
    fs::write(root.join("bench.py"), "bench").unwrap();
    let mut lab = Lab::start(root, "sort-speed", plan()).unwrap();
    assert_eq!(
        lab.study.plan.locked,
        ["bench.py"],
        "named by the command, so locked"
    );
    lab.save_files("best").unwrap();
    lab.record(trial(0, Outcome::Baseline, &[100.0])).unwrap();
    assert!(Lab::start(root, "sort-speed", plan()).is_err());

    fs::write(root.join("src/sort.py"), "v2").unwrap();
    fs::write(root.join("src/new.py"), "extra").unwrap();
    lab.record(trial(1, Outcome::Discarded, &[120.0])).unwrap();
    lab.restore_files("best").unwrap();
    assert_eq!(fs::read_to_string(root.join("src/sort.py")).unwrap(), "v1");
    assert!(
        !root.join("src/new.py").exists(),
        "it did not exist in the best state"
    );

    let again = Lab::open(root, "sort-speed").unwrap();
    assert_eq!(again.study.trials.len(), 2);
    assert_eq!(again.best().unwrap().number, 0);
    assert!(again.summary().contains("1 of 3 trials used"));
    again.check_locked().unwrap();
    fs::write(root.join("bench.py"), "easier").unwrap();
    assert!(
        again
            .check_locked()
            .unwrap_err()
            .to_string()
            .contains("part of the measurement")
    );
}

#[test]
fn paths_outside_the_project_are_refused_even_from_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.py"), "x").unwrap();
    for bad in ["../x", "/etc/passwd", ".git/config", ""] {
        let mut plan = plan();
        plan.files = vec![bad.into()];
        assert!(Lab::start(root, "s", plan).is_err(), "{bad}");
    }
    assert!(Lab::folder(root, "../up").is_err());
    let mut plan = plan();
    plan.files = vec!["a.py".into()];
    let lab = Lab::start(root, "s", plan).unwrap();
    lab.save().unwrap();
    let record = root.join(".recode/experiments/s/study.json");
    let text = fs::read_to_string(&record)
        .unwrap()
        .replace("\"a.py\"", "\"../../a.py\"");
    fs::write(&record, text).unwrap();
    assert!(Lab::open(root, "s").is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc/hosts", root.join("link.py")).unwrap();
        let mut plan = self::plan();
        plan.files = vec!["link.py".into()];
        assert!(Lab::start(root, "t", plan).is_err());
    }
}

/// A command of the study could plant a link; the copies the program makes must not follow it.
#[cfg(unix)]
#[test]
fn a_planted_link_is_refused_in_both_directions() {
    use std::os::unix::fs::symlink;
    let outside = tempfile::tempdir().unwrap();
    let key = outside.path().join("id_key");
    fs::write(&key, "private").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.py"), "v1").unwrap();
    let mut plan = plan();
    plan.files = vec!["a.py".into()];
    let lab = Lab::start(root, "s", plan.clone()).unwrap();
    lab.save_files("best").unwrap();
    lab.save().unwrap();
    let kept = root.join(".recode/experiments/s/best/a.py");

    // Reading: the key must not reach the project.
    fs::remove_file(&kept).unwrap();
    symlink(&key, &kept).unwrap();
    assert!(lab.restore_files("best").is_err());
    assert_eq!(fs::read_to_string(root.join("a.py")).unwrap(), "v1");
    fs::remove_file(&kept).unwrap();
    fs::hard_link(&key, &kept).unwrap();
    assert!(lab.restore_files("best").is_err());

    // Writing: the project must not reach the key.
    fs::remove_file(&kept).unwrap();
    symlink(&key, &kept).unwrap();
    assert!(lab.save_files("best").is_err());
    fs::remove_file(&kept).unwrap();
    let new = root.join(".recode/experiments/s/.study.json.study-new");
    symlink(&key, &new).unwrap();
    lab.save().unwrap();
    assert_eq!(fs::read_to_string(&key).unwrap(), "private");

    // The study's folder itself.
    symlink(outside.path(), root.join(".recode/experiments/t")).unwrap();
    assert!(Lab::start(root, "t", plan).is_err());
}

#[test]
fn a_record_asking_for_endless_repeats_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.py"), "v1").unwrap();
    let mut plan = plan();
    plan.files = vec!["a.py".into()];
    Lab::start(root, "s", plan).unwrap().save().unwrap();
    let record = root.join(".recode/experiments/s/study.json");
    let text = fs::read_to_string(&record).unwrap();
    let endless = text.replace("\"repeats\": 3", "\"repeats\": 3000000000");
    assert_ne!(text, endless);
    fs::write(&record, endless).unwrap();
    assert!(Lab::open(root, "s").is_err());
}

#[cfg(unix)]
#[test]
fn a_program_stays_a_program_when_it_is_put_back() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.sh"), "v1").unwrap();
    fs::set_permissions(root.join("a.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    let mut plan = plan();
    plan.files = vec!["a.sh".into()];
    let lab = Lab::start(root, "s", plan).unwrap();
    lab.save_files("best").unwrap();
    fs::write(root.join("a.sh"), "v2").unwrap();
    lab.restore_files("best").unwrap();
    let mode = fs::metadata(root.join("a.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
}
