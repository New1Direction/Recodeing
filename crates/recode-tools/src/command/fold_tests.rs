use super::*;
use std::path::Path;

fn fold_now(
    kind: RunnerKind,
    out: &str,
    err: &str,
    log: Option<&Path>,
) -> Option<(String, String, usize, usize)> {
    let plen = log.map(|p| p.as_os_str().len());
    plan(kind, out, err, 16 * 1024, 48 * 1024, plen).map(|p| p.render(out, err, log))
}

#[test]
fn detects_recognized_runners_setup_segments_and_wrappers() {
    let cases = [
        ("cargo test", RunnerKind::Cargo),
        ("cargo nextest run --workspace", RunnerKind::Cargo),
        ("cargo build --release", RunnerKind::Cargo),
        ("cargo check --all-targets", RunnerKind::Cargo),
        ("cargo clippy -- -D warnings", RunnerKind::Cargo),
        ("cargo +nightly test 2>&1", RunnerKind::Cargo),
        ("/usr/local/bin/cargo test -- -k \"a|b\"", RunnerKind::Cargo),
        (
            "cd a && export F=1 && unset CI && set -e && source .env && . ./e.sh && RUST_LOG=info cargo test",
            RunnerKind::Cargo,
        ),
        (
            "env -u F BAR=1 time -p nice -n 5 timeout 60s stdbuf -oL cargo build",
            RunnerKind::Cargo,
        ),
        ("cargo build && cargo test || true", RunnerKind::Cargo),
        ("pytest -vv", RunnerKind::Pytest),
        ("py.test tests/", RunnerKind::Pytest),
        ("python -m pytest -k 'a|b'", RunnerKind::Pytest),
        ("python3 -u -m pytest", RunnerKind::Pytest),
        ("python3.12 -W ignore -m pytest", RunnerKind::Pytest),
        ("./.venv/bin/pytest", RunnerKind::Pytest),
        ("uv run pytest", RunnerKind::Pytest),
        ("poetry run pytest", RunnerKind::Pytest),
        ("pdm run pytest", RunnerKind::Pytest),
        ("go test ./...", RunnerKind::GoTest),
        ("/usr/local/go/bin/go test -v ./...", RunnerKind::GoTest),
        ("gotestsum --format pkgname", RunnerKind::GoTest),
        ("node --test", RunnerKind::NodeTest),
        (
            "node --experimental-strip-types --test test/a.test.ts",
            RunnerKind::NodeTest,
        ),
        ("jest --verbose", RunnerKind::JestVitest),
        ("vitest run", RunnerKind::JestVitest),
        ("./node_modules/.bin/jest", RunnerKind::JestVitest),
        ("npx jest", RunnerKind::JestVitest),
        ("bunx vitest run", RunnerKind::JestVitest),
        ("pnpm exec jest", RunnerKind::JestVitest),
        ("yarn exec vitest run", RunnerKind::JestVitest),
        ("pnpm vitest run", RunnerKind::JestVitest),
        ("yarn jest", RunnerKind::JestVitest),
        ("npm test", RunnerKind::JsPackageTest),
        ("npm run test", RunnerKind::JsPackageTest),
        ("pnpm test", RunnerKind::JsPackageTest),
        ("pnpm run test", RunnerKind::JsPackageTest),
        ("yarn test", RunnerKind::JsPackageTest),
        ("yarn run test", RunnerKind::JsPackageTest),
    ];
    for (cmd, expected) in cases {
        assert_eq!(detect_kind(cmd), Some(expected), "{cmd}");
    }
}

