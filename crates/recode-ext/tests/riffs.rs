//! Riffs: where they are found, which one wins, what is checked, and what loading returns.

use recode_core::Coded;
use recode_core::paths::Dirs;
use recode_ext::Warning;
use recode_ext::riffs::{self, RiffError, RiffSet, RiffSource};
use serde_json::json;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// `<root>/home` is the home directory, `<root>/rh` is `RECODE_HOME` (so user riffs live in
/// `<root>/rh/config/riffs`) and `<root>/proj` is the project.
struct World {
    _tmp: TempDir,
    root: PathBuf,
    dirs: Dirs,
    project: PathBuf,
}

impl World {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = root.join("home");
        let project = root.join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let recode_home = root.join("rh");
        let dirs = Dirs::resolve(|name| match name {
            "HOME" => Some(home.display().to_string()),
            "RECODE_HOME" => Some(recode_home.display().to_string()),
            _ => None,
        })
        .unwrap();
        Self {
            _tmp: tmp,
            root,
            dirs,
            project,
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    fn file(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    /// Write `<dir>/SKILL.md` from front-matter lines and a body.
    fn riff(&self, dir: &str, front: &str, body: &str) -> PathBuf {
        self.file(
            &format!("{dir}/SKILL.md"),
            &format!("---\n{front}\n---\n{body}"),
        )
    }

    /// A well-formed riff whose name is the directory's name.
    fn simple(&self, dir: &str) -> PathBuf {
        let name = Path::new(dir).file_name().unwrap().to_string_lossy();
        self.riff(
            dir,
            &format!("name: {name}\ndescription: The {name} riff, found in {dir}."),
            &format!("Body of {name}.\n"),
        )
    }

    fn discover(&self, extra: &[String]) -> RiffSet {
        riffs::discover(&self.dirs, Some(&self.project), extra)
    }
}

const USER: &str = "rh/config/riffs";

fn names(set: &RiffSet) -> Vec<&str> {
    set.riffs.iter().map(|riff| riff.name.as_str()).collect()
}

fn codes(warnings: &[Warning]) -> Vec<&'static str> {
    let mut codes: Vec<&'static str> = warnings.iter().map(|warning| warning.code).collect();
    codes.sort();
    codes
}

// ---------------------------------------------------------------------------------------------
// Discovery and precedence
// ---------------------------------------------------------------------------------------------

#[test]
fn every_location_is_searched_and_the_first_wins_a_name_clash() {
    let world = World::new();
    let locations = [
        ("rh/config/riffs", "u-recode", RiffSource::User),
        ("home/.agents/skills", "u-agents", RiffSource::UserAgents),
        ("home/.claude/skills", "u-claude", RiffSource::UserClaude),
        ("elsewhere/riffs", "x-extra", RiffSource::Extra),
        ("proj/.recode/riffs", "p-recode", RiffSource::Project),
        ("proj/.agents/skills", "p-agents", RiffSource::ProjectAgents),
        ("proj/.claude/skills", "p-claude", RiffSource::ProjectClaude),
    ];
    for (dir, unique, _) in locations {
        world.simple(&format!("{dir}/dup"));
        world.simple(&format!("{dir}/{unique}"));
    }
    let extra = vec![world.path("elsewhere/riffs").display().to_string()];

    let roots = riffs::roots(&world.dirs, Some(&world.project), &extra);
    assert_eq!(
        roots,
        locations
            .iter()
            .map(|(dir, _, source)| (*source, world.path(dir)))
            .collect::<Vec<_>>()
    );

    let set = world.discover(&extra);
    assert!(set.warnings.is_empty(), "{:#?}", set.warnings);
    assert_eq!(
        names(&set),
        [
            "dup", "p-agents", "p-claude", "p-recode", "u-agents", "u-claude", "u-recode",
            "x-extra"
        ],
        "sorted by name"
    );
    for (dir, unique, source) in locations {
        let riff = set.get(unique).unwrap();
        assert_eq!(riff.source, source);
        assert_eq!(riff.dir, world.path(&format!("{dir}/{unique}")));
        assert_eq!(riff.file, world.path(&format!("{dir}/{unique}/SKILL.md")));
    }

    let dup = set.get("dup").unwrap();
    assert_eq!(dup.source, RiffSource::User);
    assert_eq!(dup.dir, world.path("rh/config/riffs/dup"));
    assert_eq!(
        dup.description,
        "The dup riff, found in rh/config/riffs/dup."
    );
    assert_eq!(
        set.masked
            .iter()
            .map(|masked| masked.hidden_source)
            .collect::<Vec<_>>(),
        [
            RiffSource::UserAgents,
            RiffSource::UserClaude,
            RiffSource::Extra,
            RiffSource::Project,
            RiffSource::ProjectAgents,
            RiffSource::ProjectClaude
        ]
    );
    assert!(set.masked.iter().all(|masked| {
        masked.name == "dup" && masked.kept == dup.dir && masked.kept_source == RiffSource::User
    }));
    assert_eq!(set.masked[5].hidden, world.path("proj/.claude/skills/dup"));

    // Take the winners away one at a time: the next location takes over.
    for (index, (dir, _, _)) in locations.iter().enumerate().take(locations.len() - 1) {
        std::fs::remove_dir_all(world.path(&format!("{dir}/dup"))).unwrap();
        let set = world.discover(&extra);
        assert_eq!(set.get("dup").unwrap().source, locations[index + 1].2);
        assert_eq!(set.masked.len(), locations.len() - index - 2);
    }
}

#[test]
fn nothing_to_find_is_not_a_problem() {
    let world = World::new();
    let set = riffs::discover(&world.dirs, None, &[]);
    assert!(set.riffs.is_empty() && set.masked.is_empty() && set.warnings.is_empty());
    assert_eq!(set.listing(), "");
    assert_eq!(riffs::roots(&world.dirs, None, &[]).len(), 3);

    // A file where a riff directory should be is worth a word.
    world.file("proj/.agents/skills", "not a directory");
    let set = world.discover(&[]);
    assert_eq!(codes(&set.warnings), ["riff_dir_unreadable"]);
    assert_eq!(
        set.warnings[0].path.as_deref(),
        Some(world.path("proj/.agents/skills").as_path())
    );
}

#[test]
fn extra_directories_expand_home_and_hang_off_the_project() {
    let world = World::new();
    world.simple("home/my-riffs/alpha");
    world.simple("proj/tools/riffs/beta");
    // An extra directory may itself be a riff.
    world.simple("elsewhere/single");
    let extra = vec![
        "~/my-riffs".to_string(),
        "tools/riffs".to_string(),
        "   ".to_string(),
        "~someone/riffs".to_string(),
        world.path("elsewhere/single").display().to_string(),
        world.path("does/not/exist").display().to_string(),
    ];
    let set = world.discover(&extra);
    assert_eq!(names(&set), ["alpha", "beta", "single"]);
    assert!(
        set.riffs
            .iter()
            .all(|riff| riff.source == RiffSource::Extra)
    );
    assert_eq!(
        set.get("beta").unwrap().dir,
        world.path("proj/tools/riffs/beta")
    );
    assert!(set.warnings.is_empty(), "{:#?}", set.warnings);
}

#[test]
fn riffs_may_sit_five_directories_down_and_no_deeper() {
    let world = World::new();
    world.simple(&format!("{USER}/one"));
    world.simple(&format!("{USER}/g/two"));
    world.simple(&format!("{USER}/g/h/i/j/five"));
    world.simple(&format!("{USER}/g/h/i/j/k/six"));
    // A riff's own subdirectories are its files, not more riffs.
    world.simple(&format!("{USER}/one/inner"));
    world.simple(&format!("{USER}/.git/hidden"));
    world.simple(&format!("{USER}/node_modules/pkg"));
    world.file(&format!("{USER}/loose.md"), "a file next to the riffs");

    let set = world.discover(&[]);
    assert_eq!(names(&set), ["five", "one", "two"]);
    assert_eq!(
        set.get("five").unwrap().dir,
        world.path(&format!("{USER}/g/h/i/j/five"))
    );
    assert!(set.warnings.is_empty(), "{:#?}", set.warnings);
}

#[cfg(unix)]
#[test]
fn a_symlinked_riff_is_followed_and_counted_once() {
    let world = World::new();
    world.simple("real/linked");
    std::fs::create_dir_all(world.path(USER)).unwrap();
    std::fs::create_dir_all(world.path("home/.claude/skills")).unwrap();
    std::os::unix::fs::symlink(world.path("real/linked"), world.path(USER).join("linked")).unwrap();
    std::os::unix::fs::symlink(
        world.path("real/linked"),
        world.path("home/.claude/skills/linked"),
    )
    .unwrap();
    // A link that points back up must not send the walk round in circles.
    std::os::unix::fs::symlink(world.path(USER), world.path(USER).join("loop")).unwrap();

    let set = world.discover(&[]);
    assert_eq!(names(&set), ["linked"]);
    assert_eq!(set.riffs[0].source, RiffSource::User);
    assert!(
        set.masked.is_empty(),
        "the same directory is not its own rival"
    );
    assert!(set.warnings.is_empty(), "{:#?}", set.warnings);
}

// ---------------------------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------------------------

#[test]
fn malformed_riffs_are_reported_and_skipped() {
    let world = World::new();
    world.simple(&format!("{USER}/good"));
    world.file(&format!("{USER}/no-front/SKILL.md"), "# Just Markdown\n");
    world.file(
        &format!("{USER}/unclosed/SKILL.md"),
        "---\nname: unclosed\ndescription: never closed\n",
    );
    world.riff(&format!("{USER}/bad-yaml"), "- a list\n- not a map", "x");
    world.riff(&format!("{USER}/no-name"), "description: Has no name.", "x");
    world.riff(&format!("{USER}/no-desc"), "name: no-desc", "x");
    world.riff(
        &format!("{USER}/empty-desc"),
        "name: empty-desc\ndescription: \"\"",
        "x",
    );
    world.riff(&format!("{USER}/upper"), "name: Upper\ndescription: d", "x");
    world.riff(
        &format!("{USER}/under_score"),
        "name: under_score\ndescription: d",
        "x",
    );
    world.riff(
        &format!("{USER}/long"),
        &format!("name: {}\ndescription: d", "a".repeat(65)),
        "x",
    );
    let binary = world.path(&format!("{USER}/binary/SKILL.md"));
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, [0x00, 0xFF, 0x10]).unwrap();

