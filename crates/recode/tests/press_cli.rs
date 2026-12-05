//! `recode press`: publishing, reading and serving from the command line.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

mod common;

fn command(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
    command
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .env("RECODE_PRESS_AUTOSTART", "0");
    command
}

fn run(home: &Path, args: &[&str]) -> Output {
    command(home).args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn publish_a_file_then_list_and_read_it() {
    let home = TempDir::new().unwrap();
    let page = home.path().join("report.html");
    fs::write(&page, "<!DOCTYPE html><p>hello from the CLI</p>\n").unwrap();
    let published = run(
        home.path(),
        &[
            "press",
            "publish",
            page.to_str().unwrap(),
            "--title",
            "Report",
        ],
    );
    assert!(published.status.success(), "{}", text(&published.stderr));
    let result: serde_json::Value = serde_json::from_slice(&published.stdout).unwrap();
    assert_eq!(result["version"], 1);
    let id = result["id"].as_str().unwrap().to_owned();

    let listed = run(home.path(), &["press", "list"]);
    assert!(listed.status.success(), "{}", text(&listed.stderr));
    assert!(
        text(&listed.stdout).contains("Report"),
        "{}",
        text(&listed.stdout)
    );
    assert!(text(&listed.stdout).contains(&id));

    let read = run(home.path(), &["press", "read", &id]);
    assert!(read.status.success(), "{}", text(&read.stderr));
    assert!(
        text(&read.stdout).contains("<p>hello from the CLI</p>"),
        "{}",
        text(&read.stdout)
    );

    let got = run(home.path(), &["press", "get", &id]);
    assert!(got.status.success(), "{}", text(&got.stderr));
    assert!(
        text(&got.stdout).contains("you (command line)"),
        "{}",
        text(&got.stdout)
    );
}

#[test]
fn publish_a_folder_keeps_its_layout() {
    let home = TempDir::new().unwrap();
    let site = home.path().join("site");
    fs::create_dir_all(site.join("css")).unwrap();
    fs::write(
        site.join("index.html"),
        "<!DOCTYPE html><link href=css/a.css>",
    )
    .unwrap();
    fs::write(site.join("css/a.css"), "p{}").unwrap();
    fs::write(site.join(".DS_Store"), "junk").unwrap();
    let published = run(
        home.path(),
        &[
            "press",
            "publish",
            site.to_str().unwrap(),
            "--title",
            "Site",
        ],
    );
    assert!(published.status.success(), "{}", text(&published.stderr));
    let result: serde_json::Value = serde_json::from_slice(&published.stdout).unwrap();
    assert_eq!(result["files"], 2);
}

#[test]
fn publish_refuses_a_folder_over_256_files_before_reading() {
    use std::os::unix::fs::PermissionsExt;
    let home = TempDir::new().unwrap();
    let site = home.path().join("site");
    fs::create_dir_all(&site).unwrap();
    fs::write(site.join("index.html"), "<!DOCTYPE html>").unwrap();
    for n in 0..299 {
        fs::write(site.join(format!("f{n}.txt")), "x").unwrap();
    }
    let locked = site.join("f7.txt");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let published = run(
        home.path(),
        &[
            "press",
            "publish",
            site.to_str().unwrap(),
            "--title",
            "Many",
        ],
    );
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!published.status.success());
    let stderr = text(&published.stderr);
    assert!(stderr.contains("300 files; the limit is 256"), "{stderr}");
    assert!(!stderr.to_lowercase().contains("permission"), "{stderr}");
}

#[test]
fn there_is_no_share_or_confirm_command() {
    let home = TempDir::new().unwrap();
    for name in ["share", "delete"] {
        let output = run(home.path(), &["press", name, "abc"]);
        assert!(!output.status.success(), "{name}");
        assert!(
            text(&output.stderr).contains("unrecognized subcommand"),
            "{}",
            text(&output.stderr)
        );
    }
}

#[test]
fn serve_then_stop() {
    let home = TempDir::new().unwrap();
    let mut serve = command(home.path())
        .args(["press", "serve"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let server_json = home.path().join("recode-home/data/pressings/server.json");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !server_json.exists() {
        assert!(Instant::now() < deadline, "the server did not start");
        assert!(
            serve.try_wait().unwrap().is_none(),
            "the server exited early"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let stopped = run(home.path(), &["press", "stop"]);
    assert!(stopped.status.success(), "{}", text(&stopped.stderr));
    assert_eq!(text(&stopped.stdout).trim(), "Stopped.");
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = serve.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the server did not stop");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success());
    let again = run(home.path(), &["press", "stop"]);
    assert_eq!(text(&again.stdout).trim(), "Pressings was not running.");
}

#[test]
fn a_recode_session_can_publish_a_pressing() {
    let home = TempDir::new().unwrap();
    let project = home.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = home.path().join("script.json");
    let page = "<!DOCTYPE html><p>from a session</p>";
    let steps = serde_json::json!({"format": "recode-mock@v1", "steps": [
        {"tool_calls": [{"name": "publish_pressing",
                         "input": {"title": "Session page", "content": page}}]},
        {"text": "Published."}
    ]});
    fs::write(&script, steps.to_string()).unwrap();
    let session = command(home.path())
        .current_dir(&project)
        .args(common::pinned_modes(&[]))
        .args([
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "-p",
            "make a page",
        ])
        .output()
        .unwrap();
    assert!(session.status.success(), "{}", text(&session.stderr));
    let listed = run(home.path(), &["press", "list"]);
    assert!(
        text(&listed.stdout).contains("Session page"),
        "{}",
        text(&listed.stdout)
    );
}
