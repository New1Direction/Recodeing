//! The only things a runner will execute. Each operation maps validated
//! arguments to a fixed argv (no shell), with outputs confined to the job
//! workspace. No signing, no deployment, no arbitrary commands.
use anyhow::{Result, bail};
use regex::Regex;
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::proto::{Diagnostic, TestSummary};

pub const OPERATIONS: &[&str] = &[
    "swift_build",
    "swift_test",
    "xcodebuild_build",
    "xcodebuild_test",
    "bun_test",
];

/// Which toolchain an operation needs (key in `Capabilities::toolchains`).
pub fn required_tool(op: &str) -> Option<&'static str> {
    match op {
        "swift_build" | "swift_test" => Some("swift"),
        "xcodebuild_build" | "xcodebuild_test" => Some("xcodebuild"),
        "bun_test" => Some("bun"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub argv: Vec<String>,
    /// (artifact name, path) collected after the run if present
    pub outputs: Vec<(String, PathBuf)>,
    /// Run under the macOS sandbox profile (network off, writes and home reads confined).
    pub sandbox: bool,
}

fn ident(v: &Value, key: &str, max: usize) -> Result<Option<String>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s))
            if !s.is_empty()
                && s.len() <= max
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)) =>
        {
            Ok(Some(s.clone()))
        }
        Some(_) => bail!("argument {key} must be a simple identifier ([A-Za-z0-9_.-], max {max})"),
    }
}

fn filter(v: &Value) -> Result<Option<String>> {
    match v.get("filter") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s))
            if !s.is_empty()
                && s.len() <= 200
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_.:/-".contains(c)) =>
        {
            Ok(Some(s.clone()))
        }
        Some(_) => bail!("filter must match [A-Za-z0-9_.:/-]{{1,200}}"),
    }
}

fn rel_path(v: &Value, key: &str, suffixes: &[&str]) -> Result<Option<String>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let p = Path::new(s);
            if s.is_empty()
                || p.is_absolute()
                || s.contains("..")
                || s.contains('\0')
                || !suffixes.iter().any(|x| s.ends_with(x))
            {
                bail!("{key} must be a relative path ending in {suffixes:?}");
            }
            if !s
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_.-/ ".contains(c))
            {
                bail!("{key} contains unsupported characters");
            }
            Ok(Some(s.clone()))
        }
        Some(_) => bail!("{key} must be a string"),
    }
}

fn only_keys(v: &Value, allowed: &[&str]) -> Result<()> {
    let Some(o) = v.as_object() else {
        bail!("args must be a JSON object")
    };
    if let Some(k) = o.keys().find(|k| !allowed.contains(&k.as_str())) {
        bail!("unsupported argument {k:?} (allowed: {allowed:?})");
    }
    Ok(())
}

fn configuration(v: &Value, swift: bool) -> Result<String> {
    let c = ident(v, "configuration", 32)?.unwrap_or_else(|| {
        if swift {
            "debug".into()
        } else {
            "Debug".into()
        }
    });
    let ok = if swift {
        ["debug", "release"].contains(&c.as_str())
    } else {
        ["Debug", "Release"].contains(&c.as_str())
    };
    if !ok {
        bail!("unsupported configuration {c}");
    }
    Ok(c)
}