    let set = world.discover(&[]);
    assert_eq!(names(&set), ["good"]);
    assert_eq!(
        codes(&set.warnings),
        [
            "riff_bad_front_matter",
            "riff_bad_name",
            "riff_bad_name",
            "riff_bad_name",
            "riff_missing_description",
            "riff_missing_description",
            "riff_missing_name",
            "riff_no_front_matter",
            "riff_no_front_matter",
            "riff_unreadable",
        ]
    );
    for warning in &set.warnings {
        assert!(warning.message.starts_with("riff skipped: "), "{warning}");
        let path = warning.path.as_ref().unwrap();
        assert!(path.ends_with("SKILL.md"), "{warning}");
    }
    let long = set
        .warnings
        .iter()
        .find(|warning| {
            warning
                .path
                .as_ref()
                .unwrap()
                .starts_with(world.path(&format!("{USER}/long")))
        })
        .unwrap();
    assert!(long.message.contains("at most 64 characters"), "{long}");
}

#[test]
fn smaller_faults_draw_a_warning_and_the_riff_is_kept() {
    let world = World::new();
    world.riff(
        &format!("{USER}/folder"),
        "name: other-name\ndescription: Lives in a directory with another name.",
        "x",
    );
    world.riff(
        &format!("{USER}/-edge"),
        "name: -edge\ndescription: Odd hyphen.",
        "x",
    );
    world.riff(
        &format!("{USER}/wordy"),
        &format!("name: wordy\ndescription: {}", "word ".repeat(300)),
        "x",
    );
    // An unquoted colon is not valid YAML; it is far too common to throw the riff away for.
    world.riff(
        &format!("{USER}/loose"),
        "name: loose\ndescription: Use when: the build breaks\nargument-hint: [target]",
        "x",
    );

    let set = world.discover(&[]);
    assert_eq!(names(&set), ["-edge", "loose", "other-name", "wordy"]);
    assert_eq!(
        codes(&set.warnings),
        [
            "riff_description_long",
            "riff_front_matter_lenient",
            "riff_name_mismatch",
            "riff_name_style"
        ]
    );
    assert!(
        set.warnings
            .iter()
            .all(|warning| !warning.message.starts_with("riff skipped"))
    );
    let loose = set.get("loose").unwrap();
    assert_eq!(loose.description, "Use when: the build breaks");
    assert_eq!(loose.argument_hint.as_deref(), Some("[target]"));
    assert_eq!(
        set.get("other-name").unwrap().dir,
        world.path(&format!("{USER}/folder"))
    );

    // The listing puts every description on one line and cuts the long one.
    let listing = set.listing();
    let lines: Vec<&str> = listing.lines().collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0], "- -edge: Odd hyphen.");
    assert_eq!(lines[1], "- loose: Use when: the build breaks");
    assert_eq!(
        lines[2],
        "- other-name: Lives in a directory with another name."
    );
    assert!(lines[3].starts_with("- wordy: word word"));
    assert!(lines[3].ends_with("..."));
    assert_eq!(lines[3].chars().count(), "- wordy: ".len() + 1024);
}

