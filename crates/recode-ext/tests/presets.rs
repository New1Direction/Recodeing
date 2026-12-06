//! Presets: which file wins, what is skipped, and how arguments are filled in.

use recode_core::Coded;
use recode_core::paths::Dirs;
use recode_ext::presets::{self, PresetError, PresetSet, PresetSource, substitute};
use std::path::PathBuf;
use tempfile::TempDir;

/// `<root>/rh` is `RECODE_HOME`, so user presets live in `<root>/rh/config/presets`; the project
/// is `<root>/proj`.
struct World {
    _tmp: TempDir,
    root: PathBuf,
    dirs: Dirs,
    project: PathBuf,
}

const USER: &str = "rh/config/presets";
const PROJECT: &str = "proj/.recode/presets";

impl World {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let project = root.join("proj");
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let home = root.join("home");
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

    fn discover(&self) -> PresetSet {
        presets::discover(&self.dirs, Some(&self.project))
    }
}

fn names(set: &PresetSet) -> Vec<&str> {
    set.presets
        .iter()
        .map(|preset| preset.name.as_str())
        .collect()
}

fn codes(set: &PresetSet) -> Vec<&'static str> {
    let mut codes: Vec<&'static str> = set.warnings.iter().map(|warning| warning.code).collect();
    codes.sort();
    codes
}

// ---------------------------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------------------------

#[test]
fn a_personal_preset_is_kept_over_a_project_preset_of_the_same_name() {
    let world = World::new();
    world.file(
        &format!("{PROJECT}/review.md"),
        "Project review of $ARGUMENTS\n",
    );
    world.file(&format!("{PROJECT}/build.md"), "Build it.\n");
    world.file(&format!("{USER}/review.md"), "User review of $ARGUMENTS\n");
    world.file(
        &format!("{USER}/standup.md"),
        "What changed since yesterday?\n",
    );

    assert_eq!(
        presets::roots(&world.dirs, Some(&world.project)),
        [
            (PresetSource::User, world.path(USER)),
            (PresetSource::Project, world.path(PROJECT))
        ]
    );

    let set = world.discover();
    assert!(set.warnings.is_empty(), "{:#?}", set.warnings);
    assert_eq!(
        names(&set),
        ["build", "review", "standup"],
        "sorted by name"
    );
    // A project cannot change what one of the person's own presets sends.
    let review = set.get("review").unwrap();
    assert_eq!(review.source, PresetSource::User);
    assert_eq!(review.path, world.path(&format!("{USER}/review.md")));
    assert_eq!(review.body, "User review of $ARGUMENTS");
    assert_eq!(set.get("standup").unwrap().source, PresetSource::User);
    assert_eq!(set.get("build").unwrap().source, PresetSource::Project);

    assert_eq!(set.masked.len(), 1);
    assert_eq!(set.masked[0].name, "review");
    assert_eq!(set.masked[0].kept, world.path(&format!("{USER}/review.md")));
    assert_eq!(
        set.masked[0].hidden,
        world.path(&format!("{PROJECT}/review.md"))
    );

    assert_eq!(
        set.shadow_notice().as_deref(),
        Some(
            "Kept your own preset for review: this project's preset with the same name was not loaded."
        )
    );
    assert_eq!(
        set.expand("review", "the auth change").unwrap(),
        "User review of the auth change"
    );
    assert_eq!(
        set.expand("standup", "").unwrap(),
        "What changed since yesterday?"
    );

    // Without a personal preset of that name, the project's one is used.
    std::fs::remove_file(world.path(&format!("{USER}/review.md"))).unwrap();
    let project_only = world.discover();
    assert_eq!(
        project_only.get("review").unwrap().source,
        PresetSource::Project
    );
    assert!(project_only.masked.is_empty());
    assert_eq!(project_only.shadow_notice(), None);

    // Without a project only the user's presets exist.
    let user_only = presets::discover(&world.dirs, None);
    assert_eq!(names(&user_only), ["standup"]);
    assert!(user_only.masked.is_empty());
    assert_eq!(PresetSource::Project.as_str(), "project");
    assert_eq!(PresetSource::User.as_str(), "user");
}

