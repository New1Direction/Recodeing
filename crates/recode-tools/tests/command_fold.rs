//! End-to-end tests for structured test & build output folding in `execute_command`.

#[cfg(unix)]
mod unix {
    use recode_core::{ToolCall, ToolOutput};
    use recode_tools::{Booth, ExecutionOptions};
    use serde_json::{Value, json};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    const SECRET: &str = "sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqr1234567890";

    fn run(root: &Path, input: Value, options: &ExecutionOptions) -> ToolOutput {
        let call = ToolCall {
            id: "command".into(),
            name: "execute_command".into(),
            input,
        };
        recode_tools::prepare(&call, root)
            .unwrap()
            .run_with(root, options)
    }

    fn write_exec(dir: &Path, name: &str, body: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn make_cargo_script(stderr_lines: &str, stdout_lines: &str, exit_code: i32) -> String {
        format!(
            "#!/bin/sh\ncat >&2 <<'__ERR__'\n{stderr_lines}__ERR__\ncat <<'__OUT__'\n{stdout_lines}__OUT__\nexit {exit_code}\n"
        )
    }

    #[test]
    fn folds_cargo_output_writes_redacted_overflow_log_and_keeps_failures() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let bin = dir.path().join("bin");
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(&root).unwrap();

        let mut err = String::new();
        for i in 1..=25 {
            err.push_str(&format!("   Compiling crate_{i:02} v1.0.0\n"));
        }
        err.push_str("    Finished `test` profile [unoptimized] target(s) in 0.8s\n");

        let mut out = String::from("running 81 tests\n");
        for i in 1..=79 {
            out.push_str(&format!("test suite::case_{i:03} ... ok\n"));
        }
        out.push_str(&format!("test suite::{SECRET} ... ok\n"));
        out.push_str(&format!(
            "test suite::broken ... FAILED\n\nfailures:\n\n---- suite::broken stdout ----\ntest fake_inside_failure ... ok\nassertion failed token={SECRET}\n\ntest result: FAILED. 80 passed; 1 failed; 0 ignored\n"
        ));
        write_exec(&bin, "cargo", &make_cargo_script(&err, &out, 1));

        let opts = ExecutionOptions {
            booth: Booth::Off,
            skip_shell_change_report: true,
            output_head_bytes: Some(2048),
            output_tail_bytes: Some(4096),
            overflow_log_dir: Some(logs),
            ..ExecutionOptions::default()
        };
        let cmd = format!("export PATH='{}':\"$PATH\" && cargo test", bin.display());
        let res = run(&root, json!({"command": cmd}), &opts);
        let text = res.text();

        assert!(res.is_error, "{text}");
        assert_eq!(res.data["output_folded_lines"], 105, "{}", res.data);
        assert!(res.data["output_folded_bytes"].as_u64().unwrap() >= 256);
        assert_eq!(res.data["output_trimmed_bytes"], 0);
        assert!(
            text.contains("... [folded 25 build progress lines; full redacted output saved to ")
        );
        assert!(text.contains("... [folded 80 passing test lines; full redacted output saved to "));
        for keep in [
            "Finished `test` profile",
            "test suite::broken ... FAILED",
            "test fake_inside_failure ... ok",
            "assertion failed",
            "test result: FAILED",
        ] {
            assert!(text.contains(keep), "missing {keep} in:\n{text}");
        }
        assert!(!text.contains(SECRET));

        let log_path = PathBuf::from(res.data["overflow_log"].as_str().unwrap());
        let saved = std::fs::read_to_string(&log_path).unwrap();
        assert!(!saved.contains(SECRET));
        assert!(saved.contains("[REDACTED"));
        assert!(saved.contains("Compiling crate_01 v1.0.0"));
        assert!(saved.contains("test suite::case_001 ... ok"));
    }

