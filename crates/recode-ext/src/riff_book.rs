//! The riffs on disk and the built-in ones as one book: get a riff or one of its sections, work
//! out what else it needs, and say which riffs fit a request.
//!
//! A riff can say more about itself in its `metadata` map, whose values are plain text, so a
//! `SKILL.md` that uses these keys is still an ordinary skill file for every other tool:
//!
//! | Key | Meaning |
//! | --- | --- |
//! | `recode-triggers` | Phrases that mean a request fits this riff, separated by `;`. |
//! | `recode-sections` | `name: phrases \| name: phrases`: which section fits which part of a request. |
//! | `recode-uses` | Riffs (`design`) or sections (`design/type`) that load together with this one. |
//!
//! A trigger is a word or a phrase. `a + b` means both, anywhere in the request. `!word` is a word
//! clear enough to count by itself. `-phrase` rules the riff out.
//!
//! Sections are the Markdown files directly in the riff's `sections/` or `references/` folder,
//! named without `.md`. The section `models` is special: only the part for the model in use is
//! ever loaded ([`RiffBook::model_notes`]). A line `{{section:name}}` in that part brings the section
//! in for those models ([`RiffBook::sections_for_model`]).
//!
//! A riff with `disable-model-invocation: true` in its front matter, a key other tools know too, is
//! started by the person and never by the model ([`typed_only`]). It still fits requests, so that the
//! person can be told of it.
//!
//! # Limits
//!
//! - Matching looks for words, not meaning. It misses a request that says the same thing in words
//!   the riff does not list, and it only suggests: the model or the person decides.
//! - A riff that came with the project is reached only by typing its name ([`Reach::Typed`]). It is
//!   never matched to a request, loaded by the model, or pulled in by another riff.
//! - A riff may pull in others at most four levels deep. A riff that is named twice, or in a
//!   circle, loads once.

use crate::builtin_riffs::{BUILTIN_RIFFS, BuiltinRiff, builtin};
use crate::riffs::{self, Riff, RiffError, RiffSet, RiffSource};
use crate::{frontmatter, fsutil};
use recode_core::paths::Dirs;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// How deep `recode-uses` may go.
pub const MAX_USES_DEPTH: usize = 4;
/// The largest section file.
const MAX_SECTION_BYTES: u64 = 64 * 1024;
const MAX_SECTIONS: usize = 40;
/// How much of a request is looked at when matching.
const MAX_MATCH_CHARS: usize = 4_000;
/// What a request must score for a riff to fit it: one clear phrase, or two single words.
const ENOUGH: u32 = 2;
/// The section that holds advice per model.
const MODELS: &str = "models";

/// Who is asking for a riff, which decides whether project riffs count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The person typed the riff's name: their own riffs, then the project's, then built-in ones.
    Typed,
    /// The model asked: the person's own riffs, then built-in ones, without those that only the
    /// person may start.
    Model,
    /// A riff in use brings it in, or a request is matched: the same, with those.
    Used,
}

/// Whether only the person may start this riff.
pub fn typed_only(riff: &Riff) -> bool {
    match riff.extra.get("disable-model-invocation") {
        Some(Value::Bool(yes)) => *yes,
        Some(Value::String(text)) => text.trim().eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// A riff that fits a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fit {
    pub name: String,
    pub score: u32,
    /// The phrases that were found.
    pub found: Vec<String>,
    /// The sections that fit.
    pub sections: Vec<String>,
    /// Only the person may start it ([`typed_only`]).
    pub typed_only: bool,
}

/// The body of a riff, or one of its sections, that belongs in the conversation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartName {
    pub riff: String,
    pub section: Option<String>,
}

impl std::fmt::Display for PartName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.section {
            Some(section) => write!(f, "{}/{section}", self.riff),
            None => f.write_str(&self.riff),
        }
    }
}

/// What to load for a riff, in order, and what it names that does not exist.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadPlan {
    pub parts: Vec<PartName>,
    pub missing: Vec<String>,
}

/// Every riff that can be used in one project.
#[derive(Clone, Debug, Default)]
pub struct RiffBook {
    set: RiffSet,
    builtin: Vec<Riff>,
}