#[test]
fn rejects_pipes_machine_flags_and_unrecognized_commands() {
    let rejected = [
        "",
        "cargo test | tail -n 20",
        "cargo test |& tee out.log",
        "cargo test &",
        "cargo test 'unclosed",
        "cargo test --json",
        "go test -json ./...",
        "gotestsum --format=json",
        "gotestsum --format json",
        "cargo check --message-format=json",
        "cargo check --message-format json",
        "cargo test -- --list",
        "cargo nextest list",
        "pytest --collect-only",
        "pytest --co",
        "jest --json",
        "cargo run --bin app",
        "python -c \"print('::a PASSED')\"",
        "python3 -c \"print('test a ... ok')\"",
        "python3 script.py",
        "node -e \"console.log('ok 1')\"",
        "node app.js --test",
        "go run .",
        "go build ./...",
        "npm run build",
        "cargo test && echo done",
        "pytest; ls -la",
        "cargo test && cargo run",
        "cargo test && pytest",
        "cat test_output.log",
    ];
    for cmd in rejected {
        assert_eq!(detect_kind(cmd), None, "{cmd}");
    }
}

#[test]
fn folds_cargo_tests_build_progress_and_latches_around_failures() {
    let mut err = String::from(
        "    Updating crates.io index\n Downloading crates ...\n     Locking 12 packages to latest compatible versions\n",
    );
    for i in 0..15 {
        err.push_str(&format!(
            "\x1b[1;32m   Compiling\x1b[0m crate_{i:02} v1.0.{i}\n"
        ));
    }
    err.push_str("    Checking app v0.1.0 (/ws)\n       Fresh syn v2.0.0\n  Downloaded hex v0.4.3\n Documenting app v0.1.0\n");
    err.push_str("warning: unused x\n  --> src/lib.rs:4:9\nnote: keep\nhelp: fix\n    Finished `test` profile [unoptimized] target(s) in 1.2s\n");

    let mut out = String::from("     Running unittests src/lib.rs\nrunning 32 tests\n");
    for i in 0..20 {
        out.push_str(&format!(
            "test suite::alpha_{i:02} ... \x1b[32mok\x1b[0m <0.001s>\n"
        ));
    }
    out.push_str(
        "test suite::broken ... FAILED\ntest suite::slow ... ignored\n\nfailures:\n\n---- suite::broken stdout ----\ntest fake_inside_failure ... ok\nassertion failed\n\n---- suite::broken stderr ----\ntest fake_stderr ... ok\n\ntest result: FAILED. 20 passed; 1 failed; 1 ignored\n",
    );
    for i in 0..12 {
        out.push_str(&format!(
            "        PASS [   0.00{i}s] app second::case_{i:02}\n"
        ));
    }
    out.push_str("   Doc-tests app\ntest result: ok. 12 passed; 0 failed\n");

    let log = Path::new("/tmp/cmd-1.log");
    let (fout, ferr, lines, bytes) = fold_now(RunnerKind::Cargo, &out, &err, Some(log)).unwrap();
    assert_eq!(lines, 22 + 20 + 12);
    assert!(bytes > 256);
    assert!(ferr.contains(
        "... [folded 22 build progress lines; full redacted output saved to /tmp/cmd-1.log] ..."
    ));
    for keep in [
        "warning: unused x",
        "--> src/lib.rs:4:9",
        "note: keep",
        "help: fix",
        "Finished `test` profile",
    ] {
        assert!(ferr.contains(keep), "missing {keep}");
    }
    assert!(fout.contains(
        "... [folded 20 passing test lines; full redacted output saved to /tmp/cmd-1.log] ..."
    ));
    assert!(fout.contains("... [folded 12 passing test lines] ..."));
    assert_eq!(fout.matches("full redacted output saved to").count(), 1);
    for keep in [
        "suite::broken ... FAILED",
        "suite::slow ... ignored",
        "test fake_inside_failure ... ok",
        "test fake_stderr ... ok",
        "test result: FAILED",
        "Doc-tests app",
        "test result: ok.",
    ] {
        assert!(fout.contains(keep), "missing {keep}");
    }
}