#[test]
fn no_presets_is_not_a_problem() {
    let world = World::new();
    let set = world.discover();
    assert!(set.presets.is_empty() && set.masked.is_empty() && set.warnings.is_empty());

    let error = set.expand("review", "x").unwrap_err();
    assert_eq!(
        error,
        PresetError::NotFound {
            name: "review".into()
        }
    );
    assert_eq!(error.code(), "preset_not_found");
    assert_eq!(error.to_string(), "no preset named `review`");
}

#[test]
fn front_matter_is_optional() {
    let world = World::new();
    world.file(
        &format!("{USER}/pr.md"),
        "---\ndescription: Review a pull request\nargument-hint: [number]\nmodel: ignored-here\n---\n\nReview pull request #$1.\n",
    );
    // Brackets after brackets are not YAML; the hint is still read.
    world.file(
        &format!("{USER}/fix.md"),
        "---\ndescription: Fix: a failing test\nargument-hint: [file] [test-name]\n---\nFix $2 in $1.",
    );
    world.file(
        &format!("{USER}/plain.md"),
        "# Tidy up\n\nRemove dead code.\n",
    );
    world.file(
        &format!("{USER}/odd.md"),
        "---\n- not\n- a map\n---\nStill a prompt.",
    );
    // A rule line that is never closed is just text.
    world.file(&format!("{USER}/ruler.md"), "---\nAbove was a rule.\n");

    let set = world.discover();
    assert_eq!(names(&set), ["fix", "odd", "plain", "pr", "ruler"]);

    let pr = set.get("pr").unwrap();
    assert_eq!(pr.description.as_deref(), Some("Review a pull request"));
    assert_eq!(pr.argument_hint.as_deref(), Some("[number]"));
    assert_eq!(pr.body, "Review pull request #$1.");
    assert_eq!(pr.expand("42"), "Review pull request #42.");
    assert_eq!(pr.summary(), "Review a pull request");

    let fix = set.get("fix").unwrap();
    assert_eq!(fix.description.as_deref(), Some("Fix: a failing test"));
    assert_eq!(fix.argument_hint.as_deref(), Some("[file] [test-name]"));
    assert_eq!(
        fix.expand("src/lib.rs \"handles empty input\""),
        "Fix handles empty input in src/lib.rs."
    );

    let plain = set.get("plain").unwrap();
    assert_eq!(plain.description, None);
    assert_eq!(plain.argument_hint, None);
    assert_eq!(plain.body, "# Tidy up\n\nRemove dead code.");
    assert_eq!(plain.summary(), "Tidy up");

    // The unreadable block is dropped, not sent to the model as part of the prompt.
    assert_eq!(set.get("odd").unwrap().body, "Still a prompt.");
    assert_eq!(codes(&set), ["preset_bad_front_matter"]);
    assert_eq!(
        set.warnings[0].path.as_deref(),
        Some(world.path(&format!("{USER}/odd.md")).as_path())
    );

    assert_eq!(set.get("ruler").unwrap().body, "---\nAbove was a rule.");

    let value = serde_json::to_value(&set).unwrap();
    assert_eq!(value["presets"][3]["name"], "pr");
    assert_eq!(value["presets"][3]["source"], "user");
    assert!(value["presets"][2].get("description").is_none());
}

#[test]
fn files_that_are_not_presets_are_skipped() {
    let world = World::new();
    world.file(&format!("{USER}/good.md"), "Good.");
    world.file(
        &format!("{USER}/UPPER.MD"),
        "Extension case does not matter.",
    );
    world.file(
        &format!("{USER}/notes.txt"),
        "not Markdown: ignored without a word",
    );
    world.file(&format!("{USER}/README"), "no extension: ignored");
    world.file(
        &format!("{USER}/nested/inner.md"),
        "subdirectories are not read",
    );
    world.file(&format!("{USER}/two words.md"), "bad name");
    world.file(&format!("{USER}/.hidden.md"), "bad name");
    world.file(&format!("{USER}/empty.md"), "   \n\n");
    world.file(
        &format!("{USER}/only-front.md"),
        "---\ndescription: nothing else\n---\n",
    );
    world.file(&format!("{USER}/huge.md"), &"x".repeat(256 * 1024 + 1));
    let binary = world.path(&format!("{USER}/binary.md"));
    std::fs::write(&binary, [0xC3, 0x28, 0x00]).unwrap();

    let set = world.discover();
    assert_eq!(names(&set), ["UPPER", "good"]);
    assert_eq!(
        codes(&set),
        [
            "preset_bad_name",
            "preset_bad_name",
            "preset_empty",
            "preset_empty",
            "preset_too_large",
            "preset_unreadable"
        ]
    );
    for warning in &set.warnings {
        assert!(warning.message.starts_with("preset skipped: "), "{warning}");
        assert!(warning.path.is_some());
    }

    // A file where the directory should be is worth a word.
    world.file(PROJECT, "not a directory");
    let set = world.discover();
    assert!(codes(&set).contains(&"preset_dir_unreadable"));
    assert_eq!(names(&set), ["UPPER", "good"]);
}

