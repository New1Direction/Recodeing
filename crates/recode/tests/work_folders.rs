//! The commands of an agent can change what is among the temporary files. What Recodeing writes itself, and a program
//! outside the sandbox then runs or reads, is not there: stand-ins for those programs note where they were started. Of
//! what is there, no link is followed.
#![cfg(unix)]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::Dashboard;
use serde_json::json;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Notes a folder.
const NOTE: &str = r#"note() { (cd "$1" && pwd -P) >> "$HOME/noted"; }
"#;

/// Deploys, and says whether Git takes the folder for a part of a repository.
const DEPLOY: &str = r#"note .
git rev-parse --is-inside-work-tree >> "$HOME/repository" 2> /dev/null
case "$*" in
  kv*) echo 'id = "0123456789abcdef0123456789abcdef"' ;;
  *) echo https://board.example.invalid ;;
esac
"#;

/// Puts an installer, which only notes where it is, where `-o` says.
const CURL: &str = r#"while [ $# -gt 0 ]; do
  case "$1" in -o) out=$2 ;; esac
  shift
done
cp "$HOME/installer.sh" "$out"
"#;

/// Starts and ends without a word.
const CHROME: &str = r#"for option; do
  case "$option" in --user-data-dir=*) note "${option#*=}" ;; esac
done
"#;

/// Notes where a repository is made, and does what it is asked.
const GIT: &str = r#"at=.
for word; do
  [ "$before" != -C ] || at=$word
  before=$word
done
case "$*" in *" init -q") note "$at" ;; esac
"#;

/// The programs in a folder of their own, first on the `PATH`, and the folder for temporary files.
fn stand_ins(top: &Path) -> [PathBuf; 2] {
    let folders = ["bin", "tmp"].map(|name| top.join(name));
    for folder in &folders {
        fs::create_dir(folder).unwrap();
    }
    let git = Command::new("sh").args(["-c", "command -v git"]).output();
    let git = String::from_utf8(git.unwrap().stdout).unwrap();
    let git = format!("{GIT}exec '{}' \"$@\"\n", git.trim());
    let installer = "note \"$(dirname \"$0\")\"\n";
    for (place, script) in [
        ("bin/wrangler", DEPLOY),
        ("bin/vercel", DEPLOY),
        ("bin/curl", CURL),
        ("bin/chrome", CHROME),
        ("bin/git", &git),
        ("installer.sh", installer),
    ] {
        let place = top.join(place);
        fs::write(&place, format!("#!/bin/sh\n{NOTE}{script}")).unwrap();
        fs::set_permissions(&place, fs::Permissions::from_mode(0o755)).unwrap();
    }
    folders
}

fn search(bin: &Path) -> String {
    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap())
}

async fn dashboard() -> Dashboard {
    Dashboard::with(|top, command| {
        let [bin, temp] = stand_ins(top);
        command
            .env("PATH", search(&bin))
            .env("TMPDIR", temp)
            .env("CHROME_BIN", bin.join("chrome"))
            .env("RECODE_UPDATE_TEST_INSTALLER", top.join("installer.sh"));
    })
    .await
}

