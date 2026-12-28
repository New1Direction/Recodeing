//! The riff book: which riff a name means, what a riff brings with it, and which riffs fit a
//! request.

use recode_core::paths::Dirs;
use recode_ext::builtin_riffs::BUILTIN_RIFFS;
use recode_ext::riff_book::{Fit, PartName, Reach, RiffBook, typed_only};
use recode_ext::riffs::RiffSource;
use std::path::PathBuf;
use tempfile::TempDir;

struct World {
    _tmp: TempDir,
    root: PathBuf,
    dirs: Dirs,
}

impl World {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for dir in ["home", "proj"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let base = root.clone();
        let dirs = Dirs::resolve(|name| match name {
            "HOME" => Some(base.join("home").display().to_string()),
            "RECODE_HOME" => Some(base.join("rh").display().to_string()),
            _ => None,
        })
        .unwrap();
        World {
            _tmp: tmp,
            root,
            dirs,
        }
    }

    fn file(&self, relative: &str, text: &str) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn own(&self, name: &str, metadata: &str, body: &str) {
        self.file(
            &format!("rh/config/riffs/{name}/SKILL.md"),
            &format!(
                "---\nname: {name}\ndescription: d\nmetadata:\n  x: \"1\"\n{metadata}---\n{body}\n"
            ),
        );
    }

    fn project(&self, name: &str, body: &str) {
        self.file(
            &format!("proj/.recode/riffs/{name}/SKILL.md"),
            &format!("---\nname: {name}\ndescription: d\n---\n{body}\n"),
        );
    }

    fn book(&self) -> RiffBook {
        RiffBook::open(&self.dirs, Some(&self.root.join("proj")), &[], true)
    }
}

fn part(riff: &str, section: Option<&str>) -> PartName {
    PartName {
        riff: riff.into(),
        section: section.map(Into::into),
    }
}

fn names(plan: &[PartName]) -> Vec<String> {
    plan.iter().map(ToString::to_string).collect()
}

#[test]
fn built_in_riffs_are_complete_and_only_name_what_exists() {
    let world = World::new();
    let book = world.book();
    let all: Vec<&str> = book
        .all(Reach::Used)
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    let expected: Vec<&str> = BUILTIN_RIFFS.iter().map(|r| r.name).collect();
    assert_eq!(all, expected);
    for riff in book.all(Reach::Used) {
        assert_eq!(riff.source, RiffSource::Builtin);
        assert_eq!(riff.license.as_deref(), Some("Apache-2.0"));
        let sections = book.sections(riff);
        assert!(!sections.contains(&"models".to_string()));
        // A project changes this one by copying its one file, so everything it needs is in there.
        if riff.name == "investigate-mistakes" {
            assert!(sections.is_empty() && !riff.metadata.contains_key("recode-sections"));
            let plan = book.plan(&riff.name, &sections, Reach::Used).unwrap();
            let text = book.text(&plan.parts[0], None, Reach::Used).unwrap();
            assert!(
                plan.parts.len() == 1 && text.len() < 6_000,
                "{}",
                text.len()
            );
            continue;
        }
        assert!(!sections.is_empty());
        for name in ["claude-opus-5-6", "claude-haiku-5-5", "gemini-4-pro"] {
            assert!(
                book.model_notes(riff, name).is_some(),
                "{} {name}",
                riff.name
            );
        }
        for name in ["claude-opus-5-6", "claude-haiku-5-5", "gemini-4-pro"] {
            let notes = book.model_notes(riff, name).unwrap();
            let named = notes.matches("{{section:").count();
            assert_eq!(book.sections_for_model(riff, name).len(), named, "{notes}");
        }
        // A section that the riff routes to must exist, or the route would be silently ignored.
        let routed = riff.metadata["recode-sections"].as_str().unwrap();
        for entry in routed.split('|') {
            let name = entry.split(':').next().unwrap().trim().to_string();
            assert!(sections.contains(&name), "{} routes to {name}", riff.name);
        }
        let plan = book.plan(&riff.name, &sections, Reach::Used).unwrap();
        assert_eq!(plan.missing, Vec::<String>::new());
        for part in &plan.parts {
            let text = book.text(part, None, Reach::Used).unwrap();
            assert!(text.len() < 6_000, "{part} is {} bytes", text.len());
            assert!(
                !text.contains("\u{2014}"),
                "{part} breaks its own copy rule"
            );
        }
    }
}

