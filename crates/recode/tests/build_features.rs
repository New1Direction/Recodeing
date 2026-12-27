//! What a build of `recode` says about the parts it was built without. These run in every build: the
//! full one by default, and a smaller one with, for example,
//! `cargo test -p recode --no-default-features --test build_features`.

use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Output};

/// Each part a build can leave out: its name, whether this build has it, and a few ways to ask for it.
const PARTS: [(&str, bool, &[&[&str]]); 6] = [
    (
        "acp",
        cfg!(feature = "acp"),
        &[
            &["acp"],
            &["acp", "--provider", "openai"],
            &["acp", "--help"],
        ],
    ),
    (
        "dashboard",
        cfg!(feature = "dashboard"),
        &[
            &["dashboard"],
            &["dashboard", "--port", "1", "--demo"],
            &["desktop", "--browser-window"],
            &["open"],
        ],
    ),
    (
        "cloud",
        cfg!(feature = "cloud"),
        &[&["cloud", "status", "--json"], &["cloud", "serve"]],
    ),
    // The dashboard answers for these: see the test of the labs features.
    ("labs", cfg!(feature = "labs"), &[]),
    // The model asks for these, not a person: see the test of a chart.
    ("riff-tools", cfg!(feature = "riff-tools"), &[]),
    (
        "vm-room",
        cfg!(feature = "vm-room"),
        &[
            &[
                "--swarm-vm",
                "room.json",
                "--swarm",
                "--swarm-check",
                "true",
                "-x",
                "go",
            ],
            &["--eval-vm", "room.json", "--eval"],
        ],
    ),
];

fn recode(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(args)
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .output()
        .unwrap()
}