/// Validate and expand an operation. `src` is the extracted source, `out`
/// the artifact directory; both live inside the job workspace.
pub fn plan(op: &str, args: &Value, src: &Path, out: &Path) -> Result<Plan> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mac = cfg!(target_os = "macos");
    match op {
        "swift_build" => {
            only_keys(args, &["configuration", "product"])?;
            let mut argv = vec![
                "swift".into(),
                "build".into(),
                "-c".into(),
                configuration(args, true)?,
                "--scratch-path".into(),
                s(&src.join(".orbd-build")),
            ];
            if let Some(p) = ident(args, "product", 128)? {
                argv.extend(["--product".into(), p]);
            }
            if mac {
                argv.push("--disable-sandbox".into()); // our outer sandbox replaces SwiftPM's (they cannot nest)
            }
            Ok(Plan {
                argv,
                outputs: vec![],
                sandbox: mac,
            })
        }
        "swift_test" => {
            only_keys(args, &["filter"])?;
            let xunit = out.join("xunit.xml");
            let mut argv = vec![
                "swift".into(),
                "test".into(),
                "--scratch-path".into(),
                s(&src.join(".orbd-build")),
                "--xunit-output".into(),
                s(&xunit),
            ];
            if let Some(f) = filter(args)? {
                argv.extend(["--filter".into(), f]);
            }
            if mac {
                argv.push("--disable-sandbox".into());
            }
            // SwiftPM writes XCTest results to the path and Swift Testing results
            // to `<stem>-swift-testing.xml` (Swift 6.x); collect whichever exist.
            let st = out.join("xunit-swift-testing.xml");
            Ok(Plan {
                argv,
                outputs: vec![
                    ("xunit.xml".into(), xunit),
                    ("xunit-swift-testing.xml".into(), st),
                ],
                sandbox: mac,
            })
        }
        "xcodebuild_build" | "xcodebuild_test" => {
            only_keys(args, &["project", "workspace", "scheme", "configuration"])?;
            let project = rel_path(args, "project", &[".xcodeproj"])?;
            let workspace = rel_path(args, "workspace", &[".xcworkspace"])?;
            let scheme =
                ident(args, "scheme", 128)?.ok_or_else(|| anyhow::anyhow!("scheme is required"))?;
            let mut argv: Vec<String> = vec!["xcodebuild".into()];
            match (project, workspace) {
                (Some(p), None) => argv.extend(["-project".into(), p]),
                (None, Some(w)) => argv.extend(["-workspace".into(), w]),
                _ => bail!("exactly one of project or workspace is required"),
            }
            argv.extend([
                "-scheme".into(),
                scheme,
                "-configuration".into(),
                configuration(args, false)?,
                "-destination".into(),
                "platform=macOS".into(),
                "-derivedDataPath".into(),
                s(&src.join(".orbd-derived")),
                // Never sign: no identities, no keychain access.
                "CODE_SIGNING_ALLOWED=NO".into(),
                "CODE_SIGNING_REQUIRED=NO".into(),
                "CODE_SIGN_IDENTITY=".into(),
            ]);
            let mut outputs = vec![];
            if op == "xcodebuild_test" {
                argv.extend([
                    "-resultBundlePath".into(),
                    s(&out.join("Test.xcresult")),
                    "test".into(),
                ]);
                outputs.push(("Test.xcresult.tar".into(), out.join("Test.xcresult")));
            } else {
                argv.push("build".into());
            }
            Ok(Plan {
                argv,
                outputs,
                sandbox: false,
            })
        }
        "bun_test" => {
            only_keys(args, &["filter"])?;
            let mut argv = vec!["bun".into(), "test".into()];
            if let Some(f) = filter(args)? {
                argv.push(f);
            }
            Ok(Plan {
                argv,
                outputs: vec![],
                sandbox: mac,
            })
        }
        other => bail!("operation {other:?} is not allowlisted (allowed: {OPERATIONS:?})"),
    }
}

/// Toolchains colour their output even when not on a terminal (Swift 6.4 does).
pub fn strip_ansi(s: &str) -> String {
    static ANSI_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = ANSI_RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").unwrap());
    re.replace_all(s, "").into_owned()
}

pub fn parse_tests(log: &str) -> TestSummary {
    static XC_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static ST_PASS_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static ST_FAIL_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static BUN_PASS_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static BUN_FAIL_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();

    let log = &strip_ansi(log);
    let last = |cell: &std::sync::OnceLock<Regex>, p: &str| -> Option<regex::Captures<'_>> {
        cell.get_or_init(|| Regex::new(p).unwrap())
            .captures_iter(log)
            .last()
    };
    let n = |c: &regex::Captures, i: usize| c.get(i).and_then(|m| m.as_str().parse::<u64>().ok());
    // XCTest (swift test, xcodebuild test)
    if let Some(c) = last(&XC_RE, r"Executed (\d+) tests?, with (\d+) failures?") {
        let (t, f) = (n(&c, 1).unwrap_or(0), n(&c, 2).unwrap_or(0));
        return TestSummary {
            passed: Some(t.saturating_sub(f)),
            failed: Some(f),
        };
    }
    // Swift Testing
    if let Some(c) = last(
        &ST_PASS_RE,
        r"Test run with (\d+) tests?(?: in \d+ suites?)? passed",
    ) {
        return TestSummary {
            passed: n(&c, 1),
            failed: Some(0),
        };
    }
    if let Some(c) = last(
        &ST_FAIL_RE,
        r"Test run with (\d+) tests?(?: in \d+ suites?)? failed",
    ) {
        return TestSummary {
            passed: None,
            failed: n(&c, 1).map(|_| 1).or(Some(1)),
        };
    }
    // bun
    let p = last(&BUN_PASS_RE, r"(?m)^\s*(\d+) pass\b").and_then(|c| n(&c, 1));
    let f = last(&BUN_FAIL_RE, r"(?m)^\s*(\d+) fail\b").and_then(|c| n(&c, 1));
    TestSummary {
        passed: p,
        failed: f,
    }
}