    #[test]
    fn skips_folding_when_unlimited_piped_or_unrecognized() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&root).unwrap();

        let mut out = String::from("running 80 tests\n");
        for i in 1..=80 {
            out.push_str(&format!("test suite::case_{i:03} ... ok\n"));
        }
        out.push_str("test result: ok. 80 passed; 0 failed\n");
        write_exec(&bin, "cargo", &make_cargo_script("", &out, 0));

        let unlimited = ExecutionOptions {
            booth: Booth::Off,
            skip_shell_change_report: true,
            ..ExecutionOptions::default()
        };
        let cmd = format!("export PATH='{}':\"$PATH\" && cargo test", bin.display());
        let res = run(&root, json!({"command": cmd}), &unlimited);
        assert!(!res.is_error, "{}", res.text());
        assert_eq!(res.data["output_folded_lines"], 0);
        assert_eq!(res.data["output_folded_bytes"], 0);
        assert!(res.text().contains("test suite::case_001 ... ok"));

        let limited = ExecutionOptions {
            output_head_bytes: Some(2048),
            output_tail_bytes: Some(4096),
            ..unlimited
        };
        let piped = format!(
            "export PATH='{}':\"$PATH\" && cargo test | cat",
            bin.display()
        );
        let res = run(&root, json!({"command": piped}), &limited);
        assert_eq!(res.data["output_folded_lines"], 0);
        assert_eq!(res.data["output_folded_bytes"], 0);

        let unrec = format!("'{}' test", bin.join("cargo").display());
        let raw_echo = format!("sh -c \"{unrec}\"");
        let res = run(&root, json!({"command": raw_echo}), &limited);
        assert_eq!(res.data["output_folded_lines"], 0);
        assert_eq!(res.data["output_folded_bytes"], 0);
    }

    #[test]
    fn still_trims_gigantic_failure_dump_after_folding() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let bin = dir.path().join("bin");
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(&root).unwrap();

        let mut out = String::from("running 51 tests\n");
        for i in 1..=50 {
            out.push_str(&format!("test suite::pass_{i:03} ... ok\n"));
        }
        out.push_str("test suite::huge ... FAILED\nfailures:\n---- suite::huge stdout ----\n");
        for i in 0..200 {
            out.push_str(&format!("failure_detail_line_{i:03}: {}\n", "X".repeat(50)));
        }
        out.push_str("test result: FAILED. 50 passed; 1 failed\n");
        write_exec(&bin, "cargo", &make_cargo_script("", &out, 1));

        let opts = ExecutionOptions {
            booth: Booth::Off,
            skip_shell_change_report: true,
            output_head_bytes: Some(1024),
            output_tail_bytes: Some(2048),
            overflow_log_dir: Some(logs),
            ..ExecutionOptions::default()
        };
        let cmd = format!("export PATH='{}':\"$PATH\" && cargo test", bin.display());
        let res = run(&root, json!({"command": cmd}), &opts);
        let text = res.text();

        assert!(res.is_error);
        assert_eq!(res.data["output_folded_lines"], 50);
        assert!(res.data["output_folded_bytes"].as_u64().unwrap() >= 256);
        assert!(res.data["output_trimmed_bytes"].as_u64().unwrap() > 0);
        assert!(text.contains("... [folded 50 passing test lines; full redacted output saved to "));
        assert!(text.contains("... [trimmed "));

        let log_path = PathBuf::from(res.data["overflow_log"].as_str().unwrap());
        let saved = std::fs::read_to_string(&log_path).unwrap();
        assert!(saved.contains("test suite::pass_001 ... ok"));
        assert!(saved.contains("failure_detail_line_100:"));
    }

    #[test]
    fn does_not_fold_stopped_timed_out_command() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&root).unwrap();

        let mut out = String::from("running 80 tests\n");
        for i in 1..=80 {
            out.push_str(&format!("test suite::case_{i:03} ... ok\n"));
        }
        let script = format!("#!/bin/sh\ncat <<'__OUT__'\n{out}__OUT__\nsleep 30\n");
        write_exec(&bin, "cargo", &script);

        let opts = ExecutionOptions {
            booth: Booth::Off,
            skip_shell_change_report: true,
            output_head_bytes: Some(2048),
            output_tail_bytes: Some(4096),
            ..ExecutionOptions::default()
        };
        let cmd = format!("export PATH='{}':\"$PATH\" && cargo test", bin.display());
        let res = run(&root, json!({"command": cmd, "timeout_ms": 400}), &opts);
        assert!(res.is_error);
        assert_eq!(res.data["timed_out"], true);
        assert_eq!(res.data["output_folded_lines"], 0);
        assert_eq!(res.data["output_folded_bytes"], 0);
        assert!(!res.text().contains("... [folded "));
    }
}
