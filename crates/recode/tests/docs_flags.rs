//! Every `recode` command written in the docs uses only flags that the command's own `--help`
//! lists, so a flag that is renamed or removed can't stay documented.
//!
//! Limits: commands are found in fenced code lines (with `\` continuations joined) and in inline
//! code spans that start with `recode`, after any `$ ` prompt and `NAME=value` settings. Only
//! long flags are checked, not their values, and a flag is accepted when the help of the
//! command or of any command above it lists it. Subcommands are read from the help's
//! `Commands:` list, aliases included.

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