/// `file:line:col: error|warning: message` (clang, swiftc, xcodebuild).
pub fn parse_diagnostics(log: &str, src: &Path) -> Vec<Diagnostic> {
    static DIAG_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let log = &strip_ansi(log);
    let re = DIAG_RE
        .get_or_init(|| Regex::new(r"(?m)^(.+?):(\d+):(\d+): (error|warning): (.+)$").unwrap());
    let root = src.to_string_lossy().to_string();
    let mut out: Vec<Diagnostic> = vec![];
    let mut seen: std::collections::HashSet<(String, u32, u32, String, String)> =
        std::collections::HashSet::new();
    for c in re.captures_iter(log) {
        let file = c[1]
            .trim_start_matches(&root)
            .trim_start_matches('/')
            .to_string();
        let line = c[2].parse().unwrap_or(0);
        let column = c[3].parse().unwrap_or(0);
        let severity: String = c[4].into();
        let message: String = c[5].trim().into();
        if seen.insert((
            file.clone(),
            line,
            column,
            severity.clone(),
            message.clone(),
        )) {
            out.push(Diagnostic {
                file,
                line,
                column,
                severity,
                message,
            });
        }
        if out.len() >= 200 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_allowlisted_operations_with_validated_args() {
        let (src, out) = (Path::new("/w/src"), Path::new("/w/out"));
        let p = plan(
            "swift_test",
            &json!({ "filter": "MathTests/testClamp" }),
            src,
            out,
        )
        .unwrap();
        assert_eq!(&p.argv[..2], ["swift", "test"]);
        assert!(p.argv.contains(&"--filter".to_string()));
        let x = plan(
            "xcodebuild_test",
            &json!({ "project": "App.xcodeproj", "scheme": "App" }),
            src,
            out,
        )
        .unwrap();
        assert!(x.argv.contains(&"CODE_SIGNING_ALLOWED=NO".to_string()));
        assert!(x.argv.contains(&"platform=macOS".to_string()));
        for (op, args) in [
            ("shell", json!({})),
            ("swift_test", json!({ "filter": "x; rm -rf /" })),
            ("swift_test", json!({ "extra": "--foo" })),
            ("swift_build", json!({ "configuration": "custom" })),
            ("swift_build", json!({ "product": "$(id)" })),
            (
                "xcodebuild_build",
                json!({ "project": "../x.xcodeproj", "scheme": "A" }),
            ),
            (
                "xcodebuild_build",
                json!({ "project": "/abs/x.xcodeproj", "scheme": "A" }),
            ),
            (
                "xcodebuild_build",
                json!({ "project": "a.xcodeproj", "workspace": "b.xcworkspace", "scheme": "A" }),
            ),
            ("xcodebuild_build", json!({ "project": "a.xcodeproj" })),
            ("bun_test", json!([])),
        ] {
            assert!(plan(op, &args, src, out).is_err(), "{op} {args}");
        }
    }

    #[test]
    fn parses_test_runners_and_diagnostics() {
        assert_eq!(
            parse_tests(
                "Test Suite 'All tests' failed.\n\t Executed 5 tests, with 2 failures (0 unexpected)"
            ),
            TestSummary {
                passed: Some(3),
                failed: Some(2)
            }
        );
        assert_eq!(
            parse_tests("Executed 1 test, with 0 failures"),
            TestSummary {
                passed: Some(1),
                failed: Some(0)
            }
        );
        assert_eq!(
            parse_tests("✔ Test run with 4 tests in 2 suites passed after 0.01 seconds."),
            TestSummary {
                passed: Some(4),
                failed: Some(0)
            }
        );
        assert_eq!(
            parse_tests(" 3 pass\n 1 fail\n"),
            TestSummary {
                passed: Some(3),
                failed: Some(1)
            }
        );
        let d = parse_diagnostics(
            "/w/src/Sources/M/M.swift:12:5: error: cannot find 'x' in scope\nnoise\n/w/src/a.c:1:2: warning: unused",
            Path::new("/w/src"),
        );
        assert_eq!(d.len(), 2);
        assert_eq!(
            (d[0].file.as_str(), d[0].line, d[0].severity.as_str()),
            ("Sources/M/M.swift", 12, "error")
        );
        // Swift 6.4 output, colour codes and all (captured from a real build).
        let swift = "/w/src/Sources/Calc/Broken.swift:1:38: \x1b[1;31merror: \x1b[1;39mcannot find 'undefinedThing' in scope\x1b[0;0m\n  \x1b[0;36m|\x1b[0;0m `- \x1b[1;31merror: \x1b[1;39mcannot find 'undefinedThing' in scope\x1b[0;0m";
        let d = parse_diagnostics(swift, Path::new("/w/src"));
        assert_eq!(d.len(), 1);
        assert_eq!(
            (
                d[0].file.as_str(),
                d[0].line,
                d[0].column,
                d[0].message.as_str()
            ),
            (
                "Sources/Calc/Broken.swift",
                1,
                38,
                "cannot find 'undefinedThing' in scope"
            )
        );
    }
}