#[test]
fn folds_pytest_and_latches_off_permanently_on_failures() {
    let mut out = String::new();
    for i in 0..15 {
        out.push_str(&format!(
            "tests/test_a.py::test_case_{i:02} PASSED                      [ 50%]\n"
        ));
    }
    out.push_str("tests/test_b.py .......... [ 60%]\ntests/test_c.py ..... [ 70%]\ntests/test_d.py ..F.. [ 80%]\ntests/test_e.py ..s.. [ 85%]\n");
    out.push_str(
        "=================================== FAILURES ===================================\n",
    );
    for i in 0..10 {
        out.push_str(&format!(
            "tests/fake.py::test_after_fail_{i:02} PASSED [100%]\n"
        ));
    }
    let (fout, _, lines, _) = fold_now(RunnerKind::Pytest, &out, "", None).unwrap();
    assert_eq!(lines, 17);
    assert!(fout.contains("... [folded 17 passing test lines] ..."));
    assert!(
        fout.contains("tests/test_d.py ..F.. [ 80%]")
            && fout.contains("tests/test_e.py ..s.. [ 85%]")
    );
    assert!(fout.contains("tests/fake.py::test_after_fail_00 PASSED"));

    for trigger in [
        "=== ERRORS ===",
        "=== short test summary info ===",
        "___ test_x ___",
        "________ test_y ________",
        "Traceback (most recent call last):",
    ] {
        let mut s = String::new();
        for i in 0..12 {
            s.push_str(&format!(
                "tests/test_ok.py::test_before_{i:02} PASSED [ 50%]\n"
            ));
        }
        s.push_str(&format!("{trigger}\n"));
        for i in 0..10 {
            s.push_str(&format!(
                "tests/test_ok.py::test_after_{i:02} PASSED [100%]\n"
            ));
        }
        let (res, _, n, _) = fold_now(RunnerKind::Pytest, &s, "", None).unwrap();
        assert_eq!(n, 12, "trigger: {trigger}");
        assert!(res.contains("test_after_00 PASSED"), "trigger: {trigger}");
    }
}

#[test]
fn folds_go_test_and_enforces_fail_and_panic_latches() {
    let mut out = String::new();
    for i in 0..10 {
        out.push_str(&format!(
            "=== RUN   TestPass{i:02}\n--- PASS: TestPass{i:02} (0.00s)\n"
        ));
    }
    out.push_str(
        "=== RUN   TestWithLog\n    a_test.go:10: diagnostic\n--- PASS: TestWithLog (0.00s)\n",
    );
    out.push_str("--- FAIL: TestBroken (0.01s)\n    --- PASS: TestBroken/sub_a (0.00s)\n    --- PASS: TestBroken/sub_b (0.00s)\n");
    for i in 0..6 {
        out.push_str(&format!("ok  \tgithub.com/org/repo/pkg{i}\t0.01s\n"));
    }
    out.push_str("?   \tgithub.com/org/repo/empty1\t[no test files]\n?   \tgithub.com/org/repo/empty2\t[no test files]\n");
    out.push_str("panic: boom\ngoroutine 1 [running]:\n");
    for i in 0..10 {
        out.push_str(&format!(
            "ok  \tgithub.com/org/repo/after_panic_{i}\t0.01s\n"
        ));
    }
    let (fout, _, lines, _) = fold_now(RunnerKind::GoTest, &out, "", None).unwrap();
    assert_eq!(lines, 20 + 8);
    assert!(fout.contains("=== RUN   TestWithLog\n    a_test.go:10: diagnostic"));
    assert!(fout.contains("--- PASS: TestBroken/sub_a") && fout.contains("after_panic_0"));
    assert!(!fout.contains("TestPass00"));

    // fatal error: and goroutine also latch permanently.
    for trigger in [
        "fatal error: concurrent map writes",
        "goroutine 9 [running]:",
    ] {
        let s = format!(
            "{}{trigger}\n{}",
            "ok  \tgithub.com/org/repo/pkg/before\t0.01s\n".repeat(12),
            "ok  \tgithub.com/org/repo/pkg/after\t0.01s\n".repeat(10)
        );
        let (res, _, n, _) = fold_now(RunnerKind::GoTest, &s, "", None).unwrap();
        assert_eq!(n, 12, "{trigger}");
        assert!(res.contains("pkg/after"), "{trigger}");
    }
}

