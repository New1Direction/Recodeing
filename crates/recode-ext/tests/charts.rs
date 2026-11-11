//! Charts: discovery order, fallbacks, mentions, size caps, conditional and lazy charts.

use recode_core::paths::Dirs;
use recode_ext::Warning;
use recode_ext::charts::{self, Chart, ChartBook, ChartOptions, ChartScope};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// A throwaway machine: `<root>/home` is the home directory and `<root>/rh` is `RECODE_HOME`, so
/// the user's chart lives at `<root>/rh/config/AGENTS.md`.
struct World {
    _tmp: TempDir,
    root: PathBuf,
    dirs: Dirs,
}

impl World {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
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

    fn dir(&self, relative: &str) -> PathBuf {
        let path = self.path(relative);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn open(&self, cwd: &str) -> ChartBook {
        self.open_with(cwd, ChartOptions::default())
    }

    fn open_with(&self, cwd: &str, options: ChartOptions) -> ChartBook {
        ChartBook::open(&self.dirs, &self.path(cwd), options)
    }

    /// Paths relative to the world's root, for short assertions.
    fn names<'c>(&self, charts: impl IntoIterator<Item = &'c Chart>) -> Vec<String> {
        charts
            .into_iter()
            .map(|chart| self.name(&chart.path))
            .collect()
    }

    fn name(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .display()
            .to_string()
    }
}

fn codes(warnings: &[Warning]) -> Vec<&'static str> {
    warnings.iter().map(|warning| warning.code).collect()
}

// ---------------------------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------------------------

#[test]
fn charts_run_from_most_general_to_most_specific() {
    let world = World::new();
    world.file("AGENTS.md", "above home: never read");
    world.file("rh/config/AGENTS.md", "user");
    world.file("home/AGENTS.md", "home");
    world.file("home/work/AGENTS.md", "work");
    world.file("home/work/app/AGENTS.md", "app");
    world.dir("home/work/app/src/deep");

    let expected = [
        "rh/config/AGENTS.md",
        "home/AGENTS.md",
        "home/work/AGENTS.md",
        "home/work/app/AGENTS.md",
    ];
    let found: Vec<String> = charts::discover(&world.dirs, &world.path("home/work/app/src/deep"))
        .iter()
        .map(|path| world.name(path))
        .collect();
    assert_eq!(found, expected);

    let book = world.open("home/work/app/src/deep");
    assert_eq!(world.names(book.initial()), expected);
    assert_eq!(
        book.initial()
            .iter()
            .map(|chart| chart.scope)
            .collect::<Vec<_>>(),
        [
            ChartScope::User,
            ChartScope::Ancestor,
            ChartScope::Ancestor,
            ChartScope::Ancestor
        ]
    );
    assert_eq!(
        book.initial()
            .iter()
            .map(|chart| chart.text.as_str())
            .collect::<Vec<_>>(),
        ["user", "home", "work", "app"]
    );
    assert!(book.warnings().is_empty());
    assert!(book.pending().is_empty());
    assert!(book.omitted().is_empty());
}

#[test]
fn outside_home_the_walk_goes_to_the_root() {
    let world = World::new();
    world.file("AGENTS.md", "top");
    world.file("outside/AGENTS.md", "outside");
    world.file("outside/proj/AGENTS.md", "proj");
    world.file("home/AGENTS.md", "home is not on the way");

    // Directories above the temp dir belong to the real machine; look only at ours.
    let found: Vec<String> = charts::discover(&world.dirs, &world.path("outside/proj"))
        .iter()
        .filter(|path| path.starts_with(&world.root))
        .map(|path| world.name(path))
        .collect();
    assert_eq!(
        found,
        ["AGENTS.md", "outside/AGENTS.md", "outside/proj/AGENTS.md"]
    );
}

#[test]
fn the_home_directory_itself_is_the_last_stop() {
    let world = World::new();
    world.file("AGENTS.md", "above");
    world.file("home/AGENTS.md", "home");
    let book = world.open("home");
    assert_eq!(world.names(book.initial()), ["home/AGENTS.md"]);
}

#[test]
fn fallback_names_are_used_only_without_agents_md() {
    let world = World::new();
    world.file("rh/config/CLAUDE.md", "user fallback");
    world.file("home/a/CLAUDE.md", "claude");
    world.file("home/a/b/AGENT.md", "agent");
    world.file("home/a/b/CLAUDE.md", "not this one");
    world.file("home/a/b/c/AGENTS.md", "agents");
    world.file("home/a/b/c/CLAUDE.md", "nor this one");

    assert_eq!(
        charts::find_in_dir(&world.path("home/a")),
        Some(world.path("home/a/CLAUDE.md"))
    );
    assert_eq!(
        charts::find_in_dir(&world.path("home/a/b")),
        Some(world.path("home/a/b/AGENT.md"))
    );
    assert_eq!(
        charts::find_in_dir(&world.path("home/a/b/c")),
        Some(world.path("home/a/b/c/AGENTS.md"))
    );
    assert_eq!(charts::find_in_dir(&world.path("home")), None);

    let book = world.open("home/a/b/c");
    assert_eq!(
        world.names(book.initial()),
        [
            "rh/config/CLAUDE.md",
            "home/a/CLAUDE.md",
            "home/a/b/AGENT.md",
            "home/a/b/c/AGENTS.md"
        ]
    );
}