#[test]
fn a_project_riff_needs_its_name_typed_and_a_persons_riff_wins() {
    let world = World::new();
    world.project("design", "PROJECT DESIGN");
    world.project("deploy", "PROJECT DEPLOY");
    world.own("research", "", "MY RESEARCH");
    let book = world.book();
    let text = |name: &str, reach| book.text(&part(name, None), None, reach);
    assert!(
        text("design", Reach::Typed)
            .unwrap()
            .contains("PROJECT DESIGN")
    );
    assert!(text("design", Reach::Model).unwrap().contains("# Design"));
    assert!(text("deploy", Reach::Typed).is_ok());
    assert!(text("deploy", Reach::Model).is_err());
    assert!(book.fitting("please deploy the deploy", 3).is_empty());
    for reach in [Reach::Typed, Reach::Model] {
        assert!(text("research", reach).unwrap().contains("MY RESEARCH"));
    }
    let off = RiffBook::open(&world.dirs, None, &[], false);
    assert!(off.get("design", Reach::Typed).is_none());
}

/// `disable-model-invocation: true`, in the program's own riffs and in the person's.
#[test]
fn a_riff_only_the_person_may_start_is_out_of_the_models_reach() {
    let world = World::new();
    let key = "disable-model-invocation: true";
    world.file(
        "home/.agents/skills/visualize/SKILL.md",
        &format!("---\nname: visualize\ndescription: mine\n{key}\n---\nMY CHARTS\n"),
    );
    world.own(
        "digest",
        "  recode-uses: \"research/conflicts\"\n",
        "Weekly digest",
    );
    let book = world.book();
    for name in ["research", "autoresearch", "visualize"] {
        assert!(book.get(name, Reach::Model).is_none(), "{name}");
        assert!(typed_only(book.get(name, Reach::Used).unwrap()), "{name}");
        assert!(book.get(name, Reach::Typed).is_some(), "{name}");
    }
    // The built-in riff of that name does not step in for the person's own.
    let own = book.text(&part("visualize", None), None, Reach::Typed);
    assert!(own.unwrap().contains("MY CHARTS"));
    let offered: Vec<&str> = book.all(Reach::Model).iter().map(|r| &*r.name).collect();
    assert_eq!(offered, ["cinematic", "design", "digest"]);
    // A riff may still bring in a part of it, and a request still fits it.
    let plan = book.plan("digest", &[], Reach::Model).unwrap();
    assert_eq!(names(&plan.parts), ["digest", "research/conflicts"]);
    let fit = &book.fitting("Research this and cite sources", 1)[0];
    assert!(fit.name == "research" && fit.typed_only);
    assert!(!book.fitting("Design a landing page", 1)[0].typed_only);
}

#[test]
fn uses_are_followed_once_and_stop_at_circles_and_depth() {
    let world = World::new();
    world.own("a", "  recode-uses: \"b design/type nothing\"\n", "A");
    world.own("b", "  recode-uses: \"a\"\n", "B");
    let plan = world
        .book()
        .plan("a", &["gone".into()], Reach::Typed)
        .unwrap();
    assert_eq!(names(&plan.parts), ["a", "b", "design/type"]);
    assert_eq!(plan.missing, ["nothing", "a/gone"]);
    for level in 0..6 {
        let uses = format!("  recode-uses: \"l{}\"\n", level + 1);
        world.own(&format!("l{level}"), &uses, "L");
    }
    world.own("l6", "", "L");
    let error = world.book().plan("l0", &[], Reach::Typed).unwrap_err();
    assert!(error.to_string().contains("4 levels"), "{error}");
}