/// Every folder that was noted is in Recodeing's own, and is gone again.
fn assert_noted(top: &Path, times: usize) {
    let top = top.canonicalize().unwrap();
    let noted = fs::read_to_string(top.join("noted")).unwrap_or_default();
    let project = top.join("project");
    let noted: Vec<_> = noted.lines().map(Path::new).collect();
    let noted: Vec<_> = noted.iter().filter(|place| **place != project).collect();
    assert_eq!(noted.len(), times, "{noted:?}");
    for place in noted {
        assert!(place.starts_with(top.join("state/data")), "{place:?}");
        assert!(!place.exists(), "{place:?}");
    }
    let left = fs::read_dir(top.join("tmp")).unwrap();
    let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
    let left = left.iter().map(|name| name.to_string_lossy());
    let left: Vec<_> = left.filter(|name| name.starts_with("recode-")).collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn what_is_put_online_is_not_among_the_temporary_files() {
    let dash = dashboard().await;
    let top = dash.top.path();
    fs::write(top.join("project/index.html"), "<h1>Board</h1>\n").unwrap();
    // As the home of a person who keeps their settings in one.
    let made = Command::new("git").args(["init", "-q"]).arg(top).status();
    assert!(made.unwrap().success());

    for provider in ["cloudflare_pages", "vercel"] {
        let asked = json!({"provider": provider, "slug": "board", "include_db_seed": false});
        let (status, answer) = dash.call("ship/deploy-public", asked).await;
        assert_eq!(status, 200, "{provider}: {answer}");
        assert_eq!(answer["public_url"], "https://board.example.invalid");
    }
    let database = json!({"slug": "board"});
    let (status, answer) = dash.call("ship/provision-cloud-db", database).await;
    assert_eq!(status, 200, "{answer}");

    // The database is made, and then its program.
    assert_noted(top, 4);
    let repository = fs::read_to_string(top.join("repository")).unwrap();
    assert_eq!(repository, "", "the home is not what is sent");
}

#[tokio::test]
async fn an_installer_is_not_among_the_temporary_files() {
    let dash = dashboard().await;
    let asked = json!({"version": "v9.9.9"});
    let (status, answer) = dash.call("update/apply", asked).await;
    assert_eq!(status, 200, "{answer}");
    assert_noted(dash.top.path(), 1);
}

#[test]
fn the_installer_of_the_terminal_is_not_among_the_temporary_files() {
    let top = tempfile::tempdir().unwrap();
    let [bin, temp] = stand_ins(top.path());
    let updated = Command::new(env!("CARGO_BIN_EXE_recode"))
        .arg("update")
        .current_dir(top.path())
        .env_clear()
        .env("PATH", search(&bin))
        .env("HOME", top.path())
        .env("RECODE_HOME", top.path().join("state"))
        .env("TMPDIR", temp)
        .env(
            "RECODE_UPDATE_TEST_INSTALLER",
            top.path().join("installer.sh"),
        )
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&updated.stderr);
    assert!(updated.status.success(), "{said}");
    assert_noted(top.path(), 1);
}

#[tokio::test]
async fn a_fresh_profile_is_not_among_the_temporary_files() {
    let dash = dashboard().await;
    let (status, answer) = dash.call("field/start", json!({})).await;
    // The stand-in ends at once, so it is tried twice.
    assert_eq!(status, 400, "{answer}");
    assert_noted(dash.top.path(), 2);
}

/// Git runs what the settings of a repository name, also of an empty one that it only looks with.
#[tokio::test]
async fn the_first_commit_is_not_looked_at_with_a_repository_among_the_temporary_files() {
    let dash = dashboard().await;
    let name = "[user]\n\tname = t\n\temail = t@example.invalid\n[commit]\n\tgpgsign = false\n";
    fs::write(dash.top.path().join(".gitconfig"), name).unwrap();
    let asked = json!({"commit_message": "a page", "push_remote": false, "create_pr": false});
    let (status, answer) = dash.call("ship/git-pr", asked).await;
    assert_eq!(status, 200, "{answer}");
    assert!(dash.top.path().join("project/.git").is_dir());
    assert_noted(dash.top.path(), 2);
}

#[tokio::test]
async fn a_repository_is_not_fetched_to_or_read_from_where_a_link_leads() {
    let dash = dashboard().await;
    let top = dash.top.path().canonicalize().unwrap();
    let (cache, outside) = (top.join("tmp/recode-librarian"), top.join("outside"));
    let commit = "git init -q; echo 'a needle' > a.txt; git add .; \
        git -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qm 1";
    for folder in ["source", "outside"] {
        fs::create_dir(top.join(folder)).unwrap();
        let mut made = Command::new("sh");
        let made = made.args(["-c", commit]).current_dir(top.join(folder));
        assert!(made.status().unwrap().success());
    }
    let asked = json!({"repo": format!("file://{}/source", top.display()), "query": "needle"});
    let (status, answer) = dash.call("librarian/external", asked.clone()).await;
    assert_eq!(status, 200, "{answer}");
    let clones = fs::read_dir(&cache).unwrap();
    let clones: Vec<_> = clones.map(|entry| entry.unwrap().path()).collect();
    let [clone] = &clones[..] else {
        panic!("{clones:?}")
    };

    for place in [clone, &cache] {
        fs::rename(place, top.join("moved")).unwrap();
        symlink(&outside, place).unwrap();
        let (status, answer) = dash.call("librarian/external", asked.clone()).await;
        assert_eq!(status, 500, "{place:?}: {answer}");
        let said = answer["message"].as_str().unwrap();
        assert!(said.contains("is not where it was"), "{place:?}: {said}");
        fs::remove_file(place).unwrap();
        fs::rename(top.join("moved"), place).unwrap();
    }
    assert_eq!(
        fs::read_dir(&outside).unwrap().count(),
        2,
        "nothing is put there"
    );
}

