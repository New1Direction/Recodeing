//! Tests for the sandbox module.

use super::*;
use std::fs;
use tempfile::TempDir;

/// One staged-workspace test at a time. `cleanup_all_staged_workspaces` removes every staged
/// folder in the process, so run beside another test it deletes the folder that test just made.
static STAGING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn staging() -> std::sync::MutexGuard<'static, ()> {
    STAGING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn parses_node_major_versions() {
    assert_eq!(parse_node_major("v26.10.0\n"), Some(26));
    assert_eq!(parse_node_major("v22.22.3"), Some(22));
    assert_eq!(parse_node_major("bad"), None);
}

#[test]
fn staged_workspace_copy_skips_sensitive_files_and_symlinks() {
    let _staging = staging();
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    fs::write(root.join("app.py"), "print('ok')\n").unwrap();
    fs::write(root.join(".env"), "SECRET=supersecret\n").unwrap();
    fs::create_dir_all(root.join(".ssh")).unwrap();
    fs::write(root.join(".ssh/id_rsa"), "PRIVATE").unwrap();
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join(".git/config"), "[core]").unwrap();

    let (staged, count) = stage_safe_workspace_copy(root).unwrap();
    assert_eq!(count, 1);
    assert!(staged.path().join("app.py").exists());
    assert_eq!(
        fs::read_to_string(staged.path().join("app.py")).unwrap(),
        "print('ok')\n"
    );
    // Modifying staged copy must not affect host original (APFS CoW isolation).
    fs::write(staged.path().join("app.py"), "print('changed')\n").unwrap();
    assert_eq!(
        fs::read_to_string(root.join("app.py")).unwrap(),
        "print('ok')\n"
    );
    assert!(!staged.path().join(".env").exists());
    assert!(!staged.path().join(".ssh/id_rsa").exists());
    assert!(!staged.path().join(".git/config").exists());
}

#[test]
fn mock_driver_boots_execs_and_stops_cleanly() {
    if resolve_any_node().is_none() {
        return;
    }
    let tmp = TempDir::new().unwrap();
    let proj = tmp.path().join("project");
    fs::create_dir_all(&proj).unwrap();
    fs::write(proj.join("hello.txt"), "hi\n").unwrap();
    fs::write(proj.join(".env"), "SECRET=bad\n").unwrap();
    let driver = tmp.path().join("mock_driver.mjs");
    fs::write(
            &driver,
            r#"import readline from "node:readline";
import fs from "node:fs";
let mountDir = null;
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  const req = JSON.parse(line);
  if (req.op === "boot") {
    mountDir = req.mount_dir;
    process.stdout.write(JSON.stringify({ ok: true, event: "ready", boot_ms: 4 }) + "\n");
  } else if (req.op === "exec") {
    const files = mountDir ? fs.readdirSync(mountDir).sort().join(",") : "";
    process.stdout.write(JSON.stringify({ ok: true, id: req.id, stdout: `cmd=${req.command} files=${files}`, stderr: "", exit_code: 0, duration_ms: 2 }) + "\n");
  } else if (req.op === "stop") {
    process.stdout.write(JSON.stringify({ ok: true, id: req.id, stopped: true }) + "\n");
    process.exit(0);
  }
});
"#,
        )
        .unwrap();

    let preset = SandboxPreset::builtin_default();
    let handle = SandboxHandle::start_with_script(&proj, &preset, Some(&driver)).unwrap();
    assert_eq!(handle.info().staged_files, 1);
    let out = handle.exec("ls -la", None, 5000).unwrap();
    assert_eq!(out.exit_code, 0);
    assert!(out.stdout.contains("files=hello.txt"));
    assert!(!out.stdout.contains(".env"));
    handle.stop();
    assert!(!handle.info().running);
}

