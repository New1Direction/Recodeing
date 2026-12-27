//! Every `recode` command written in the docs uses only flags that the command's own `--help`
//! lists, so a flag that is renamed or removed can't stay documented.
//!
//! Limits: commands are found in fenced code lines (with `\` continuations joined) and in inline
//! code spans that start with `recode`, after any `$ ` prompt and `NAME=value` settings. Only
//! long flags are checked, not their values, and a flag is accepted when the help of the
//! command or of any command above it lists it. Subcommands are read from the help's
//! `Commands:` list, aliases included. The docs describe the full program, so a build that leaves
//! parts out is not compared with them; what it says about a missing part is in `build_features.rs`.

#![cfg(feature = "full")]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Default)]
struct Cli {
    help: BTreeMap<Vec<String>, String>,
}

impl Cli {
    fn help(&mut self, path: &[String]) -> &str {
        self.help.entry(path.to_vec()).or_insert_with(|| {
            let output = Command::new(env!("CARGO_BIN_EXE_recode"))
                .args(path)
                .arg("--help")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", "/nonexistent")
                .output()
                .unwrap();
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        })
    }

    /// The subcommand names and aliases under `path`.
    fn subcommands(&mut self, path: &[String]) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        let mut listing = false;
        for line in self.help(path).lines() {
            if line.trim() == "Commands:" {
                listing = true;
                continue;
            }
            if !listing {
                continue;
            }
            let Some(entry) = line
                .strip_prefix("  ")
                .filter(|rest| !rest.starts_with(' '))
            else {
                if !line.starts_with(' ') {
                    listing = false;
                }
                continue;
            };
            if let Some(name) = entry.split_whitespace().next() {
                names.insert(name.to_owned());
            }
            if let Some((_, aliases)) = entry
                .rsplit_once("[alias: ")
                .or(entry.rsplit_once("[aliases: "))
            {
                for alias in aliases.trim_end_matches(']').split(',') {
                    names.insert(alias.trim().to_owned());
                }
            }
        }
        names
    }

    fn flags(&mut self, path: &[String]) -> BTreeSet<String> {
        long_flags(self.help(path))
    }
}

/// `--name` tokens in `text`, without any `=value` or trailing punctuation.
fn long_flags(text: &str) -> BTreeSet<String> {
    let mut flags = BTreeSet::new();
    let mut rest = text;
    while let Some(start) = rest.find("--") {
        let before = rest[..start].chars().next_back();
        let tail = &rest[start + 2..];
        let len = tail
            .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
            .unwrap_or(tail.len());
        let name = &tail[..len];
        let starts_word = before.is_none_or(|c| !(c.is_alphanumeric() || c == '-'));
        if starts_word && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) {
            flags.insert(format!("--{name}"));
        }
        rest = &tail[len..];
    }
    flags
}

/// The words after `recode` when `candidate` is a `recode` command.
fn recode_words(candidate: &str) -> Option<Vec<String>> {
    let mut words = candidate
        .trim()
        .trim_start_matches("$ ")
        .split_whitespace()
        .peekable();
    while words.peek().is_some_and(|word| {
        word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
        })
    }) {
        words.next();
    }
    let first = words.next()?;
    (first == "recode" || first.ends_with("/recode")).then(|| words.map(str::to_owned).collect())
}

/// Each `recode` command in a Markdown file, with its line number.
fn commands_in(text: &str) -> Vec<(usize, Vec<String>)> {
    let mut found = Vec::new();
    let mut fenced = false;
    let mut joined = String::new();
    let mut joined_from = 0;
    for (index, line) in text.lines().enumerate() {
        if line.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            if joined.is_empty() {
                joined_from = index + 1;
            }
            let without_comment = line.split(" #").next().unwrap_or(line);
            match without_comment.trim_end().strip_suffix('\\') {
                Some(start) => {
                    joined.push_str(start);
                    joined.push(' ');
                }
                None => {
                    joined.push_str(without_comment);
                    if let Some(words) = recode_words(&joined) {
                        found.push((joined_from, words));
                    }
                    joined.clear();
                }
            }
            continue;
        }
        for (i, span) in line.split('`').enumerate() {
            if i % 2 == 1
                && let Some(words) = recode_words(span)
            {
                found.push((index + 1, words));
            }
        }
    }
    found
}

fn doc_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(root.join("docs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .collect();
    files.sort();
    files.insert(0, root.join("README.md"));
    files
}

#[test]
fn every_flag_in_a_documented_recode_command_is_one_the_command_accepts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut cli = Cli::default();
    let mut unknown = Vec::new();
    let mut checked = 0;
    for file in doc_files(&root) {
        let shown = file
            .strip_prefix(&root)
            .unwrap_or(&file)
            .display()
            .to_string();
        for (line, words) in commands_in(&fs::read_to_string(&file).unwrap()) {
            let mut path: Vec<String> = Vec::new();
            for word in words.iter().take_while(|word| !word.starts_with('-')) {
                if !cli.subcommands(&path).contains(word) {
                    break;
                }
                path.push(word.clone());
            }
            let mut known = BTreeSet::new();
            for depth in 0..=path.len() {
                known.extend(cli.flags(&path[..depth]));
            }
            for flag in long_flags(&words.join(" ")) {
                checked += 1;
                if !known.contains(&flag) {
                    unknown.push(format!(
                        "{shown}:{line}: `{}` has no {flag}",
                        ["recode".to_owned()]
                            .iter()
                            .chain(&path)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" ")
                    ));
                }
            }
        }
    }
    assert!(
        checked > 100,
        "only {checked} flags were found; the doc scan is broken"
    );
    assert!(unknown.is_empty(), "{}", unknown.join("\n"));
}

