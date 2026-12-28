#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/imorb-swarm.json")
        .canonicalize()
        .unwrap()
}

fn run(project: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", project)
        .env("OPENAI_API_KEY", "should-never-reach-orbd")
        .env("RECODE_MODEL", "existing-local-model")
        .envs(std::env::var_os("TMPDIR").map(|temp| ("TMPDIR", temp)))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn plan_is_available_with_local_model_environment_and_does_not_start_a_goal() {
    let project = tempfile::tempdir().unwrap();
    let config = example();
    let output = run(project.path(), &["imorb", "plan", config.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["steps"][0]["share_report"], true);
    assert_eq!(
        plan["steps"][2]["depends_on"],
        serde_json::json!(["code_scout", "test_scout"])
    );
    assert!(!project.path().join("host.db").exists());
}

#[test]
fn controls_use_the_bundled_orbd_next_to_recode_by_default() {
    let project = tempfile::tempdir().unwrap();
    let bin = project.path().join("bin");
    let home = project.path().join("home");
    fs::create_dir(&bin).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(home.join("host.db"), "fixture").unwrap();
    let recode = bin.join("recode");
    fs::hard_link(env!("CARGO_BIN_EXE_recode"), &recode)
        .or_else(|_| fs::copy(env!("CARGO_BIN_EXE_recode"), &recode).map(|_| ()))
        .unwrap();
    let orbd = bin.join("orbd");
    fs::write(&orbd, "#!/bin/sh\nprintf '%s\\n' '{\"state\":\"Draft\"}'\n").unwrap();
    fs::set_permissions(&orbd, fs::Permissions::from_mode(0o700)).unwrap();
    let output = Command::new(recode)
        .current_dir(project.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", project.path())
        .args(["imorb", "show", "demo", "--home", home.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["state"],
        "Draft"
    );
}

#[test]
fn controls_require_explicit_spend_and_never_retry_unknown_outcomes() {
    let project = tempfile::tempdir().unwrap();
    let home = project.path().join("imorb home");
    fs::create_dir(&home).unwrap();
    fs::write(home.join("host.db"), "fixture").unwrap();
    let binary = project.path().join("fake orbd");
    fs::write(
        &binary,
        r##"#!/bin/sh
printf '%s\n' "$5" >> calls.txt
if [ -n "${OPENAI_API_KEY:-}" ]; then echo 'credential was forwarded' >&2; exit 1; fi
case "$5" in
  create)
    cp "$9" observed-plan.json || exit 2
    printf '%s' "$9" > observed-place.txt
    stat -c '%a' "$9" > observed-mode.txt 2>/dev/null || stat -f '%Lp' "$9" > observed-mode.txt || exit 3
    printf '%s\n' "$7" ;;
  show) printf '%s\n' '{"state":"Draft","content":"sk-abcdefghijklmnopqrstuvwxyz012345"}' ;;
  start) echo 'outcome unknown' >&2; exit 2 ;;
  *) exit 3 ;;
esac
"##,
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let binary = binary.to_str().unwrap();
    let home = home.to_str().unwrap();
    let config = example();
    let config = config.to_str().unwrap();

    let refused = run(
        project.path(),
        &["imorb", "start", "demo", "--orbd", binary, "--home", home],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--confirm-spend"));
    assert!(!project.path().join("calls.txt").exists());
    let injection = run(
        project.path(),
        &[
            "imorb",
            "create",
            config,
            "--goal",
            "demo;touch BAD",
            "--orbd",
            binary,
            "--home",
            home,
        ],
    );
    assert!(!injection.status.success());
    assert!(!project.path().join("calls.txt").exists());
    assert!(!project.path().join("BAD").exists());

    let created = run(
        project.path(),
        &[
            "imorb", "create", config, "--goal", "demo", "--orbd", binary, "--home", home,
        ],
    );
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    assert!(
        String::from_utf8_lossy(&created.stdout).contains("This command did not start an agent")
    );
    let observed: serde_json::Value =
        serde_json::from_slice(&fs::read(project.path().join("observed-plan.json")).unwrap())
            .unwrap();
    assert_eq!(observed["steps"][0]["share_report"], true);
    assert_eq!(
        fs::read_to_string(project.path().join("observed-mode.txt"))
            .unwrap()
            .trim(),
        "600"
    );
    // The commands of an agent can change what is among the temporary files.
    let place = fs::read_to_string(project.path().join("observed-place.txt")).unwrap();
    let place = Path::new(&place);
    assert!(place.starts_with(project.path()), "{place:?}");
    assert!(!place.exists(), "{place:?}");

    let shown = run(
        project.path(),
        &["imorb", "show", "demo", "--orbd", binary, "--home", home],
    );
    assert!(
        shown.status.success(),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    assert!(
        !String::from_utf8_lossy(&shown.stdout).contains("sk-abcdefghijklmnopqrstuvwxyz012345")
    );
    assert!(String::from_utf8_lossy(&shown.stdout).contains("REDACTED"));

    let started = run(
        project.path(),
        &[
            "imorb",
            "start",
            "demo",
            "--confirm-spend",
            "--orbd",
            binary,
            "--home",
            home,
        ],
    );
    assert!(!started.status.success());
    assert!(String::from_utf8_lossy(&started.stderr).contains("inspect the same goal"));
    assert_eq!(
        fs::read_to_string(project.path().join("calls.txt"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["create", "show", "start"]
    );
}