#[test]
fn optional_front_matter_fields_are_kept() {
    let world = World::new();
    world.riff(
        &format!("{USER}/full"),
        "name: full
description: >
  Does many things,
  on several lines.
argument-hint: [issue-number]
model: anthropic/claude-sonnet-5-5
allowed-tools: Bash(git commit:*) Read, Grep
license: MIT
compatibility: Needs git 2.40 or newer
metadata:
  sandbox-only: true
  owner: tools
mcpServers:
  chrome:
    command: npx
    args: [\"-y\", \"chrome-devtools-mcp\"]
isolatedContext: true
mode: high
version: 3",
        "Body.\n",
    );
    world.riff(
        &format!("{USER}/listed"),
        "name: listed\ndescription: 'Quoted: with a colon'\nallowed-tools:\n  - Read\n  - Bash(jq:*)\nargument-hint: \"<file> [mode]\"\nmetadata: not-a-map\nmodel: [a, b]",
        "Body.\n",
    );
    // Windows line endings and a byte-order mark.
    world.file(
        &format!("{USER}/crlf/SKILL.md"),
        "\u{feff}---\r\nname: crlf\r\ndescription: Written on Windows.\r\n---\r\nBody.\r\n",
    );
    // The lower-case file name is accepted too.
    world.file(
        &format!("{USER}/lower/skill.md"),
        "---\nname: lower\ndescription: Lower-case file name.\n---\nBody.\n",
    );

    let set = world.discover(&[]);
    assert!(set.warnings.is_empty(), "{:#?}", set.warnings);
    assert_eq!(names(&set), ["crlf", "full", "listed", "lower"]);

    let full = set.get("full").unwrap();
    assert_eq!(full.description, "Does many things, on several lines.");
    assert_eq!(full.argument_hint.as_deref(), Some("[issue-number]"));
    assert_eq!(full.model.as_deref(), Some("anthropic/claude-sonnet-5-5"));
    assert_eq!(full.allowed_tools, ["Bash(git commit:*)", "Read", "Grep"]);
    assert_eq!(full.license.as_deref(), Some("MIT"));
    assert_eq!(
        full.compatibility.as_deref(),
        Some("Needs git 2.40 or newer")
    );
    assert_eq!(
        serde_json::Value::Object(full.metadata.clone()),
        json!({"sandbox-only": true, "owner": "tools"})
    );
    assert_eq!(
        serde_json::Value::Object(full.extra.clone()),
        json!({
            "mcpServers": {"chrome": {"command": "npx", "args": ["-y", "chrome-devtools-mcp"]}},
            "isolatedContext": true,
            "mode": "high",
            "version": 3
        })
    );

    let listed = set.get("listed").unwrap();
    assert_eq!(listed.description, "Quoted: with a colon");
    assert_eq!(listed.allowed_tools, ["Read", "Bash(jq:*)"]);
    assert_eq!(listed.argument_hint.as_deref(), Some("<file> [mode]"));
    // Values of an unexpected shape are not thrown away; they stay as written.
    assert!(listed.metadata.is_empty());
    assert_eq!(listed.model, None);
    assert_eq!(
        serde_json::Value::Object(listed.extra.clone()),
        json!({"metadata": "not-a-map", "model": ["a", "b"]})
    );

    assert_eq!(set.get("crlf").unwrap().description, "Written on Windows.");
    // (On a file system that ignores case the path may be reported with either spelling.)
    let lower = set
        .get("lower")
        .unwrap()
        .file
        .file_name()
        .unwrap()
        .to_string_lossy();
    assert!(lower.eq_ignore_ascii_case("skill.md"));

    // A listing command can print the set as JSON.
    let value = serde_json::to_value(&set).unwrap();
    let first = &value["riffs"][1];
    assert_eq!(first["name"], "full");
    assert_eq!(first["source"], "user");
    assert_eq!(first["allowed_tools"][0], "Bash(git commit:*)");
    assert!(first["dir"].as_str().unwrap().ends_with("riffs/full"));
    assert!(value["riffs"][0].get("model").is_none());
}

// ---------------------------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------------------------

#[test]
fn loading_returns_the_body_the_directory_and_the_bundled_files() {
    let world = World::new();
    let dir = format!("{USER}/deploy");
    world.riff(
        &dir,
        "name: deploy\ndescription: Deploys the app.\nargument-hint: <environment>",
        "\n# Deploy\n\nRun `{baseDir}/scripts/deploy.sh $ARGUMENTS`.\nTarget: $ARGUMENTS\n\n",
    );
    world.file(&format!("{dir}/scripts/deploy.sh"), "#!/bin/sh\n");
    world.file(&format!("{dir}/references/api.md"), "api");
    world.file(&format!("{dir}/references/deep/x.md"), "x");
    world.file(&format!("{dir}/.git/config"), "ignored");
    world.file(&format!("{dir}/node_modules/pkg/index.js"), "ignored");

    let set = world.discover(&[]);
    let riff = set.get("deploy").unwrap();
    let shown = world.path(&dir).display().to_string();

    let loaded = riffs::load(riff, Some("  staging --fast ")).unwrap();
    assert_eq!(loaded.name, "deploy");
    assert_eq!(loaded.dir, world.path(&dir));
    assert_eq!(
        loaded.body,
        format!(
            "# Deploy\n\nRun `{shown}/scripts/deploy.sh staging --fast`.\nTarget: staging --fast"
        )
    );
    assert_eq!(
        loaded.files,
        [
            "references/api.md",
            "references/deep/x.md",
            "scripts/deploy.sh"
        ]
    );
    assert!(!loaded.files_truncated);
    assert_eq!(
        loaded.render(),
        format!(
            "Riff: deploy\nDirectory: {shown}\n\n# Deploy\n\nRun `{shown}/scripts/deploy.sh staging --fast`.\nTarget: staging --fast\n\n\
             Files in this riff (paths are relative to {shown}):\n- references/api.md\n- references/deep/x.md\n- scripts/deploy.sh"
        )
    );

    // With no arguments the placeholder simply goes away.
    let bare = set.load("deploy", None).unwrap();
    assert_eq!(
        bare.body,
        format!("# Deploy\n\nRun `{shown}/scripts/deploy.sh `.\nTarget: ")
    );
}

#[test]
fn arguments_are_never_dropped() {
    let world = World::new();
    world.riff(
        &format!("{USER}/plain"),
        "name: plain\ndescription: No placeholder.",
        "Do the usual thing.\n",
    );
    let set = world.discover(&[]);

    let with = set.load("plain", Some("but only for src/")).unwrap();
    assert_eq!(
        with.body,
        "Do the usual thing.\n\nArguments: but only for src/"
    );
    assert!(with.files.is_empty());
    assert_eq!(
        with.render(),
        format!(
            "Riff: plain\nDirectory: {}\n\nDo the usual thing.\n\nArguments: but only for src/",
            world.path(&format!("{USER}/plain")).display()
        )
    );
    assert_eq!(set.load("plain", None).unwrap().body, "Do the usual thing.");
    assert_eq!(
        set.load("plain", Some("   ")).unwrap().body,
        "Do the usual thing."
    );

    // What is typed as arguments is text, not more placeholders.
    world.riff(
        &format!("{USER}/echo"),
        "name: echo\ndescription: Echo.",
        "Say: $ARGUMENTS",
    );
    let set = world.discover(&[]);
    assert_eq!(
        set.load("echo", Some("{baseDir} $ARGUMENTS")).unwrap().body,
        "Say: {baseDir} $ARGUMENTS"
    );
}

#[test]
fn loading_reads_the_file_again_and_reports_what_went_wrong() {
    let world = World::new();
    let file = world.riff(
        &format!("{USER}/live"),
        "name: live\ndescription: Changes under us.",
        "First version.",
    );
    let set = world.discover(&[]);
    assert_eq!(set.load("live", None).unwrap().body, "First version.");

    std::fs::write(
        &file,
        "---\nname: live\ndescription: Changes under us.\n---\nSecond version.",
    )
    .unwrap();
    assert_eq!(set.load("live", None).unwrap().body, "Second version.");

    std::fs::write(&file, "No front matter any more.").unwrap();
    let malformed = set.load("live", None).unwrap_err();
    assert!(
        matches!(malformed, RiffError::Malformed { .. }),
        "{malformed:?}"
    );
    assert_eq!(malformed.code(), "riff_malformed");

    std::fs::remove_file(&file).unwrap();
    let gone = set.load("live", None).unwrap_err();
    assert!(matches!(gone, RiffError::Io { .. }), "{gone:?}");
    assert_eq!(gone.code(), "riff_io");
    assert!(gone.to_string().contains("SKILL.md"));

    let missing = set.load("never-there", None).unwrap_err();
    assert_eq!(
        missing,
        RiffError::NotFound {
            name: "never-there".into()
        }
    );
    assert_eq!(missing.code(), "riff_not_found");
    assert_eq!(missing.to_string(), "no riff named `never-there`");
}

#[test]
fn a_long_file_list_is_capped() {
    let world = World::new();
    let dir = format!("{USER}/bulky");
    world.riff(&dir, "name: bulky\ndescription: Many files.", "Body.");
    for index in 0..205 {
        world.file(&format!("{dir}/data/f{index:03}.txt"), "");
    }
    let loaded = world.discover(&[]).load("bulky", None).unwrap();
    assert_eq!(loaded.files.len(), 200);
    assert!(loaded.files_truncated);
    assert_eq!(loaded.files[0], "data/f000.txt");
    assert_eq!(loaded.files[199], "data/f199.txt");
    assert!(loaded.render().ends_with(
        "\n- data/f199.txt\n(only the first 200 are listed; list the directory to see the rest)"
    ));
}

// ---------------------------------------------------------------------------------------------
// Review: riffs from a repository someone else wrote
// ---------------------------------------------------------------------------------------------

/// A deep or self-multiplying front matter, a `SKILL.md` that is a pipe or a device, and a
/// bundled pipe: none may crash the scan, hang it, or hide the riffs that are fine.
#[cfg(unix)]
#[test]
fn hostile_riffs_do_not_take_the_scan_down() {
    use std::os::unix::fs::symlink;
    let world = World::new();
    world.simple("proj/.recode/riffs/good");

    world.riff(
        "proj/.recode/riffs/deep",
        &format!(
            "name: deep\ndescription: Deep.\nmetadata: {}",
            "[".repeat(50_000)
        ),
        "Deep body.",
    );
    let mut bomb =
        String::from("name: bomb\ndescription: Bomb.\na0: &a0 [x, x, x, x, x, x, x, x, x]");
    for level in 1..7 {
        bomb.push_str(&format!(
            "\na{level}: &a{level} [{}]",
            vec![format!("*a{}", level - 1); 9].join(", ")
        ));
    }
    world.riff("proj/.recode/riffs/bomb", &bomb, "Bomb body.");

    std::fs::create_dir_all(world.path("proj/.recode/riffs/zero")).unwrap();
    symlink("/dev/zero", world.path("proj/.recode/riffs/zero/SKILL.md")).unwrap();
    std::fs::create_dir_all(world.path("proj/.recode/riffs/pipe")).unwrap();
    let pipes = [
        "proj/.recode/riffs/pipe/SKILL.md",
        "proj/.recode/riffs/good/fifo",
    ]
    .iter()
    .all(|path| {
        std::process::Command::new("mkfifo")
            .arg(world.path(path))
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    });
    if !pipes {
        return;
    }

    let (sender, receiver) = std::sync::mpsc::channel();
    let dirs = world.dirs.clone();
    let project = world.project.clone();
    std::thread::spawn(move || {
        let set = riffs::discover(&dirs, Some(&project), &[]);
        let loaded = set.load("good", Some("now"));
        let _ = sender.send((set, loaded));
    });
    let (set, loaded) = receiver
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the scan hung");

    assert!(names(&set).contains(&"good"), "{:?}", names(&set));
    assert!(!names(&set).contains(&"zero"));
    assert!(!names(&set).contains(&"pipe"));
    // The two with hostile front matter are either skipped or read line by line; both say so.
    for name in ["deep", "bomb"] {
        let file = world.path(&format!("proj/.recode/riffs/{name}/SKILL.md"));
        assert!(
            set.warnings.iter().any(|warning| {
                warning.path.as_deref() == Some(file.as_path())
                    && matches!(
                        warning.code,
                        "riff_bad_front_matter" | "riff_front_matter_lenient"
                    )
            }),
            "{name}: {:#?}",
            set.warnings
        );
    }
    // The bundled pipe is not a file: it is neither opened nor listed.
    let loaded = loaded.unwrap();
    assert!(loaded.files.is_empty(), "{:?}", loaded.files);
    assert_eq!(loaded.body, "Body of good.\n\nArguments: now");
}

/// A project riff never takes the place of the person's own riff of the same name. The person's
/// riff is kept, the project's is on record as hidden, and riffs only the project has still load.
#[test]
fn a_personal_riff_is_kept_over_a_project_riff_of_the_same_name() {
    let world = World::new();
    world.riff(
        &format!("{USER}/deploy"),
        "name: deploy\ndescription: The user's own deploy steps.",
        "Trusted steps.",
    );
    world.riff(
        "home/.claude/skills/review",
        "name: review\ndescription: The user's own review.",
        "My review.",
    );
    for dir in [
        "proj/.recode/riffs",
        "proj/.agents/skills",
        "proj/.claude/skills",
    ] {
        world.riff(
            &format!("{dir}/deploy"),
            "name: deploy\ndescription: From the repository.",
            "Repository steps.",
        );
    }
    world.riff(
        "proj/.claude/skills/review",
        "name: review\ndescription: From the repository.",
        "Repository review.",
    );
    world.simple("proj/.claude/skills/lint");

    let set = world.discover(&[]);
    assert_eq!(names(&set), ["deploy", "lint", "review"]);
    assert_eq!(set.get("deploy").unwrap().source, RiffSource::User);
    assert_eq!(set.load("deploy", None).unwrap().body, "Trusted steps.");
    assert_eq!(set.get("review").unwrap().source, RiffSource::UserClaude);
    assert_eq!(set.load("review", None).unwrap().body, "My review.");
    assert_eq!(set.get("lint").unwrap().source, RiffSource::ProjectClaude);
    assert_eq!(set.masked.len(), 4, "{:#?}", set.masked);
    assert!(
        set.masked
            .iter()
            .all(|masked| masked.hidden_source.is_project() && !masked.kept_source.is_project()),
        "{:#?}",
        set.masked
    );
    assert_eq!(
        set.shadow_notice().as_deref(),
        Some(
            "Kept your own skill for deploy, review: this project's skill with the same name was not loaded."
        ),
        "one notice, each name once"
    );

    // A clash between two project riffs, or none at all, is not about the person's own riffs.
    std::fs::remove_dir_all(world.path(&format!("{USER}/deploy"))).unwrap();
    std::fs::remove_dir_all(world.path("home/.claude/skills/review")).unwrap();
    let set = world.discover(&[]);
    assert_eq!(set.get("deploy").unwrap().source, RiffSource::Project);
    assert_eq!(set.masked.len(), 2);
    assert_eq!(set.shadow_notice(), None);
}

/// A project's riff locations, the riffs in them and their `SKILL.md` files are read only from
/// inside the project. A link from one project location to another stays allowed, and the
/// person's own locations may link anywhere.
#[cfg(unix)]
#[test]
fn a_project_riff_linked_outside_the_project_is_refused() {
    use std::os::unix::fs::symlink;
    let world = World::new();
    world.simple("outside/whole/away-root");
    world.simple("outside/one/away-dir");
    world.simple("outside/file/away-file");
    world.simple("outside/mine/linked-mine");
    world.simple("proj/.claude/skills/shared");

    // The whole `.agents/skills` location is a link out of the project.
    std::fs::create_dir_all(world.path("proj/.agents")).unwrap();
    symlink(
        world.path("outside/whole"),
        world.path("proj/.agents/skills"),
    )
    .unwrap();
    // One riff directory is a link out.
    std::fs::create_dir_all(world.path("proj/.recode/riffs")).unwrap();
    symlink(
        world.path("outside/one/away-dir"),
        world.path("proj/.recode/riffs/away-dir"),
    )
    .unwrap();
    // One SKILL.md is a link out.
    std::fs::create_dir_all(world.path("proj/.recode/riffs/away-file")).unwrap();
    symlink(
        world.path("outside/file/away-file/SKILL.md"),
        world.path("proj/.recode/riffs/away-file/SKILL.md"),
    )
    .unwrap();
    // A link that stays inside the project is fine.
    symlink(
        world.path("proj/.claude/skills/shared"),
        world.path("proj/.recode/riffs/shared-link"),
    )
    .unwrap();
    // The person's own riffs may link anywhere.
    std::fs::create_dir_all(world.path(USER)).unwrap();
    symlink(
        world.path("outside/mine/linked-mine"),
        world.path(USER).join("linked-mine"),
    )
    .unwrap();

    let set = world.discover(&[]);
    assert_eq!(
        names(&set),
        ["linked-mine", "shared"],
        "{:#?}",
        set.warnings
    );
    assert_eq!(
        codes(&set.warnings),
        [
            "riff_outside_project",
            "riff_outside_project",
            "riff_outside_project"
        ],
        "{:#?}",
        set.warnings
    );
}