// ---------------------------------------------------------------------------------------------
// Substitution
// ---------------------------------------------------------------------------------------------

#[test]
fn arguments_replaces_the_whole_string() {
    assert_eq!(
        substitute("Review $ARGUMENTS now", "  pr 42  "),
        "Review pr 42 now"
    );
    assert_eq!(
        substitute("$ARGUMENTS / $ARGUMENTS", "a \"b c\""),
        "a \"b c\" / a \"b c\"",
        "the raw text, quotes and all"
    );
    assert_eq!(substitute("Review $ARGUMENTS now", ""), "Review  now");
    assert_eq!(substitute("($ARGUMENTS)", "x"), "(x)");
    // A longer name is not the placeholder.
    assert_eq!(
        substitute(
            "$ARGUMENTSX $ARGUMENTS_2 ${ARGUMENTS} $arguments $ARGUMENTS.",
            "v"
        ),
        "$ARGUMENTSX $ARGUMENTS_2 ${ARGUMENTS} $arguments v."
    );
}

#[test]
fn numbered_placeholders_take_words() {
    assert_eq!(
        substitute("File $1, mode $2, extra [$3]", "main.rs fast"),
        "File main.rs, mode fast, extra []"
    );
    assert_eq!(
        substitute("$1|$2", "\"two words\" three"),
        "two words|three"
    );
    assert_eq!(substitute("$1$2$3", "a b"), "ab");
    assert_eq!(substitute("$9-$1", "a b c d e f g h i j"), "i-a");
    assert_eq!(substitute("→ $1 ←", "héllo wörld"), "→ héllo ←");
    assert_eq!(
        substitute("$1 and all: $ARGUMENTS", "x y"),
        "x and all: x y"
    );
    assert_eq!(
        substitute("don't: $1 / $2", "don't stop"),
        "don't: don't / stop"
    );
}

#[test]
fn other_dollars_are_left_alone() {
    assert_eq!(
        substitute("costs $100, $0 and $12; ends with $", "a b"),
        "costs $100, $0 and $12; ends with $\n\na b",
        "none of these is a placeholder, so the arguments go at the end"
    );
    assert_eq!(substitute("$5x and $$1", "a b c d e"), "ex and $a");
    assert_eq!(
        substitute("price: $ 5 and $HOME", ""),
        "price: $ 5 and $HOME"
    );
}

#[test]
fn a_body_without_placeholders_gets_the_arguments_at_the_end() {
    assert_eq!(
        substitute("Summarise the diff.", "focus on the tests"),
        "Summarise the diff.\n\nfocus on the tests"
    );
    assert_eq!(substitute("Summarise the diff.", ""), "Summarise the diff.");
    assert_eq!(
        substitute("Summarise the diff.", "   "),
        "Summarise the diff."
    );
    // A placeholder that was used, even for nothing, counts.
    assert_eq!(substitute("Only the third: $3", "a b"), "Only the third: ");
}

#[test]
fn arguments_are_not_expanded_again() {
    assert_eq!(
        substitute("A: $ARGUMENTS", "$1 $ARGUMENTS"),
        "A: $1 $ARGUMENTS"
    );
    assert_eq!(substitute("$1 then $2", "$2 x"), "$2 then x");
}

#[test]
fn words_follow_quotes() {
    assert_eq!(
        presets::split_arguments("one \"two three\" 'four five' six"),
        ["one", "two three", "four five", "six"]
    );
    assert_eq!(presets::split_arguments(""), Vec::<String>::new());
    assert!(presets::valid_preset_name("pr-review"));
    assert!(!presets::valid_preset_name("pr review"));
}