#[test]
fn folds_node_test_jest_vitest_and_js_package_test() {
    let mut node_out = String::new();
    for i in 0..10 {
        node_out.push_str(&format!("  ✔ handles case {i:02} (0.4ms)\n"));
    }
    for i in 1..=10 {
        node_out.push_str(&format!("ok {i} - tap passing case number {i:02}\n"));
    }
    node_out.push_str("ok 11 - skipped # SKIP reason\nok 12 - todo # TODO later\nnot ok 13 - failed case\nℹ failing tests:\n✔ fake after latch\n");
    let (nf, _, nlines, _) = fold_now(RunnerKind::NodeTest, &node_out, "", None).unwrap();
    assert_eq!(nlines, 20);
    for keep in [
        "# SKIP",
        "# TODO",
        "not ok 13",
        "ℹ failing tests:",
        "✔ fake after latch",
    ] {
        assert!(nf.contains(keep), "missing {keep}");
    }

    for latch in [
        "Summary of all failing tests",
        "⎯⎯⎯ Failed Tests 1 ⎯⎯⎯",
        "  ● Suite › bad",
    ] {
        let mut je = String::new();
        for i in 0..12 {
            je.push_str(&format!("PASS src/components/widget_{i:02}.test.tsx\n"));
        }
        je.push_str(&format!("  ✓ renders header (4 ms)\n  ✔ renders footer (2 ms)\n{latch}\nPASS src/after.test.tsx\nTest Suites: 1 failed, 12 passed, 13 total\n"));
        let (_, ferr, jlines, _) = fold_now(RunnerKind::JestVitest, "", &je, None).unwrap();
        assert_eq!(jlines, 14, "{latch}");
        assert!(ferr.contains("PASS src/after.test.tsx"), "{latch}");
    }

    let jest_pkg = format!(
        "{}Test Suites: 12 passed, 12 total\n",
        "PASS src/mod.test.tsx\n".repeat(14)
    );
    assert!(fold_now(RunnerKind::JsPackageTest, "", &jest_pkg, None).is_some());
    let vitest_pkg = format!(
        "{} Test Files  12 passed (12)\n",
        " ✓ src/mod.test.ts (10 tests) 5ms\n".repeat(12)
    );
    assert!(fold_now(RunnerKind::JsPackageTest, &vitest_pkg, "", None).is_some());
    let node_pkg = format!("{node_out}ℹ tests 20\n");
    assert!(fold_now(RunnerKind::JsPackageTest, &node_pkg, "", None).is_some());
    let unknown = "PASS custom_script_line_without_summary\n".repeat(20);
    assert!(fold_now(RunnerKind::JsPackageTest, &unknown, "", None).is_none());
}

#[test]
fn respects_safety_guards_thresholds_and_never_expands() {
    let mut guarded = String::new();
    for i in 0..10 {
        guarded.push_str(&format!("test suite::case_{i:02} ... ok\rERROR hidden\n"));
    }
    guarded.push_str("... [500 bytes left out] ...\n");
    guarded.push_str(OUTPUT_OMITTED);
    guarded.push('\n');
    assert!(fold_now(RunnerKind::Cargo, &guarded, "", None).is_none());

    let three = "test very_long_test_name_for_bytes_01 ... ok\n".repeat(3);
    assert!(plan(RunnerKind::Cargo, &three, "", 16 * 1024, 48 * 1024, None).is_none());

    let small = format!(
        "running 6 tests\n{}test result: ok.\n",
        "test mod_a::case_0001 ... ok\n".repeat(6)
    );
    assert!(plan(RunnerKind::Cargo, &small, "", 16 * 1024, 48 * 1024, None).is_none());
    let (fout, _, lines, saved) = plan(RunnerKind::Cargo, &small, "", 80, 80, None)
        .unwrap()
        .render(&small, "", None);
    assert_eq!(lines, 6);
    assert!(saved > 0 && fout.len() <= 160 && fout.len() < small.len());

    let medium = "test suite::short_case_01 ... ok\n".repeat(8);
    assert!(
        plan(
            RunnerKind::Cargo,
            &medium,
            "",
            16 * 1024,
            48 * 1024,
            Some(500)
        )
        .is_none()
    );
}