#[test]
fn a_chart_reached_twice_is_listed_once() {
    let world = World::new();
    // RECODE_HOME's config directory is also the working directory here.
    world.file("rh/config/AGENTS.md", "only once");
    let book = ChartBook::open(&world.dirs, &world.dirs.config, ChartOptions::default());
    let ours: Vec<&Chart> = book
        .initial()
        .iter()
        .filter(|chart| chart.path.starts_with(&world.root))
        .collect();
    assert_eq!(world.names(ours), ["rh/config/AGENTS.md"]);
}

#[test]
fn odd_files_are_skipped() {
    let world = World::new();
    world.file("home/AGENTS.md", "");
    world.file(
        "home/p/AGENTS.md",
        "---\nglobs: ['*.never']\ndescription: ignored here\n---\n\nBody only.\n\n",
    );
    let binary = world.path("home/p/q/AGENTS.md");
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, [0xFF, 0xFE, 0x00, 0x41]).unwrap();

    let book = world.open("home/p/q");
    // The empty file says nothing, the binary one is refused, and front matter is not guidance.
    assert_eq!(world.names(book.initial()), ["home/p/AGENTS.md"]);
    assert_eq!(book.initial()[0].text, "Body only.");
    assert!(
        book.initial()[0].globs.is_empty(),
        "globs only matter on mentioned files"
    );
    assert_eq!(codes(book.warnings()), ["chart_not_text"]);
    assert_eq!(book.warnings()[0].path.as_deref(), Some(binary.as_path()));
}

// ---------------------------------------------------------------------------------------------
// Mentions
// ---------------------------------------------------------------------------------------------

#[test]
fn mentions_pull_in_files_after_the_chart_that_names_them() {
    let world = World::new();
    world.file("rh/config/AGENTS.md", "user chart, see @extra.md");
    world.file("rh/config/extra.md", "user extra");
    world.file(
        "home/p/AGENTS.md",
        "# Project\n\nSee @docs/style.md and @docs/api/*.md, also @~/notes/personal.md.\nTwice: @docs/style.md\nMissing: @docs/nope.md and someone called @alice.\nAbsolute: @/etc/hosts\nDirectory: @docs\n",
    );
    world.file("home/p/docs/style.md", "style");
    world.file("home/p/docs/api/b.md", "api b");
    world.file("home/p/docs/api/a.md", "api a");
    world.file("home/p/docs/api/skip.txt", "not markdown");
    world.file("home/notes/personal.md", "personal");

    let mut book = world.open("home/p");
    assert_eq!(
        world.names(book.initial()),
        [
            "rh/config/AGENTS.md",
            "rh/config/extra.md",
            "home/p/AGENTS.md",
            "home/p/docs/style.md",
            "home/p/docs/api/a.md",
            "home/p/docs/api/b.md",
            "home/notes/personal.md",
        ]
    );
    let style = &book.initial()[3];
    assert_eq!(style.scope, ChartScope::Mention);
    assert_eq!(
        style.mentioned_by.as_deref(),
        Some(world.path("home/p/AGENTS.md").as_path())
    );
    assert_eq!(style.text, "style");

    let warnings = book.take_warnings();
    assert_eq!(codes(&warnings), ["mention_not_found", "mention_absolute"]);
    assert_eq!(warnings[0].line, Some(5));
    assert_eq!(warnings[1].line, Some(6));
    assert_eq!(
        warnings[0].path.as_deref(),
        Some(world.path("home/p/AGENTS.md").as_path())
    );
    assert!(warnings[0].message.contains("@docs/nope.md"));
    assert!(
        book.take_warnings().is_empty(),
        "each warning is handed out once"
    );
    assert_eq!(book.warnings().len(), 2, "and all of them stay on record");
}

#[test]
fn mentions_in_code_are_not_followed() {
    let world = World::new();
    world.file(
        "home/p/AGENTS.md",
        "Real: @real.md\n\n```sh\ncat @fenced.md\n```\n\nInline `@span.md` here.\n\n~~~\n@tilde.md\n~~~\n",
    );
    for name in ["real.md", "fenced.md", "span.md", "tilde.md"] {
        world.file(&format!("home/p/{name}"), name);
    }
    let book = world.open("home/p");
    assert_eq!(
        world.names(book.initial()),
        ["home/p/AGENTS.md", "home/p/real.md"]
    );
    assert!(book.warnings().is_empty());
}