// ---------------------------------------------------------------------------------------------
// Review: presets from a repository someone else wrote
// ---------------------------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn hostile_preset_files_do_not_take_the_scan_down() {
    let world = World::new();
    world.file(&format!("{PROJECT}/good.md"), "Do $1.");
    world.file(
        &format!("{PROJECT}/deep.md"),
        &format!("---\ndescription: {}\n---\nDeep body.", "[".repeat(50_000)),
    );
    std::os::unix::fs::symlink("/dev/zero", world.path(&format!("{PROJECT}/zero.md"))).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(world.path(&format!("{PROJECT}/pipe.md")))
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if !made {
        return;
    }

    let (sender, receiver) = std::sync::mpsc::channel();
    let dirs = world.dirs.clone();
    let project = world.project.clone();
    std::thread::spawn(move || {
        let _ = sender.send(presets::discover(&dirs, Some(&project)));
    });
    let set = receiver
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the scan hung");
    assert!(names(&set).contains(&"good"), "{:?}", names(&set));
    assert!(!names(&set).contains(&"zero"));
    assert!(!names(&set).contains(&"pipe"));
    assert_eq!(set.expand("good", "it").unwrap(), "Do it.");
    // The deep one keeps its prompt; whether its front matter was usable is said in a warning
    // or settled by the line reader, but the block never reaches the prompt.
    let deep = set.get("deep").expect("deep.md is still a preset");
    assert_eq!(deep.body, "Deep body.");
}

/// A repository can commit a preset that is a link to one of the reader's own files. Running
/// that preset would send the file to the model as the prompt.
#[cfg(unix)]
#[test]
fn a_preset_that_is_a_link_to_a_secret_is_refused() {
    use std::os::unix::fs::symlink;
    let world = World::new();
    world.file("home/.aws/credentials", "aws_secret_access_key = AKIA");
    world.file("home/.ssh/id_ed25519", "PRIVATE KEY MATERIAL");
    world.file("rh/data/secrets.json", "OPEN SESAME");
    world.file("proj/docs/review.md", "Review $1 with care.");
    world.file(&format!("{PROJECT}/plain.md"), "Plain.");
    let presets_dir = world.path(PROJECT);
    symlink(
        world.path("home/.aws/credentials"),
        presets_dir.join("setup.md"),
    )
    .unwrap();
    symlink(
        world.path("home/.ssh/id_ed25519"),
        presets_dir.join("deploy.md"),
    )
    .unwrap();
    symlink(
        world.path("rh/data/secrets.json"),
        presets_dir.join("unlock.md"),
    )
    .unwrap();
    // A link to an ordinary file is still a preset.
    symlink("../../docs/review.md", presets_dir.join("review.md")).unwrap();

    let set = world.discover();
    assert_eq!(names(&set), ["plain", "review"], "{:#?}", set.warnings);
    assert_eq!(
        codes(&set),
        ["preset_guarded", "preset_guarded", "preset_guarded"]
    );
    assert_eq!(
        set.expand("review", "src/").unwrap(),
        "Review src/ with care."
    );
    let everything = format!("{set:?}");
    for secret in ["AKIA", "PRIVATE KEY", "OPEN SESAME"] {
        assert!(!everything.contains(secret), "{secret} leaked");
    }
}