impl RiffBook {
    /// Blocking: walks the riff folders. `with_builtin` adds the riffs that come with Recodeing.
    pub fn open(
        dirs: &Dirs,
        project_root: Option<&Path>,
        extra_dirs: &[String],
        with_builtin: bool,
    ) -> Self {
        RiffBook {
            set: riffs::discover(dirs, project_root, extra_dirs),
            builtin: if with_builtin {
                BUILTIN_RIFFS.iter().filter_map(BuiltinRiff::riff).collect()
            } else {
                Vec::new()
            },
        }
    }

    /// The riffs on disk, with what was hidden or skipped.
    pub fn on_disk(&self) -> &RiffSet {
        &self.set
    }

    pub fn get(&self, name: &str, reach: Reach) -> Option<&Riff> {
        self.set
            .get(name)
            .filter(|riff| reach == Reach::Typed || riff.source.is_own())
            .or_else(|| self.builtin.iter().find(|riff| riff.name == name))
            // Last, so that a built-in riff never stands in for the person's own of that name.
            .filter(|riff| reach != Reach::Model || !typed_only(riff))
    }

    /// Every riff this reach can use, sorted by name.
    pub fn all(&self, reach: Reach) -> Vec<&Riff> {
        let names: BTreeSet<&str> = self
            .set
            .riffs
            .iter()
            .chain(&self.builtin)
            .map(|riff| riff.name.as_str())
            .collect();
        names
            .into_iter()
            .filter_map(|name| self.get(name, reach))
            .collect()
    }

    /// The names of a riff's sections, sorted, without the per-model advice.
    pub fn sections(&self, riff: &Riff) -> Vec<String> {
        let mut names: Vec<String> = if riff.source == RiffSource::Builtin {
            builtin(&riff.name)
                .map(|riff| riff.sections)
                .unwrap_or_default()
                .iter()
                .map(|(name, _)| (*name).to_string())
                .collect()
        } else {
            let mut found: Vec<String> = section_folders(riff)
                .iter()
                .filter_map(|folder| std::fs::read_dir(folder).ok())
                .flatten()
                .filter_map(Result::ok)
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter_map(|file| file.strip_suffix(".md").map(str::to_string))
                .filter(|name| riffs::valid_riff_name(name))
                .collect();
            found.sort();
            found.dedup();
            found
        };
        names.retain(|name| name != MODELS);
        names.truncate(MAX_SECTIONS);
        names
    }

    /// The text of a riff (`section` is `None`) or of one of its sections. Reads one file for a
    /// riff on disk.
    pub fn text(
        &self,
        part: &PartName,
        arguments: Option<&str>,
        reach: Reach,
    ) -> Result<String, RiffError> {
        let riff = self
            .get(&part.riff, reach)
            .ok_or_else(|| RiffError::NotFound {
                name: part.riff.clone(),
            })?;
        let Some(section) = &part.section else {
            if riff.source == RiffSource::Builtin {
                let split = builtin(&riff.name).and_then(|own| frontmatter::split(own.skill));
                let body = split.map(|split| split.body).unwrap_or_default();
                return Ok(riffs::fill_body(body, &riff.dir, arguments));
            }
            return riffs::load(riff, arguments).map(|loaded| loaded.render());
        };
        self.section_text(riff, section)?
            .ok_or_else(|| RiffError::NotFound {
                name: part.to_string(),
            })
    }

    fn section_text(&self, riff: &Riff, section: &str) -> Result<Option<String>, RiffError> {
        if !riffs::valid_riff_name(section) {
            return Ok(None);
        }
        if riff.source == RiffSource::Builtin {
            return Ok(builtin(&riff.name)
                .and_then(|own| own.section(section))
                .map(|text| text.trim().to_string()));
        }
        for folder in section_folders(riff) {
            let path = folder.join(format!("{section}.md"));
            if !path.is_file() {
                continue;
            }
            let bad = |message: String| RiffError::Malformed {
                path: path.clone(),
                message,
            };
            if riff.source.is_project()
                && !fsutil::canonical(&path).starts_with(fsutil::canonical(&riff.dir))
            {
                return Err(bad(
                    "the section is a link to somewhere outside the riff".into()
                ));
            }
            return match fsutil::read_text(&path, MAX_SECTION_BYTES) {
                Ok(read) if read.truncated => {
                    Err(bad("the section is larger than 64 KiB".to_string()))
                }
                Ok(read) => Ok(Some(
                    read.text
                        .trim()
                        .replace("{baseDir}", &riff.dir.display().to_string()),
                )),
                Err(_) => Err(bad("the section could not be read as text".to_string())),
            };
        }
        Ok(None)
    }