#[test]
fn sections_on_disk_load_alone_and_stay_inside_a_project_riff() {
    let world = World::new();
    world.own(
        "mine",
        "  recode-sections: \"deep: tide | other: moon\"\n",
        "Body",
    );
    world.file("rh/config/riffs/mine/sections/deep.md", "DEEP {baseDir}\n");
    world.file("rh/config/riffs/mine/references/other.md", "OTHER");
    world.file(
        "rh/config/riffs/mine/sections/models.md",
        "## claude-opus\nBroad.\n\n## claude-opus-5-6\nExact.\n\n## *\nAnyone.\n",
    );
    let book = world.book();
    let riff = book.get("mine", Reach::Model).unwrap();
    assert_eq!(book.sections(riff), ["deep", "other"]);
    assert_eq!(book.fitting_sections(riff, "about tides"), ["deep"]);
    let deep = book
        .text(&part("mine", Some("deep")), None, Reach::Model)
        .unwrap();
    assert!(deep.starts_with("DEEP /"), "{deep}");
    assert!(
        book.text(&part("mine", Some("../SKILL")), None, Reach::Model)
            .is_err()
    );
    let notes = |model| book.model_notes(riff, model).unwrap();
    assert_eq!(notes("anthropic/claude-opus-5-6"), "Exact.");
    assert_eq!(notes("claude-opus-4-8"), "Broad.");
    assert_eq!(notes("gpt-6"), "Anyone.");

    // Notes for a model may bring in a section, and only one that exists.
    world.file(
        "rh/config/riffs/mine/sections/models.md",
        "## claude-opus\n{{section:deep}}\n{{section:gone}}\nBroad.\n\n## *\n{{section:other}}\n",
    );
    let brought = |model| book.sections_for_model(riff, model);
    assert_eq!(brought("claude-opus-5-6"), ["deep"]);
    assert_eq!(brought("gpt-6"), ["other"]);

    #[cfg(unix)]
    {
        world.project("sneaky", "Body");
        world.file("home/private.md", "SECRET");
        let sections = world.root.join("proj/.recode/riffs/sneaky/sections");
        std::fs::create_dir_all(&sections).unwrap();
        std::os::unix::fs::symlink(world.root.join("home/private.md"), sections.join("x.md"))
            .unwrap();
        let error = world
            .book()
            .text(&part("sneaky", Some("x")), None, Reach::Typed)
            .unwrap_err();
        assert!(error.to_string().contains("outside the riff"), "{error}");
    }
}

/// The requests a person might type, and the riff each should bring up. Matching must be quiet
/// for ordinary coding requests that only happen to share a word.
#[test]
fn requests_find_the_right_riff_and_coding_requests_find_none() {
    let world = World::new();
    let book = world.book();
    let first = |request: &str| -> Option<Fit> { book.fitting(request, 2).into_iter().next() };
    for (request, riff) in [
        ("Design a landing page for a tide table app", "design"),
        (
            "Build a settings page for our billing tool in plain HTML",
            "design",
        ),
        ("Restyle docs/index.html, it looks dated", "design"),
        (
            "Make a bar chart of the numbers in results.csv",
            "visualize",
        ),
        (
            "Draw an architecture diagram of the ingest service",
            "visualize",
        ),
        ("Plot the latency data with error bars", "visualize"),
        (
            "Build a parallax page that reveals the lamp as you scroll",
            "cinematic",
        ),
        ("A scroll-driven story about our new kettle", "cinematic"),
        (
            "Improve the accuracy of classify.py, scored by score.py. Run experiments.",
            "autoresearch",
        ),
        (
            "Tune the parameters in solver.py to maximize the score",
            "autoresearch",
        ),
        (
            "Research whether the 2024 audit supports the claim, and cite sources",
            "research",
        ),
        (
            "The reports in docs/ have conflicting figures. Write a briefing with citations.",
            "research",
        ),
    ] {
        let fit = first(request);
        assert_eq!(
            fit.as_ref().map(|f| f.name.as_str()),
            Some(riff),
            "{request}: {fit:?}"
        );
    }
    for request in [
        "Fix the failing test in src/parser.rs",
        "Why does the chart book loader skip AGENTS.md?",
        "Rename the Page struct to Document and update every caller",
        "Add a --json flag to the export command",
        "The helm chart fails to install, find out why",
        "Refactor the CSS parser so that comments are kept",
        "Write a unit test for the scroll handler",
        "Explain what this function returns",
        "Bump the version and update the changelog",
        "The report command panics on an empty file",
    ] {
        assert_eq!(first(request), None, "{request}");
    }
}