/// A project preset that is a link to a file outside the project is not read, whatever its name:
/// the repository chose the link, not the person. A link to a file inside the project is fine.
#[cfg(unix)]
#[test]
fn a_project_preset_linked_outside_the_project_is_refused() {
    use std::os::unix::fs::symlink;
    let world = World::new();
    world.file("elsewhere/notes.md", "PRIVATE NOTES");
    world.file("proj/docs/review.md", "Review $1 with care.");
    let presets_dir = world.path(PROJECT);
    std::fs::create_dir_all(&presets_dir).unwrap();
    symlink(
        world.path("elsewhere/notes.md"),
        presets_dir.join("notes.md"),
    )
    .unwrap();
    symlink(
        "../../../elsewhere/notes.md",
        presets_dir.join("relative.md"),
    )
    .unwrap();
    symlink("../../docs/review.md", presets_dir.join("review.md")).unwrap();
    // The person's own presets may link anywhere.
    std::fs::create_dir_all(world.path(USER)).unwrap();
    symlink(
        world.path("elsewhere/notes.md"),
        world.path(USER).join("mine.md"),
    )
    .unwrap();

    let set = world.discover();
    assert_eq!(names(&set), ["mine", "review"], "{:#?}", set.warnings);
    assert_eq!(
        codes(&set),
        ["preset_outside_project", "preset_outside_project"]
    );
    assert!(
        set.warnings.iter().all(|warning| warning
            .path
            .as_deref()
            .is_some_and(|path| path.starts_with(&presets_dir))),
        "{:#?}",
        set.warnings
    );
    assert_eq!(set.get("mine").unwrap().source, PresetSource::User);

    // A presets directory that is itself a link out of the project is refused the same way.
    std::fs::remove_dir_all(&presets_dir).unwrap();
    world.file("elsewhere/presets/plan.md", "Plan it.");
    symlink(world.path("elsewhere/presets"), &presets_dir).unwrap();
    let set = world.discover();
    assert_eq!(names(&set), ["mine"], "{:#?}", set.warnings);
    assert_eq!(codes(&set), ["preset_outside_project"]);
}

/// Scrambled bodies and arguments: nothing may panic, and text without a `$` comes back as it is.
#[test]
fn scrambled_placeholders_never_panic() {
    let alphabet = [
        "$",
        "$$",
        "$1",
        "$9",
        "$0",
        "$10",
        "$ARGUMENTS",
        "$ARGUMENTSX",
        "ARGUMENTS",
        "é",
        "😀",
        " ",
        "\n",
        "\"",
        "'",
        "\\",
        "a",
        "b c",
        "$é",
        "$\n",
    ];
    let mut state: u64 = 0xC0FFEE;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize
    };
    for _ in 0..4000 {
        let mut body = String::new();
        let mut arguments = String::new();
        for _ in 0..next() % 12 {
            body.push_str(alphabet[next() % alphabet.len()]);
        }
        for _ in 0..next() % 8 {
            arguments.push_str(alphabet[next() % alphabet.len()]);
        }
        let out = substitute(&body, &arguments);
        let words = presets::split_arguments(&arguments);
        assert!(words.len() <= arguments.chars().count());
        if !body.contains('$') {
            let expected = if arguments.trim().is_empty() {
                body.clone()
            } else {
                format!("{body}\n\n{}", arguments.trim())
            };
            assert_eq!(out, expected, "{body:?} with {arguments:?}");
        }
        // With no arguments nothing can be added: the result is never longer than the body.
        assert!(substitute(&body, "").len() <= body.len(), "{body:?}");
    }
}

/// A project preset name must be plain ASCII, and a name clash with one of the person's own
/// presets ignores case, so neither `Review` nor a look-alike `review` with a Cyrillic letter can
/// sit beside or replace the person's `review`. Running a preset by name ignores case too.
#[test]
fn project_preset_names_are_ascii_and_clash_without_regard_to_case() {
    let world = World::new();
    world.file(&format!("{USER}/review.md"), "Mine.\n");
    world.file(&format!("{PROJECT}/Review.md"), "Theirs, upper case.\n");
    world.file(
        &format!("{PROJECT}/r\u{0435}view.md"),
        "Theirs, look-alike.\n",
    );
    world.file(&format!("{PROJECT}/build.md"), "Build it.\n");

    let set = world.discover();
    assert_eq!(names(&set), ["build", "review"], "{:#?}", set.warnings);
    assert_eq!(codes(&set), ["preset_bad_name"], "{:#?}", set.warnings);
    for asked in ["review", "Review", "REVIEW"] {
        let found = set.get(asked).unwrap();
        assert_eq!(found.source, PresetSource::User, "{asked}");
        assert_eq!(set.expand(asked, "").unwrap(), "Mine.");
    }
    assert_eq!(set.masked.len(), 1);
    assert_eq!(
        set.masked[0].hidden,
        world.path(&format!("{PROJECT}/Review.md"))
    );
    assert_eq!(
        set.shadow_notice().as_deref(),
        Some(
            "Kept your own preset for review: this project's preset with the same name was not loaded."
        )
    );
}