    /// The sections that the notes for this model bring in, written `{{section:name}}`. This is how
    /// a riff gives one model a tool and another a guide, without either paying for both.
    pub fn sections_for_model(&self, riff: &Riff, model: &str) -> Vec<String> {
        let notes = self.model_notes(riff, model).unwrap_or_default();
        let known = self.sections(riff);
        notes
            .split("{{section:")
            .skip(1)
            .filter_map(|rest| rest.split_once("}}"))
            .map(|(name, _)| name.trim().to_string())
            .filter(|name| known.contains(name))
            .collect()
    }

    /// The part of the riff's `models` section for this model: the one under the heading that is
    /// the longest beginning of the model's name, or under `## *`.
    pub fn model_notes(&self, riff: &Riff, model: &str) -> Option<String> {
        let text = self.section_text(riff, MODELS).ok().flatten()?;
        // A gateway may write `anthropic/claude-opus-5-6`.
        let model = model.rsplit('/').next().unwrap_or(model);
        let mut best: Option<(usize, String)> = None;
        for block in format!("\n{text}").split("\n## ").skip(1) {
            let (heading, body) = block.split_once('\n').unwrap_or((block, ""));
            for name in heading.split(',').map(str::trim) {
                let fits = if name == "*" {
                    Some(0)
                } else {
                    model.starts_with(name).then_some(name.len())
                };
                if let Some(length) = fits
                    && best.as_ref().is_none_or(|(longest, _)| length > *longest)
                {
                    best = Some((length, body.trim().to_string()));
                }
            }
        }
        best.map(|(_, body)| body).filter(|body| !body.is_empty())
    }

    /// The riff, the sections asked for, and everything `recode-uses` brings in.
    pub fn plan(
        &self,
        name: &str,
        sections: &[String],
        reach: Reach,
    ) -> Result<LoadPlan, RiffError> {
        let riff = self.get(name, reach).ok_or_else(|| RiffError::NotFound {
            name: name.to_string(),
        })?;
        let mut plan = LoadPlan::default();
        plan.parts.push(PartName {
            riff: name.to_string(),
            section: None,
        });
        self.add_uses(riff, 1, &mut plan)?;
        for section in sections {
            let part = PartName {
                riff: name.to_string(),
                section: Some(section.clone()),
            };
            self.add(part, reach, &mut plan);
        }
        Ok(plan)
    }

    fn add(&self, part: PartName, reach: Reach, plan: &mut LoadPlan) -> bool {
        if plan.parts.contains(&part) {
            return false;
        }
        let known = self.get(&part.riff, reach).is_some_and(|riff| {
            part.section
                .as_ref()
                .is_none_or(|section| self.sections(riff).contains(section))
        });
        if known {
            plan.parts.push(part);
        } else if !plan.missing.contains(&part.to_string()) {
            plan.missing.push(part.to_string());
        }
        known
    }

    fn add_uses(&self, riff: &Riff, depth: usize, plan: &mut LoadPlan) -> Result<(), RiffError> {
        for used in metadata(riff, "recode-uses").split([' ', ',', ';', '\n']) {
            if used.is_empty() {
                continue;
            }
            if depth > MAX_USES_DEPTH {
                return Err(RiffError::Malformed {
                    path: riff.file.clone(),
                    message: format!("riffs use each other more than {MAX_USES_DEPTH} levels deep"),
                });
            }
            let part = match used.split_once('/') {
                Some((riff, section)) => PartName {
                    riff: riff.to_string(),
                    section: Some(section.to_string()),
                },
                None => PartName {
                    riff: used.to_string(),
                    section: None,
                },
            };
            let whole = part.section.is_none();
            if self.add(part, Reach::Used, plan)
                && whole
                && let Some(next) = self.get(used, Reach::Used)
            {
                self.add_uses(next, depth + 1, plan)?;
            }
        }
        Ok(())
    }