#[test]
fn cycles_end_and_every_file_appears_once() {
    let world = World::new();
    world.file("home/p/AGENTS.md", "start @a.md and @b.md and @AGENTS.md");
    world.file("home/p/a.md", "a mentions @b.md and @a.md");
    world.file(
        "home/p/b.md",
        "b mentions @a.md and @AGENTS.md and @../p/a.md",
    );
    let book = world.open("home/p");
    assert_eq!(
        world.names(book.initial()),
        ["home/p/AGENTS.md", "home/p/a.md", "home/p/b.md"]
    );
    // b.md came in through a.md, the first file to mention it.
    assert_eq!(
        book.initial()[2].mentioned_by.as_deref(),
        Some(world.path("home/p/a.md").as_path())
    );
}

#[test]
fn mention_chains_stop_at_the_depth_limit() {
    let world = World::new();
    world.file("home/p/AGENTS.md", "0 @d1.md");
    world.file("home/p/d1.md", "1 @d2.md");
    world.file("home/p/d2.md", "2 @d3.md");
    world.file("home/p/d3.md", "3 @d4.md");
    world.file("home/p/d4.md", "4");

    let all = world.open("home/p");
    assert_eq!(all.initial().len(), 5);
    assert!(all.warnings().is_empty());

    let shallow = world.open_with(
        "home/p",
        ChartOptions {
            max_depth: 2,
            ..ChartOptions::default()
        },
    );
    assert_eq!(
        world.names(shallow.initial()),
        ["home/p/AGENTS.md", "home/p/d1.md", "home/p/d2.md"]
    );
    assert_eq!(codes(shallow.warnings()), ["mention_too_deep"]);
    assert_eq!(
        shallow.warnings()[0].path.as_deref(),
        Some(world.path("home/p/d2.md").as_path())
    );

    let none = world.open_with(
        "home/p",
        ChartOptions {
            max_depth: 0,
            ..ChartOptions::default()
        },
    );
    assert_eq!(world.names(none.initial()), ["home/p/AGENTS.md"]);
}

#[test]
fn glob_mentions_expand_in_name_order() {
    let world = World::new();
    world.file(
        "home/p/AGENTS.md",
        "All rules: @rules/**/*.md\nPicked: @pick/{b,a}.md\nHidden: @.cursor/rules/*.mdc\nUp: @../shared/*.md\nNothing: @none/*.md\nBroken: @rules/[.md\n",
    );
    world.file("home/p/rules/z.md", "z");
    world.file("home/p/rules/a.md", "a");
    world.file("home/p/rules/sub/deep/m.md", "m");
    world.file("home/p/rules/sub/n.txt", "not markdown");
    world.file("home/p/rules/.git/x.md", "inside .git");
    world.file("home/p/rules/node_modules/pkg/y.md", "inside node_modules");
    world.file("home/p/pick/a.md", "pa");
    world.file("home/p/pick/b.md", "pb");
    world.file("home/p/pick/c.md", "pc");
    world.file("home/p/.cursor/rules/ts.mdc", "cursor rule");
    world.file("home/shared/s.md", "shared");

    let book = world.open("home/p");
    assert_eq!(
        world.names(book.initial()),
        [
            "home/p/AGENTS.md",
            "home/p/rules/a.md",
            "home/p/rules/sub/deep/m.md",
            "home/p/rules/z.md",
            "home/p/pick/a.md",
            "home/p/pick/b.md",
            "home/p/.cursor/rules/ts.mdc",
            "home/shared/s.md",
        ]
    );
    // A glob that matches nothing is not a mistake; one that cannot be compiled is.
    assert_eq!(codes(book.warnings()), ["mention_bad_glob"]);
    assert_eq!(book.warnings()[0].line, Some(6));
}