#[test]
fn commands_are_found_in_code_blocks_spans_and_continued_lines() {
    let text = "Run `recode --doctor` or `ls --all`.\n```sh\n$ RECODE_HOME=/x recode mcp list \\\n  --json  # comment --not-a-flag\ncargo test --workspace\n```\n";

    let found = commands_in(text);

    assert_eq!(found[0], (1, vec!["--doctor".to_owned()]));
    assert_eq!(found[1].0, 3);
    assert_eq!(
        long_flags(&found[1].1.join(" ")),
        BTreeSet::from(["--json".to_owned()])
    );
    assert_eq!(found.len(), 2);
}

/// Sentences that were wrong about the permission mode of someone who has chosen none, in lower case
/// and without backticks. `safe_default.rs` tests the mode itself, which is `workspace`.
const WRONG_DEFAULTS: [&str; 15] = [
    "default ask mode",
    "the default ask",
    "ask, the default",
    "ask (the default",
    "(ask and required",
    "default gate mode is free",
    "default gate mode is ask",
    "in ask permission mode",
    "starts at guarded",
    "asks before changes and commands",
    "by default it asks before each change",
    "then ask: each",
    "then ask and required",
    "has not chosen a mode is asked",
    "runs default to ask",
];

/// `text` in lower case and on one line, without backticks and the marks of a comment.
fn plain(text: &str) -> String {
    let lines = text.lines().map(|line| {
        let line = line.trim_start();
        let comment = ["//!", "///", "//"]
            .iter()
            .find_map(|mark| line.strip_prefix(mark));
        comment.unwrap_or(line)
    });
    let words: Vec<&str> = lines.flat_map(str::split_whitespace).collect();
    words.join(" ").replace('`', "").to_lowercase()
}

fn assert_no_wrong_default(text: &str, place: &str) {
    let text = plain(text);
    for wrong in WRONG_DEFAULTS {
        assert!(!text.contains(wrong), "{place}: \"{wrong}\"");
    }
}

fn rust_files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|kind| kind == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn help_page_and_documents_name_the_default_permission_mode() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let help = Cli::default()
        .help(&[])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        help.contains("Permissions: workspace (the default"),
        "{help}"
    );
    assert!(
        help.contains("required (fail closed; the default)"),
        "{help}"
    );

    let page = fs::read_to_string(root.join("crates/recode-server/ui/index.html")).unwrap();
    let (before, _) = page.split_once("perm-tier-tag\">Default<").unwrap();
    let (_, option) = before.rsplit_once("data-gate=\"").unwrap();
    assert!(option.starts_with("workspace\""), "{option}");

    let mut texts = doc_files(&root);
    texts.push(root.join("SECURITY.md"));
    for path in texts {
        let text = fs::read_to_string(&path).unwrap();
        assert_no_wrong_default(&text, &path.display().to_string());
    }
}

/// The list of flags in ACP.md said `ask`, and so did `recode acp --help`: the main help page and the
/// sentences above do not reach a table, the help of another command or a comment.
#[test]
fn tables_other_help_pages_and_comments_name_no_other_default_permission_mode() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut rows = 0;
    for path in doc_files(&root) {
        for line in fs::read_to_string(&path).unwrap().lines() {
            if let Some(cells) = line.strip_prefix("| `--gate` |") {
                rows += 1;
                assert!(
                    cells.starts_with(" `workspace` |"),
                    "{}: {line}",
                    path.display()
                );
            }
        }
    }
    assert!(rows > 0, "no table of flags has `--gate`");

    let mut cli = Cli::default();
    let mut pages = 0;
    for command in cli.subcommands(&[]) {
        if cli.flags(std::slice::from_ref(&command)).contains("--gate") {
            pages += 1;
            let help = cli.help(std::slice::from_ref(&command)).to_owned();
            assert_no_wrong_default(&help, &format!("recode {command} --help"));
            let help = plain(&help);
            let names_it = ["then workspace", "workspace (the default"];
            assert!(names_it.iter().any(|name| help.contains(name)), "{help}");
        }
    }
    assert!(pages > 0, "no other command has `--gate`");

    let mut sources = Vec::new();
    for entry in fs::read_dir(root.join("crates")).unwrap() {
        let source = entry.unwrap().path().join("src");
        if source.is_dir() {
            rust_files(&source, &mut sources);
        }
    }
    assert!(sources.len() > 100, "only {} files", sources.len());
    for path in sources {
        let text = fs::read_to_string(&path).unwrap();
        assert_no_wrong_default(&text, &path.display().to_string());
    }
}
