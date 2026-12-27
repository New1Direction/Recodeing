//! Every model that a program or a page names is in one of the lists of `recode_llm::offers` or in the
//! price table, `recode_llm::caps`. A menu with a model of its own, or a default that no list has, fails.
//!
//! It reads source text: the crates without their tests, and the pages. Limits: it knows a model by the
//! names below, so one from another maker is not seen, and neither is a name put together while running.

use recode_llm::connect::Choice;
use recode_llm::{caps, offers};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// How the models named here start: a maker's word and a version, or a size.
const FAMILIES: [&str; 13] = [
    "claude-opus-",
    "claude-sonnet-",
    "claude-haiku-",
    "claude-fable-",
    "gpt-",
    "gemini-",
    "grok-",
    "deepseek-",
    "qwen2",
    "qwen3",
    "llama3",
    "fable-",
    "o3",
];

/// Words that start like a model and are none, or name a family for a comparison.
const NOT_MODELS: [&str; 12] = [
    "claude-opus-",
    "claude-sonnet-",
    "claude-haiku-",
    "claude-fable-",
    "gemini-agent",
    "gemini-plan",
    "gemini-cli",
    "gemini-image",
    "gpt-image",
    "deepseek-ai",
    "deepseek-key",
    "deepseek-v",
];

/// Names that no list holds, each with the reason.
const KNOWN_OUTSIDE: [(&str, &str); 5] = [
    (
        "crates/recode-llm/src/anthropic.rs",
        "examples for the rule that compares the model asked for with the one that answered",
    ),
    (
        "crates/recode-studio/src/image.rs",
        "the model that draws pictures, on an API of its own; it holds no conversation",
    ),
    (
        "crates/recode-server/ui/src/browser_key.ts",
        "what the page used to start with, so that a key saved with it moves on",
    ),
    ("crates/recode-server/ui/webgpu.js", "the same, built"),
    (
        "crates/recode-core/src/config.rs",
        "examples of names a person adds themselves",
    ),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn files(folder: &Path, endings: &[&str], found: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().unwrap().to_str().unwrap();
        if path.is_dir() {
            if !["tests", "node_modules", "riffs"].contains(&name) {
                files(&path, endings, found);
            }
        } else if endings.iter().any(|ending| name.ends_with(ending))
            && !name.ends_with("_tests.rs")
            && !["tests.rs", "testkit.rs"].contains(&name)
        {
            found.push(path);
        }
    }
}

/// The source without its test module: everything from `#[cfg(test)]` on a module that is written out.
fn without_tests(text: &str) -> &str {
    let end = text
        .match_indices("#[cfg(test)]\nmod ")
        .find(|(at, _)| {
            text[*at..]
                .lines()
                .nth(1)
                .is_some_and(|line| line.ends_with('{'))
        })
        .map_or(text.len(), |(at, _)| at);
    &text[..end]
}

/// The words of `text` that are written like a model, without a `connection::` in front.
fn model_names(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || "-_.:/".contains(c)))
        .map(|word| word.trim_matches(|c: char| ".:/-_".contains(c)))
        .map(|word| word.rsplit("::").next().unwrap_or(word))
        .filter(|word| {
            let name = word.rsplit('/').next().unwrap();
            FAMILIES.iter().any(|family| name.starts_with(family))
                && name.contains(|c: char| c.is_ascii_digit())
                && !name.ends_with(".rs")
                && !name.ends_with(".md")
                && !NOT_MODELS
                    .iter()
                    .any(|word| name == *word || name.starts_with(&format!("{word}-")))
        })
        .map(str::to_owned)
        .collect()
}

/// Whether a list has `name`, written alone, as `connection/model` or as OpenRouter's `vendor/model`.
fn is_listed(name: &str) -> bool {
    let alone = |model: &str| {
        caps::lookup(model).is_some()
            || offers::OFFERS.iter().any(|offer| offer.model == model)
            || offers::AGENT_CLIS
                .iter()
                .any(|cli| cli.models.contains(&model))
            || offers::BROWSER_KEYS
                .iter()
                .any(|(_, known)| *known == model)
            || offers::OLLAMA_PULLS.contains(&model)
            || Choice::ALL
                .iter()
                .any(|choice| offers::bench_model(*choice) == Some(model))
    };
    alone(name)
        || name.split_once('/').is_some_and(|(connection, model)| {
            Choice::parse(connection).is_some_and(|choice| {
                offers::offers(choice).any(|offer| offer.model == model)
                    || caps::lookup(model).is_some()
            })
        })
}

#[test]
fn every_model_a_program_or_a_page_names_is_in_the_table() {
    let root = root();
    let mut sources = Vec::new();
    for name in std::fs::read_dir(root.join("crates")).unwrap() {
        let source = name.unwrap().path().join("src");
        if source.is_dir() {
            files(&source, &[".rs"], &mut sources);
        }
    }
    let ui = root.join("crates/recode-server/ui");
    files(&ui, &[".js", ".ts", ".html"], &mut sources);
    assert!(
        sources.len() > 300,
        "only {} files were found",
        sources.len()
    );

    let mut unknown = Vec::new();
    let mut outside = BTreeSet::new();
    let mut named = 0;
    for path in sources {
        let shown = path.strip_prefix(&root).unwrap().display().to_string();
        let text = std::fs::read_to_string(&path).unwrap();
        for name in model_names(without_tests(&text)) {
            named += 1;
            if is_listed(&name) {
                continue;
            }
            match KNOWN_OUTSIDE.iter().find(|(file, _)| *file == shown) {
                Some((file, _)) => {
                    outside.insert(*file);
                }
                None => unknown.push(format!("{shown}: {name}")),
            }
        }
    }
    assert!(named > 100, "only {named} names were found");
    assert!(
        unknown.is_empty(),
        "these models are in no list of crates/recode-llm/src/offers.rs and have no row in caps.rs. Add \
         a row, or read the list instead of naming the model:\n{}",
        unknown.join("\n")
    );
    for (file, why) in KNOWN_OUTSIDE {
        assert!(
            outside.contains(file),
            "{file} names no model outside the lists any more ({why}): drop its row"
        );
    }
}

// The page starts its own chat without the server, so it cannot ask for these.
#[test]
fn the_page_starts_its_own_chat_with_the_models_of_the_table() {
    let ui = root().join("crates/recode-server/ui");
    let source = std::fs::read_to_string(ui.join("src/browser_key.ts")).unwrap();
    let from = source.find("export const FIRST_MODELS").unwrap();
    let list = &source[from..];
    let list = &list[..list.find("};").unwrap()];
    for (provider, model) in offers::BROWSER_KEYS {
        let row = format!("{provider}: \"{model}\"");
        assert!(list.contains(&row), "browser_key.ts has not `{row}`");
    }
}