#[test]
fn files_that_look_like_secrets_are_refused() {
    let world = World::new();
    world.file(
        "home/p/AGENTS.md",
        "@.env @~/.ssh/id_rsa @keys/*.pem @internal/p.md @../../rh/data/notes.md @link.md @fine.md",
    );
    world.file("home/p/.env", "TOKEN=1");
    world.file("home/.ssh/id_rsa", "key");
    world.file("home/.ssh/config", "Host *");
    world.file("home/p/keys/server.pem", "PEMDATA");
    world.file("home/p/internal/p.md", "plan");
    world.file("rh/data/notes.md", "inside the data directory");
    world.file("home/p/fine.md", "fine");
    #[cfg(unix)]
    std::os::unix::fs::symlink(world.path("home/.ssh/config"), world.path("home/p/link.md"))
        .unwrap();

    let book = world.open_with(
        "home/p",
        ChartOptions {
            deny: vec!["internal/**".to_string()],
            ..ChartOptions::default()
        },
    );
    assert_eq!(
        world.names(book.initial()),
        ["home/p/AGENTS.md", "home/p/fine.md"]
    );
    let expected = if cfg!(unix) { 6 } else { 5 };
    assert_eq!(book.warnings().len(), expected, "{:#?}", book.warnings());
    assert!(
        book.warnings()
            .iter()
            .all(|warning| warning.code == "mention_guarded")
    );
    let rendered = book.render();
    for secret in [
        "TOKEN=1",
        "Host *",
        "PEMDATA",
        "plan",
        "inside the data directory",
    ] {
        assert!(
            !rendered.contains(secret),
            "{secret} leaked into the prompt"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Size caps
// ---------------------------------------------------------------------------------------------

/// `count` lines of exactly 50 bytes each, line break included.
fn lines(tag: &str, count: usize) -> String {
    (0..count)
        .map(|index| {
            format!(
                "{tag} line {index:04} {}\n",
                "x".repeat(50 - tag.len() - 12)
            )
        })
        .collect()
}

#[test]
fn a_long_file_is_cut_with_a_note() {
    let world = World::new();
    let mut long = lines("aa", 100);
    long.push_str("The end mentions @late.md\n");
    let path = world.file("home/p/AGENTS.md", &long);
    world.file("home/p/late.md", "never reached");

    let book = world.open_with(
        "home/p",
        ChartOptions {
            max_file_bytes: 1000,
            ..ChartOptions::default()
        },
    );
    assert_eq!(world.names(book.initial()), ["home/p/AGENTS.md"]);
    let chart = &book.initial()[0];
    assert!(chart.truncated);
    assert_eq!(chart.bytes, long.len() as u64);
    let (kept, note) = chart.text.split_once("\n\n[Cut short").unwrap();
    assert_eq!(
        kept,
        lines("aa", 20).trim_end(),
        "whole lines, 1000 bytes of them"
    );
    assert!(
        note.contains(&format!("this file is {} bytes", long.len())),
        "{note}"
    );
    assert!(note.contains(&path.display().to_string()), "{note}");
    assert_eq!(codes(book.warnings()), ["chart_truncated"]);
}

#[test]
fn the_total_cap_favours_the_most_specific_charts() {
    let world = World::new();
    world.file("rh/config/AGENTS.md", &lines("user", 10)); // 500 bytes
    world.file("home/AGENTS.md", &lines("home", 14)); // 700 bytes
    world.file("home/p/AGENTS.md", &lines("proj", 12)); // 600 bytes

    let book = world.open_with(
        "home/p",
        ChartOptions {
            max_total_bytes: 1000,
            ..ChartOptions::default()
        },
    );
    // The project chart is read first and fits; the home chart gets what is left; nothing
    // useful remains for the user chart.
    assert_eq!(
        world.names(book.initial()),
        ["home/AGENTS.md", "home/p/AGENTS.md"]
    );
    let home = &book.initial()[0];
    let project = &book.initial()[1];
    assert!(!project.truncated);
    assert_eq!(project.text, lines("proj", 12).trim_end());
    assert!(home.truncated);
    assert!(
        home.text.starts_with(lines("home", 8).trim_end()),
        "{}",
        home.text
    );
    assert!(!home.text.contains("line 0008"));

    assert_eq!(book.omitted(), [world.path("rh/config/AGENTS.md")]);
    let mut seen = codes(book.warnings());
    seen.sort();
    assert_eq!(seen, ["chart_over_budget", "chart_truncated"]);

    let rendered = book.render();
    assert!(rendered.contains("left out because together they pass the size limit of 1000 bytes"));
    assert!(rendered.contains(&world.path("rh/config/AGENTS.md").display().to_string()));
}

#[test]
fn charts_activated_later_draw_on_the_same_budget() {
    let world = World::new();
    world.file("home/p/AGENTS.md", &lines("proj", 12)); // 600 bytes
    world.file("home/p/sub/AGENTS.md", &lines("subd", 12));
    let mut book = world.open_with(
        "home/p",
        ChartOptions {
            max_total_bytes: 700,
            ..ChartOptions::default()
        },
    );
    assert_eq!(book.initial().len(), 1);
    assert!(book.on_read(&world.path("home/p/sub/x.rs")).is_empty());
    assert_eq!(book.omitted(), [world.path("home/p/sub/AGENTS.md")]);
}

// ---------------------------------------------------------------------------------------------
// Conditional charts
// ---------------------------------------------------------------------------------------------

fn conditional_world() -> World {
    let world = World::new();
    world.file(
        "home/p/AGENTS.md",
        "See @docs/ts.md, @docs/rust.md, @docs/always.md, @docs/local.md and @docs/ui.md",
    );
    world.file(
        "home/p/docs/ts.md",
        "---\nglobs:\n  - '**/*.ts'\n  - '**/*.tsx'\n---\n\nTS rules. More in @extra/ts-more.md\n",
    );
    world.file("home/p/docs/extra/ts-more.md", "More TS rules.");
    world.file(
        "home/p/docs/rust.md",
        "---\nglobs: [\"*.rs\"]\n---\nRust rules.",
    );
    world.file(
        "home/p/docs/always.md",
        "---\nglobs: ['*.zig']\nalwaysApply: true\n---\nAlways on.",
    );
    world.file(
        "home/p/docs/local.md",
        "---\nglobs:\n  - ./fixtures/**\n---\nOnly for the fixtures next to this file.",
    );
    // Not valid YAML (a star starts an alias), yet a common way to write it.
    world.file(
        "home/p/docs/ui.md",
        "---\ndescription: UI rules\nglobs: *.css, src/components/**\n---\nUI rules.",
    );
    world
}

#[test]
fn files_with_globs_wait_for_a_matching_read() {
    let world = conditional_world();
    let mut book = world.open("home/p");

    assert_eq!(
        world.names(book.initial()),
        ["home/p/AGENTS.md", "home/p/docs/always.md"]
    );
    let pending = book.pending();
    assert_eq!(
        pending
            .iter()
            .map(|chart| world.name(&chart.path))
            .collect::<Vec<_>>(),
        [
            "home/p/docs/ts.md",
            "home/p/docs/rust.md",
            "home/p/docs/local.md",
            "home/p/docs/ui.md"
        ]
    );
    assert_eq!(pending[0].globs, ["**/*.ts", "**/*.tsx"]);
    assert_eq!(pending[3].globs, ["*.css", "src/components/**"]);
    assert_eq!(pending[0].mentioned_by, world.path("home/p/AGENTS.md"));
    assert!(book.warnings().is_empty(), "{:?}", book.warnings());

    // A file nothing is waiting for.
    assert!(book.on_read(&world.path("home/p/README.md")).is_empty());

    // A TypeScript file: the chart and the file it mentions arrive together, once.
    let activated = book.on_read(&world.path("home/p/src/a.ts"));
    assert_eq!(
        world.names(&activated),
        ["home/p/docs/ts.md", "home/p/docs/extra/ts-more.md"]
    );
    assert_eq!(activated[0].scope, ChartScope::Mention);
    assert_eq!(activated[0].globs, ["**/*.ts", "**/*.tsx"]);
    assert_eq!(activated[0].text, "TS rules. More in @extra/ts-more.md");
    assert_eq!(
        activated[1].mentioned_by.as_deref(),
        Some(world.path("home/p/docs/ts.md").as_path())
    );
    assert!(book.on_read(&world.path("home/p/src/b.tsx")).is_empty());

    // `*.rs` matches at any depth.
    assert_eq!(
        world.names(&book.on_read(&world.path("home/p/x/y/z.rs"))),
        ["home/p/docs/rust.md"]
    );

    // `./fixtures/**` is relative to the chart, not to the project.
    assert!(
        book.on_read(&world.path("home/p/fixtures/x.json"))
            .is_empty()
    );
    assert_eq!(
        world.names(&book.on_read(&world.path("home/p/docs/fixtures/deep/x.json"))),
        ["home/p/docs/local.md"]
    );

    // A relative path is taken from the working directory.
    assert_eq!(
        world.names(&book.on_read(Path::new("src/components/Button.jsx"))),
        ["home/p/docs/ui.md"]
    );

    assert!(book.pending().is_empty());
    assert_eq!(
        world.names(book.activated()),
        [
            "home/p/docs/ts.md",
            "home/p/docs/extra/ts-more.md",
            "home/p/docs/rust.md",
            "home/p/docs/local.md",
            "home/p/docs/ui.md"
        ]
    );
    assert_eq!(book.active().len(), 7);

    let text = charts::render(&activated);
    assert!(text.starts_with(&format!(
        "Contents of {} (mentioned by {}; applies to files matching **/*.ts, **/*.tsx):\n\nTS rules.",
        world.path("home/p/docs/ts.md").display(),
        world.path("home/p/AGENTS.md").display()
    )), "{text}");
}

#[test]
fn one_read_can_activate_several_charts() {
    let world = World::new();
    world.file("home/p/AGENTS.md", "@one.md @two.md");
    world.file(
        "home/p/one.md",
        "---\nglobs: ['*.css']\n---\nOne. See @three.md",
    );
    world.file("home/p/two.md", "---\nglobs: ['styles/**']\n---\nTwo.");
    // Becomes known only when one.md is activated, and matches the same read.
    world.file("home/p/three.md", "---\nglobs: ['*.css']\n---\nThree.");
    let mut book = world.open("home/p");
    assert_eq!(book.pending().len(), 2);
    let activated = book.on_read(&world.path("home/p/styles/main.css"));
    assert_eq!(
        world.names(&activated),
        ["home/p/one.md", "home/p/two.md", "home/p/three.md"]
    );
    assert!(book.pending().is_empty());
}

#[test]
fn a_bad_glob_in_front_matter_is_reported() {
    let world = World::new();
    world.file("home/p/AGENTS.md", "@rule.md");
    world.file(
        "home/p/rule.md",
        "---\nglobs: ['src/[', '*.go']\n---\nGo rules.",
    );
    let mut book = world.open("home/p");
    assert_eq!(codes(book.warnings()), ["chart_bad_glob"]);
    assert_eq!(book.pending().len(), 1);
    assert_eq!(
        world.names(&book.on_read(&world.path("home/p/main.go"))),
        ["home/p/rule.md"],
        "the good glob still works"
    );
}

// ---------------------------------------------------------------------------------------------
// Charts below the working directory
// ---------------------------------------------------------------------------------------------

fn nested_world() -> World {
    let world = World::new();
    world.file("home/p/AGENTS.md", "root");
    world.file("home/p/web/AGENTS.md", "web, see @notes.md");
    world.file("home/p/web/notes.md", "web notes");
    world.file("home/p/web/src/CLAUDE.md", "web src");
    world.file("home/p/api/AGENTS.md", "api");
    world.dir("home/p/web/src/app");
    world.dir("home/p/empty/inner");
    world
}

#[test]
fn subdirectory_charts_load_when_a_file_there_is_read() {
    let world = nested_world();
    let mut book = world.open("home/p");
    assert_eq!(world.names(book.initial()), ["home/p/AGENTS.md"]);

    let first = book.on_read(&world.path("home/p/web/src/app/main.ts"));
    assert_eq!(
        world.names(&first),
        [
            "home/p/web/AGENTS.md",
            "home/p/web/notes.md",
            "home/p/web/src/CLAUDE.md"
        ]
    );
    assert_eq!(
        first.iter().map(|chart| chart.scope).collect::<Vec<_>>(),
        [
            ChartScope::Subdirectory,
            ChartScope::Mention,
            ChartScope::Subdirectory
        ]
    );

    // Nothing is delivered twice.
    assert!(
        book.on_read(&world.path("home/p/web/src/app/main.ts"))
            .is_empty()
    );
    assert!(book.on_read(&world.path("home/p/web/other.ts")).is_empty());
    // Directories without a chart, the working directory itself, and paths outside it.
    assert!(book.on_read(&world.path("home/p/empty/inner/x")).is_empty());
    assert!(book.on_read(&world.path("home/p/AGENTS.md")).is_empty());
    assert!(book.on_read(&world.path("elsewhere/x.rs")).is_empty());
    assert!(book.on_read(&world.path("home/x.rs")).is_empty());

    // Listing a directory counts as reading inside it. Relative paths work.
    assert_eq!(
        world.names(&book.on_read(Path::new("api"))),
        ["home/p/api/AGENTS.md"]
    );
    assert_eq!(book.activated().len(), 4);
    assert_eq!(book.active().len(), 5);

    let text = charts::render(&first);
    assert!(
        text.contains(&format!(
            "Contents of {} (guidance for files under {}):\n\nweb, see @notes.md",
            world.path("home/p/web/AGENTS.md").display(),
            world.path("home/p/web").display()
        )),
        "{text}"
    );
}

#[test]
fn replaying_reads_rebuilds_the_book() {
    let world = nested_world();
    let mut first = world.open("home/p");
    let read = [
        world.path("home/p/web/src/app/main.ts"),
        world.path("home/p/api/handler.rs"),
    ];
    for path in &read {
        first.on_read(path);
    }

    let mut resumed = world.open("home/p");
    resumed.replay(read.iter().map(PathBuf::as_path));
    assert_eq!(
        world.names(resumed.activated()),
        world.names(first.activated())
    );
    assert!(resumed.on_read(&read[0]).is_empty());
    assert!(resumed.on_read(&read[1]).is_empty());
}

// ---------------------------------------------------------------------------------------------
// Ignoring and rendering
// ---------------------------------------------------------------------------------------------

#[test]
fn ignore_patterns_leave_files_out_quietly() {
    let world = World::new();
    world.file("rh/config/AGENTS.md", "user");
    world.file("home/AGENTS.md", "home");
    world.file("home/work/CLAUDE.md", "work");
    world.file("home/work/p/AGENTS.md", "project @docs/a.md");
    world.file("home/work/p/docs/a.md", "a");
    world.file("home/work/p/sub/AGENTS.md", "sub");

    let off = world.open_with(
        "home/work/p",
        ChartOptions {
            ignore: vec!["*".to_string()],
            ..ChartOptions::default()
        },
    );
    assert!(off.initial().is_empty());
    assert_eq!(off.render(), "");
    let mut off = off;
    assert!(off.on_read(&world.path("home/work/p/sub/x")).is_empty());

    let some = world.open_with(
        "home/work/p",
        ChartOptions {
            ignore: vec![
                world.path("rh/config/AGENTS.md").display().to_string(),
                "~/AGENTS.md".to_string(),
                "CLAUDE.md".to_string(),
                "docs/*.md".to_string(),
            ],
            ..ChartOptions::default()
        },
    );
    assert_eq!(world.names(some.initial()), ["home/work/p/AGENTS.md"]);
    assert!(some.warnings().is_empty());
}

#[test]
fn the_start_set_renders_as_one_stable_block() {
    let world = World::new();
    world.file("rh/config/AGENTS.md", "Be brief.\n");
    world.file("home/p/AGENTS.md", "\n\nUse tabs. See @style.md\n\n");
    world.file("home/p/style.md", "Short lines.");

    let book = world.open("home/p");
    let user = world.path("rh/config/AGENTS.md");
    let project = world.path("home/p/AGENTS.md");
    let style = world.path("home/p/style.md");
    let expected = format!(
        "Contents of {} (the user's own guidance, for every project):\n\nBe brief.\n\n\
         Contents of {} (guidance for work under {}):\n\nUse tabs. See @style.md\n\n\
         Contents of {} (mentioned by {}):\n\nShort lines.",
        user.display(),
        project.display(),
        world.path("home/p").display(),
        style.display(),
        project.display(),
    );
    assert_eq!(book.render(), expected);
    assert_eq!(charts::render(book.initial()), expected);
    assert_eq!(
        world.open("home/p").render(),
        expected,
        "same files, same text"
    );

    let empty = World::new();
    assert_eq!(empty.open("home").render(), "");
}

// ---------------------------------------------------------------------------------------------
// Review: hostile repositories and odd machines
// ---------------------------------------------------------------------------------------------

/// A repository can commit a guidance file that is really a link to one of the reader's own
/// files. The deny list has to cover those too, not only `@` mentions.
#[cfg(unix)]
#[test]
fn a_chart_that_is_a_link_to_a_secret_is_refused() {
    use std::os::unix::fs::symlink;
    let world = World::new();
    world.file("home/.ssh/id_rsa", "PRIVATE KEY MATERIAL");
    world.file("home/.aws/credentials", "aws_secret_access_key = AKIA");
    world.file("home/p/.env", "TOKEN=1");
    world.file("rh/data/secrets.json", "{\"lockbox\": \"OPEN SESAME\"}");
    world.dir("home/p/sub");
    world.dir("home/p/web");
    world.dir("home/p/api");
    symlink("../.ssh/id_rsa", world.path("home/p/AGENTS.md")).unwrap();
    symlink("../../.aws/credentials", world.path("home/p/sub/CLAUDE.md")).unwrap();
    symlink("../.env", world.path("home/p/web/AGENTS.md")).unwrap();
    symlink(
        world.path("rh/data/secrets.json"),
        world.path("home/p/api/AGENT.md"),
    )
    .unwrap();

    let mut book = world.open("home/p");
    assert!(book.initial().is_empty(), "{:#?}", book.initial());
    for read in ["home/p/sub/x.rs", "home/p/web/x.ts", "home/p/api/x.go"] {
        let activated = book.on_read(&world.path(read));
        assert!(activated.is_empty(), "{activated:#?}");
    }
    assert_eq!(
        codes(book.warnings()),
        [
            "chart_guarded",
            "chart_guarded",
            "chart_guarded",
            "chart_guarded"
        ]
    );
    let everything = format!(
        "{}{}{:?}",
        book.render(),
        charts::render(book.activated()),
        book.warnings()
    );
    for secret in ["PRIVATE KEY", "AKIA", "TOKEN=1", "OPEN SESAME"] {
        assert!(!everything.contains(secret), "{secret} leaked");
    }

    // An honest link (the documented `ln -s AGENTS.md CLAUDE.md` recipe) still works.
    let honest = World::new();
    honest.file("home/q/docs/guide.md", "Honest guidance.");
    symlink("docs/guide.md", honest.path("home/q/AGENTS.md")).unwrap();
    let book = honest.open("home/q");
    assert_eq!(honest.names(book.initial()), ["home/q/AGENTS.md"]);
    assert_eq!(book.initial()[0].text, "Honest guidance.");
}

/// macOS and Windows open `.ENV` when the file is `.env`. The deny list must not depend on how
/// the mention spells the name.
#[test]
fn the_deny_list_does_not_depend_on_letter_case() {
    let world = World::new();
    world.file("home/p/.env", "TOKEN=1");
    world.file("home/.ssh/id_rsa", "PRIVATE KEY MATERIAL");
    world.file("home/p/Keys/Server.PEM", "PEMDATA");
    world.file("home/p/fine.md", "fine");
    world.file(
        "home/p/AGENTS.md",
        "@.ENV @.Env @~/.SSH/ID_RSA @~/.Ssh/id_rsa @Keys/Server.PEM @KEYS/server.pem @fine.md",
    );
    let book = world.open("home/p");
    assert_eq!(
        world.names(book.initial()),
        ["home/p/AGENTS.md", "home/p/fine.md"],
        "{:#?}",
        book.warnings()
    );
    let rendered = book.render();
    for secret in ["TOKEN=1", "PRIVATE KEY", "PEMDATA"] {
        assert!(!rendered.contains(secret), "{secret} leaked");
    }
    assert!(
        book.warnings()
            .iter()
            .all(|warning| matches!(warning.code, "mention_guarded" | "mention_not_found")),
        "{:#?}",
        book.warnings()
    );
}

#[test]
fn common_credential_files_are_on_the_deny_list() {
    let world = World::new();
    let secrets = [
        "home/.pgpass",
        "home/.my.cnf",
        "home/.vault-token",
        "home/.config/git/credentials",
        "home/.claude/.credentials.json",
        "home/.codex/auth.json",
        "home/.config/op/config",
        "home/.local/share/keyrings/login.keyring",
        "home/p/.envrc",
        "home/p/.git/config",
        "home/p/.htpasswd",
        "home/p/release.keystore",
        "home/p/release.jks",
        "home/p/terraform.tfstate",
        "home/p/prod.tfvars",
    ];
    let mut chart = String::new();
    for secret in secrets {
        world.file(secret, "SECRET-VALUE");
        let mention = match secret.strip_prefix("home/p/") {
            Some(relative) => format!("@{relative}\n"),
            None => format!("@~/{}\n", secret.trim_start_matches("home/")),
        };
        chart.push_str(&mention);
    }
    world.file("home/p/AGENTS.md", &chart);
    let book = world.open("home/p");
    assert_eq!(
        world.names(book.initial()),
        ["home/p/AGENTS.md"],
        "{:#?}",
        book.warnings()
    );
    assert_eq!(
        book.warnings().len(),
        secrets.len(),
        "{:#?}",
        book.warnings()
    );
    assert!(!book.render().contains("SECRET-VALUE"));
}

/// `./` globs are joined to the chart's directory. Brackets and braces in that directory's name
/// are part of the name, not of the pattern.
#[test]
fn chart_relative_globs_work_under_directories_with_glob_characters() {
    let world = World::new();
    for project in ["home/app [v2]", "home/{work}/x*y"] {
        world.file(&format!("{project}/AGENTS.md"), "@docs/local.md");
        world.file(
            &format!("{project}/docs/local.md"),
            "---\nglobs:\n  - ./fixtures/**\n  - ../gen/*.rs\n---\nLocal rules.",
        );
        let mut book = world.open(project);
        assert_eq!(book.pending().len(), 1, "{project}");
        assert!(book.warnings().is_empty(), "{:?}", book.warnings());
        assert!(
            book.on_read(&world.path(&format!("{project}/fixtures/a.json")))
                .is_empty()
        );
        assert_eq!(
            world.names(&book.on_read(&world.path(&format!("{project}/docs/fixtures/a.json")))),
            [format!("{project}/docs/local.md")],
            "{project}"
        );

        let mut again = world.open(project);
        assert_eq!(
            world.names(&again.on_read(&world.path(&format!("{project}/gen/a.rs")))),
            [format!("{project}/docs/local.md")],
            "{project}"
        );
    }
}

/// Front matter is YAML from a file someone else wrote. Deep nesting and alias chains must end
/// in "not front matter", never in a crash or a long wait.
#[test]
fn hostile_front_matter_does_not_take_the_loader_down() {
    let world = World::new();
    world.file("home/p/AGENTS.md", "@deep.md @bomb.md @fine.md");
    world.file(
        "home/p/deep.md",
        &format!("---\nglobs: {}\n---\nDeep body.", "[".repeat(30_000)),
    );
    let mut bomb = String::from("---\na0: &a0 [x, x, x, x, x, x, x, x, x]\n");
    for level in 1..7 {
        let previous = level - 1;
        bomb.push_str(&format!(
            "a{level}: &a{level} [{}]\n",
            vec![format!("*a{previous}"); 9].join(", ")
        ));
    }
    bomb.push_str("---\nBomb body.");
    world.file("home/p/bomb.md", &bomb);
    world.file("home/p/fine.md", "fine");

    let started = std::time::Instant::now();
    let book = world.open("home/p");
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    let names = world.names(book.initial());
    assert!(names.contains(&"home/p/fine.md".to_string()), "{names:?}");
    assert!(names.contains(&"home/p/AGENTS.md".to_string()), "{names:?}");
}

/// The mention reader looks at every `@`. Text built to make it slow must still be read fast.
#[test]
fn a_chart_full_of_brackets_is_read_quickly() {
    let world = World::new();
    let mut text = String::from("See @fine.md\n");
    text.push('@');
    text.push_str(&"]".repeat(60_000));
    world.file("home/p/AGENTS.md", &text);
    world.file("home/p/fine.md", "fine");
    let started = std::time::Instant::now();
    let book = world.open("home/p");
    let took = started.elapsed();
    assert_eq!(
        world.names(book.initial()),
        ["home/p/AGENTS.md", "home/p/fine.md"]
    );
    assert!(
        took < std::time::Duration::from_secs(2),
        "reading one 60 kB chart took {took:?}"
    );
}

/// Things that are not files must never be opened: a named pipe would block for ever.
#[cfg(unix)]
#[test]
fn a_mention_of_something_that_is_not_a_file_is_passed_over() {
    let world = World::new();
    world.file("home/p/AGENTS.md", "@pipe.md @dir.md @zero.md @fine.md");
    world.dir("home/p/dir.md");
    world.file("home/p/fine.md", "fine");
    let made = std::process::Command::new("mkfifo")
        .arg(world.path("home/p/pipe.md"))
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if !made {
        return;
    }
    std::os::unix::fs::symlink("/dev/zero", world.path("home/p/zero.md")).unwrap();

    let (sender, receiver) = std::sync::mpsc::channel();
    let dirs = world.dirs.clone();
    let cwd = world.path("home/p");
    std::thread::spawn(move || {
        let book = ChartBook::open(&dirs, &cwd, ChartOptions::default());
        let _ = sender.send(book.initial().to_vec());
    });
    let initial = receiver
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("opening the book hung on a named pipe or a device");
    assert_eq!(
        world.names(&initial),
        ["home/p/AGENTS.md", "home/p/fine.md"]
    );
}