    /// The riffs that fit a request, best first, at most `limit`.
    pub fn fitting(&self, request: &str, limit: usize) -> Vec<Fit> {
        let words = Words::of(request);
        let mut fits: Vec<Fit> = self
            .all(Reach::Used)
            .into_iter()
            .filter_map(|riff| {
                let mut triggers = metadata(riff, "recode-triggers");
                if triggers.is_empty() {
                    triggers = riff.name.replace('-', " ");
                }
                let (score, found) = words.score(&triggers);
                (score >= ENOUGH).then(|| Fit {
                    name: riff.name.clone(),
                    score,
                    found,
                    sections: self.sections_for(riff, &words),
                    typed_only: typed_only(riff),
                })
            })
            .collect();
        fits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
        fits.truncate(limit);
        fits
    }

    /// The sections of one riff that fit a request.
    pub fn fitting_sections(&self, riff: &Riff, request: &str) -> Vec<String> {
        self.sections_for(riff, &Words::of(request))
    }

    fn sections_for(&self, riff: &Riff, words: &Words) -> Vec<String> {
        let known = self.sections(riff);
        metadata(riff, "recode-sections")
            .split('|')
            .filter_map(|entry| entry.split_once(':'))
            .filter(|(_, triggers)| words.score(triggers).0 > 0)
            .map(|(name, _)| name.trim().to_string())
            .filter(|name| known.contains(name))
            .collect()
    }
}

fn section_folders(riff: &Riff) -> [PathBuf; 2] {
    [riff.dir.join("sections"), riff.dir.join("references")]
}

/// A text value from the `metadata` map; empty when it is missing or not text.
fn metadata(riff: &Riff, key: &str) -> String {
    riff.metadata
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The words of a request, in order, without code.
struct Words(Vec<String>);

impl Words {
    fn of(request: &str) -> Self {
        let mut in_code = false;
        let mut words = Vec::new();
        let start: String = request.chars().take(MAX_MATCH_CHARS).collect();
        for line in start.lines() {
            if line.trim_start().starts_with("```") {
                in_code = !in_code;
                continue;
            }
            if !in_code {
                words.extend(plain_words(line));
                // A phrase does not run on into the next line.
                words.push(String::new());
            }
        }
        Words(words)
    }

    fn has(&self, phrase: &[String]) -> bool {
        !phrase.is_empty() && self.0.windows(phrase.len()).any(|window| window == phrase)
    }

    /// How well a list of triggers fits, and which ones were found.
    fn score(&self, triggers: &str) -> (u32, Vec<String>) {
        let mut score = 0;
        let mut found = Vec::new();
        for trigger in triggers.split([';', '\n']).map(str::trim) {
            if let Some(phrase) = trigger.strip_prefix('-') {
                if self.has(&plain_words(phrase)) {
                    return (0, Vec::new());
                }
                continue;
            }
            let (clear, phrase) = match trigger.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, trigger),
            };
            let all: Vec<Vec<String>> = phrase.split(" + ").map(plain_words).collect();
            if all.iter().all(|phrase| self.has(phrase)) {
                let words: usize = all.iter().map(Vec::len).sum();
                score += if clear || words > 1 { 2 } else { 1 };
                found.push(phrase.to_string());
            }
        }
        (score, found)
    }
}

/// Lowercase words with a plural `s` removed, so `charts` and `chart` are the same.
fn plain_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| {
            let word = word.to_lowercase();
            match word.strip_suffix('s') {
                Some(one) if one.len() > 2 && !one.ends_with(['s', 'u', 'i']) => one.to_string(),
                _ => word,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrases_words_and_vetoes_score_as_described() {
        let words = Words::of("Make bar charts of the latency data,\nthen a landing page.");
        assert_eq!(words.score("bar chart; landing page").0, 4);
        assert_eq!(words.score("chart").0, 1);
        assert_eq!(words.score("latency + page").0, 2);
        assert_eq!(words.score("latency + poster").0, 0);
        assert_eq!(words.score("!latency").0, 2);
        assert_eq!(words.score("bar chart; -landing page").0, 0);
        assert_eq!(words.score("data then").0, 0, "phrases stop at a line end");
        assert_eq!(
            Words::of("```\nbar chart\n```\nfix it")
                .score("bar chart")
                .0,
            0
        );
        assert_eq!(
            plain_words("Status class buses"),
            ["status", "class", "buse"]
        );
    }
}