fn capabilities() -> Value {
    let home = tempfile::tempdir().unwrap();
    let output = recode(home.path(), &["capabilities"]);
    assert!(output.status.success());
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn capabilities_list_the_parts_this_build_has_and_lacks() {
    let build = &capabilities()["build"];
    assert_eq!(build["format"], "recode-build@v1");
    let named = |has: bool| -> Vec<&str> {
        let parts = PARTS.iter().filter(|part| part.1 == has);
        parts.map(|part| part.0).collect()
    };
    assert_eq!(build["features"], json!(named(true)));
    let missing = build["missing"].as_array().unwrap();
    let missing: Vec<&str> = missing
        .iter()
        .map(|part| part["feature"].as_str().unwrap())
        .collect();
    assert_eq!(missing, named(false));
    let name = match PARTS.map(|part| part.1) {
        [false, false, false, false, false, false] => "minimal",
        [true, true, false, false, true, false] => "standard",
        [false, true, false, true, false, false] => "labs",
        [true, true, true, true, true, true] => "full",
        _ => "custom",
    };
    assert_eq!(build["name"], name, "{build}");
}

#[test]
fn a_missing_part_is_marked_unavailable_where_it_is_described() {
    let report = capabilities();
    let dashboard = &report["dashboard"];
    if cfg!(feature = "dashboard") {
        assert_eq!(dashboard["command"], "recode dashboard");
        assert_eq!(dashboard.get("available"), None);
    } else {
        let expected =
            json!({"available": false, "code": "feature_not_built", "feature": "dashboard"});
        assert_eq!(dashboard, &expected);
    }
}

// `recode setup` offered `recode dashboard --demo`, and a missing sign-in sent people to the dashboard,
// in builds without it.
#[test]
fn advice_names_only_parts_that_this_build_has() {
    let ask = |provider| {
        [
            "--provider",
            provider,
            "--model",
            "m",
            "--no-save",
            "-x",
            "hi",
        ]
    };
    for (args, names_the_dashboard) in [
        (&["setup", "--check"][..], true),
        (&ask("chatgpt")[..], true),
        (&ask("openai")[..], true),
        (&ask("deepseek")[..], true),
        (&ask("openrouter")[..], true),
        // Its advice is `recode setup`, which every build has.
        (&ask("gemini")[..], false),
        (
            &["--provider", "chatgpt", "--no-save", "-x", "hi"][..],
            true,
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        let output = recode(home.path(), args);
        let said =
            String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
        let expected = names_the_dashboard && cfg!(feature = "dashboard");
        let named = [
            "recode dashboard",
            "recode open",
            "Dashboard ->",
            "Models panel",
        ];
        let named = named.iter().any(|part| said.contains(part));
        assert_eq!(named, expected, "{args:?}: {said}");
        assert!(!said.is_empty(), "{args:?}");
    }
}

#[test]
fn asking_for_a_missing_part_names_it_and_changes_nothing() {
    for (name, _, asks) in PARTS.iter().filter(|part| !part.1) {
        for args in *asks {
            let home = tempfile::tempdir().unwrap();
            let output = recode(home.path(), args);
            let error = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(2), "{args:?}: {error}");
            assert!(error.contains("(feature_not_built)"), "{args:?}: {error}");
            let how = format!("--features {name}");
            assert!(error.contains(&how), "{args:?}: {error}");
            assert!(error.contains(&format!("`recode {}`", args[0])), "{error}");
            assert!(output.stdout.is_empty(), "{args:?}");
            let left = std::fs::read_dir(home.path()).unwrap().count();
            assert_eq!(left, 0, "{args:?} wrote nothing");
        }
    }
}

#[test]
fn the_doctor_names_the_commands_this_build_lacks() {
    let home = tempfile::tempdir().unwrap();
    let output = recode(home.path(), &["--doctor"]);
    assert!(output.status.success());
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    let build = said.lines().find(|line| line.starts_with("Build: "));
    let build = build.unwrap_or_else(|| panic!("no build in:\n{said}"));
    for (name, built, asks) in PARTS {
        let lacks = match asks.first() {
            Some(ask) => format!("`recode {}`", ask[0]),
            None if name == "labs" => "the labs features".to_owned(),
            None => "`make_chart`".to_owned(),
        };
        assert_eq!(build.contains(&lacks), !built, "{name}: {build}");
    }
}

/// `RECODE_LABS=1` asks for them for one run. In a build with them the dashboard would start, so only the others are
/// asked.
#[cfg(all(feature = "dashboard", not(feature = "labs")))]
#[test]
fn a_dashboard_does_not_start_with_labs_on_where_there_are_none() {
    for args in [
        &["dashboard", "--demo"][..],
        &["desktop", "--browser-window"],
    ] {
        let home = tempfile::tempdir().unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(args)
            .current_dir(home.path())
            .env_clear()
            .env("HOME", home.path())
            .env("RECODE_HOME", home.path().join("recode-home"))
            .env("RECODE_LABS", "1")
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {error}");
        assert!(error.contains("(feature_not_built)"), "{args:?}: {error}");
        assert!(error.contains("--features labs"), "{args:?}: {error}");
    }
}

/// A riff that names a tool, and then a call of it, in the real program.
#[test]
fn a_tool_of_a_riff_does_its_work_or_says_that_this_build_lacks_it() {
    let home = tempfile::tempdir().unwrap();
    let chart = json!({"out": "chart.svg", "spec": {"kind": "bar", "title": "T", "categories": ["x", "y"],
        "series": [{"name": "s", "values": [1, 2]}]}});
    let steps = json!([
        {"tool_calls": [{"name": "load_riff", "input": {"name": "visualize", "sections": ["charts"]}}]},
        {"tool_calls": [{"name": "use_riff_tool", "input": {"tool": "make_chart", "input": chart}}]},
        {"text": "Finished."}
    ]);
    let script = home.path().join("script.json");
    let steps = json!({"format": "recode-mock@v1", "steps": steps});
    std::fs::write(&script, steps.to_string()).unwrap();
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args([
            "--no-save",
            "--stream-json",
            "--gate",
            "workspace",
            "--mock",
        ])
        .arg(&script)
        .args(["-x", "go"])
        .current_dir(&project)
        .env_clear()
        .env("HOME", home.path())
        .env("TMPDIR", home.path())
        .env("RECODE_HOME", home.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}\n{said}");
    let is_built = cfg!(feature = "riff-tools");
    assert_eq!(project.join("chart.svg").exists(), is_built, "{said}");
    // Once where the riff names the tool, and once as the answer to the call.
    let answers = said.matches("`make_chart` is not in this build of recode (feature_not_built)");
    assert_eq!(answers.count() >= 2, !is_built, "{said}");
}

#[test]
fn help_lists_every_command_in_every_build() {
    let home = tempfile::tempdir().unwrap();
    let help = recode(home.path(), &["--help"]);
    let help = String::from_utf8_lossy(&help.stdout).into_owned();
    for command in ["dashboard", "desktop", "cloud", "acp"] {
        let line = format!("  {command} ");
        assert!(help.contains(&line), "{command} is not in:\n{help}");
    }
}

/// The database is one that no build can read, so that the full build is held to the same rule.
#[test]
fn bots_that_cannot_be_read_are_unknown_and_not_zero() {
    let home = tempfile::tempdir().unwrap();
    let read = || {
        let output = recode(home.path(), &["status", "--json"]);
        assert!(output.status.success());
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["active_bots"].clone()
    };
    assert_eq!(read(), json!(0), "there is no bots database yet");
    let bots = home.path().join("recode-home/data/bots");
    std::fs::create_dir_all(&bots).unwrap();
    std::fs::write(bots.join("bots.db"), "not a database").unwrap();
    assert_eq!(read(), Value::Null);
}