/// `vm_exec` mounts a staged project copy outside the OS sandbox. The copy, the worker's own
/// `TMPDIR`, and the runtime folder must all live under Recodeing's data directory rather than
/// `TMPDIR`, and Node compile caching must be disabled so commands in `TMPDIR` cannot tamper with it.
#[test]
fn vm_exec_stages_and_runs_outside_the_temporary_folder() {
    let has_node = Command::new("node")
        .arg("-v")
        .output()
        .is_ok_and(|out| out.status.success());
    if !has_node {
        return;
    }
    let top = tempfile::tempdir().unwrap();
    let top_real = top.path().canonicalize().unwrap();
    let (project, temp, state) = (
        top_real.join("project"),
        top_real.join("tmp"),
        top_real.join("state"),
    );
    for dir in [&project, &temp, &state] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(project.join("hello.txt"), "hi\n").unwrap();

    let driver = top_real.join("driver.mjs");
    fs::write(
        &driver,
        r#"import readline from "node:readline";
import fs from "node:fs";
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
let boot = null;
rl.on("line", (line) => {
  const req = JSON.parse(line);
  if (req.op === "boot") {
    boot = {
      mount_dir: req.mount_dir,
      runtime_dir: req.runtime_dir,
      tmpdir: process.env.TMPDIR || "",
      disable_cc: process.env.NODE_DISABLE_COMPILE_CACHE || "",
      cc: process.env.NODE_COMPILE_CACHE || "",
    };
    fs.writeFileSync(process.env.HOME + "/vm_boot.json", JSON.stringify(boot));
    process.stdout.write(JSON.stringify({ ok: true, event: "ready", boot_ms: 1 }) + "\n");
  } else if (req.op === "exec") {
    process.stdout.write(JSON.stringify({ ok: true, id: req.id, stdout: "ok\n", stderr: "", exit_code: 0, duration_ms: 1 }) + "\n");
  } else if (req.op === "stop") {
    process.stdout.write(JSON.stringify({ ok: true, id: req.id, stopped: true }) + "\n");
    process.exit(0);
  }
});
"#,
    )
    .unwrap();

    let script = top_real.join("mock.json");
    fs::write(
        &script,
        serde_json::to_string(&json!({
            "format": "recode-mock@v1",
            "steps": [
                {"tool_calls": [{"name": "vm_exec", "input": {"command": "ls /work", "preset": "minimal"}}]},
                {"text": "Done."}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args([
            "--full-auto",
            "--stream-json",
            "--mock",
            script.to_str().unwrap(),
            "-p",
            "run",
        ])
        .current_dir(&project)
        .env("HOME", &top_real)
        .env("RECODE_HOME", &state)
        .env("TMPDIR", &temp)
        .env("RECODE_SANDBOX_DRIVER", &driver)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");

    let boot: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(top_real.join("vm_boot.json")).unwrap()).unwrap();
    let work_dir = state.join("data/work");
    assert!(
        Path::new(boot["mount_dir"].as_str().unwrap()).starts_with(&work_dir),
        "mount_dir must be inside data/work: {boot}"
    );
    assert!(
        Path::new(boot["tmpdir"].as_str().unwrap()).starts_with(&work_dir),
        "worker TMPDIR must be inside data/work: {boot}"
    );
    assert_eq!(
        Path::new(boot["runtime_dir"].as_str().unwrap()),
        state.join("data/sandbox-runtime"),
        "runtime_dir must be inside data/sandbox-runtime: {boot}"
    );
    assert_eq!(boot["disable_cc"], "1");
    assert_eq!(boot["cc"], "");

    let in_tmp: Vec<String> = fs::read_dir(&temp)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !in_tmp
            .iter()
            .any(|name| name.starts_with("recode-sandbox-") || name == "node-compile-cache"),
        "nothing from the sandbox may be written to TMPDIR: {in_tmp:?}"
    );
}