/// Stopping it, and looking whether it runs, do not wait for a command that takes minutes.
#[test]
fn a_sandbox_can_be_stopped_while_a_command_runs() {
    if resolve_any_node().is_none() {
        return;
    }
    let _staging = staging();
    let tmp = TempDir::new().unwrap();
    let driver = tmp.path().join("busy_driver.mjs");
    let begun = tmp.path().join("begun");
    let script = r#"import readline from "node:readline";
import fs from "node:fs";
const rl = readline.createInterface({ input: process.stdin });
rl.on("line", (line) => {
  const req = JSON.parse(line);
  if (req.op === "boot") process.stdout.write(JSON.stringify({ ok: true, event: "ready", boot_ms: 4 }) + "\n");
  if (req.op !== "exec") return;
  fs.writeFileSync(req.command, "");
  setTimeout(() => process.stdout.write(JSON.stringify({ ok: true, exit_code: 0 }) + "\n"), 10_000);
});
"#;
    fs::write(&driver, script).unwrap();
    let preset = SandboxPreset::builtin_default();
    let handle = SandboxHandle::start_with_script(tmp.path(), &preset, Some(&driver)).unwrap();
    std::thread::scope(|scope| {
        let run = scope.spawn(|| handle.exec(begun.to_str().unwrap(), None, 60_000));
        while !begun.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let from = Instant::now();
        assert!(handle.info().running);
        handle.stop();
        assert!(!handle.info().running);
        assert!(from.elapsed() < Duration::from_secs(5));
        assert!(run.join().unwrap().unwrap_err().contains("stopped"));
    });
}

#[test]
fn staged_workspace_teardown_and_registry_cleanup_leave_no_temp_dirs() {
    let _staging = staging();
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    fs::write(root.join("keep.txt"), "hello").unwrap();
    let link_path = root.join("symlink.txt");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("keep.txt"), &link_path).unwrap();

    let staged = stage_workspace(root).unwrap();
    let staged_path = staged.path().to_path_buf();
    assert!(staged_path.exists());
    assert!(staged_path.join("keep.txt").exists());
    #[cfg(unix)]
    assert!(!staged_path.join("symlink.txt").exists());

    #[cfg(target_os = "macos")]
    assert_eq!(staged.backend(), StagingBackend::Reflink);

    // Verify host isolation and RAII Drop cleanup.
    fs::write(staged_path.join("keep.txt"), "mutated-in-stage").unwrap();
    assert_eq!(fs::read_to_string(root.join("keep.txt")).unwrap(), "hello");
    drop(staged);
    assert!(
        !staged_path.exists(),
        "staged tempdir must be removed on drop"
    );

    // Verify global registry cleanup also tears down any remaining registered workspaces.
    let staged2 = stage_workspace(root).unwrap();
    let path2 = staged2.path().to_path_buf();
    cleanup_all_staged_workspaces();
    assert!(
        !path2.exists(),
        "cleanup_all_staged_workspaces must remove tempdirs"
    );
    drop(staged2);
}

#[test]
#[cfg(not(target_os = "linux"))]
fn non_linux_overlay_and_reflink_primitives_fail_cleanly_as_unsupported() {
    let tmp = TempDir::new().unwrap();
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    fs::write(&a, "x").unwrap();
    let err = recode_ffi::reflink_file(&a, &b).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
    let merr = recode_ffi::mount_overlayfs(tmp.path(), tmp.path(), tmp.path(), &b).unwrap_err();
    assert_eq!(merr.kind(), std::io::ErrorKind::Unsupported);
    let uerr = recode_ffi::unmount_overlayfs(&b).unwrap_err();
    assert_eq!(uerr.kind(), std::io::ErrorKind::Unsupported);
}

#[test]
fn worker_js_handles_stdin_close_and_signals() {
    assert!(WORKER_JS.contains(r#"rl.on("close""#));
    assert!(WORKER_JS.contains(r#"process.stdin.on("end""#));
    assert!(WORKER_JS.contains("SIGTERM"));
    assert!(WORKER_JS.contains("SIGINT"));
}

#[test]
#[cfg(unix)]
fn dropping_worker_process_terminates_child() {
    let child = Command::new("/bin/sh")
        .args(["-c", "sleep 30"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let worker = WorkerProcess::of(child).unwrap();
    drop(worker);

    let alive = Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(
        !alive,
        "worker child pid {pid} should be terminated on Drop"
    );
}
