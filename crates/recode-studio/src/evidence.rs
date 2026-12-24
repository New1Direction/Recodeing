//! Checking research: is each quote really in its source, does each number come from a quote or
//! from arithmetic that works out, is every disagreement dealt with, and does the report say only
//! what was found?
//!
//! The procedure this serves (primary sources, exact quotes for numbers, conflicts said out loud,
//! an "unresolved" section) follows the `deep-research` skill of google-gemini/demolab, Apache
//! License 2.0, Copyright 2026 Google LLC. That skill asks the model to check itself; this checks.
//!
//! # Limits
//!
//! A quote that is in its source can still be out of context, and a source can be wrong. Numbers
//! are matched as written, with units ignored, so "3 of 4" and "75%" do not match. Text in images
//! and PDFs is not read.

mod numbers;

use recode_core::Coded;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub use numbers::{calculate, numbers_in};

pub const MAX_CLAIMS: usize = 200;
/// Percentages and unit conversions need no source.
const CONSTANTS: [f64; 9] = [100.0, 1000.0, 1024.0, 1e6, 1e9, 24.0, 60.0, 365.0, 3600.0];

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the evidence file is not valid: {0}")]
pub struct EvidenceError(pub String);

impl Coded for EvidenceError {
    fn code(&self) -> &'static str {
        "evidence_file"
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// The people who did, measured or decided it: a paper, a filing, a specification, raw data.
    Primary,
    /// Someone reporting on a primary source.
    #[default]
    Secondary,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// Cited as `[id]` in the report.
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub url: String,
    /// The text that was read, as a file in the project.
    pub file: String,
    #[serde(default)]
    pub kind: SourceKind,
    #[serde(default)]
    pub published: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Quote {
    pub source: String,
    /// The exact words.
    pub quote: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    #[default]
    Medium,
    Low,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub support: Vec<Quote>,
    /// Quotes that say otherwise.
    #[serde(default)]
    pub against: Vec<Quote>,
    /// Arithmetic behind a number no source states, such as `(120 - 90) / 120 * 100 = 25`.
    #[serde(default)]
    pub calculation: String,
    /// Claims about the same quantity share a topic, so different values are noticed.
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub value: Option<f64>,
    #[serde(default)]
    pub confidence: Confidence,
    /// Why one side of a disagreement was preferred, or that it is still open.
    #[serde(default)]
    pub resolution: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub question: String,
    pub sources: Vec<Source>,
    pub claims: Vec<Claim>,
    /// What could not be settled.
    #[serde(default)]
    pub open: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Verdict {
    pub quotes_found: usize,
    pub quotes_total: usize,
    /// Must be fixed before the report can be trusted.
    pub problems: Vec<String>,
    pub notes: Vec<String>,
}

impl Verdict {
    pub fn passed(&self) -> bool {
        self.problems.is_empty()
    }
}

/// Text with the differences that do not matter taken out: spacing, case, quote marks, dashes,
/// Markdown emphasis and soft hyphens.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let c = match c {
            '\u{2018}' | '\u{2019}' | '\u{2032}' => '\'',
            '\u{201c}' | '\u{201d}' | '\u{2033}' => '"',
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            '\u{ad}' | '\u{200b}' | '\u{feff}' | '*' | '_' | '`' | '\\' => continue,
            c if c.is_whitespace() => ' ',
            c => c,
        };
        if c == ' ' && out.ends_with(' ') {
            continue;
        }
        out.extend(c.to_lowercase());
    }
    out.trim().to_string()
}

/// Whether `source` (already [`plain`]) contains the quote. `...` in a quote stands for left out
/// words; the parts must follow in order.
fn contains(source: &str, quote: &str) -> bool {
    let quote = plain(quote).replace('\u{2026}', "...");
    let parts: Vec<&str> = quote
        .split("...")
        .map(|part| part.trim().trim_matches('"'))
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() || parts.iter().any(|part| part.len() < 3) {
        return false;
    }
    let mut from = 0;
    parts.iter().all(|part| match source[from..].find(part) {
        Some(at) => {
            from += at + part.len();
            true
        }
        None => false,
    })
}

/// Whether the text of a source has the exact words of a quote, apart from spacing, case and
/// punctuation marks that differ between copies.
pub fn has_quote(source: &str, quote: &str) -> bool {
    contains(&plain(source), quote)
}

/// The stretch of the source most like a quote that was not found, to help correct it.
fn nearest(source: &str, quote: &str) -> Option<String> {
    let quote = plain(quote);
    let wanted: BTreeSet<&str> = quote.split(' ').filter(|word| word.len() > 3).collect();
    let words: Vec<&str> = source.split(' ').collect();
    let span = quote.split(' ').count().clamp(4, 60);
    if wanted.is_empty() || words.is_empty() {
        return None;
    }
    let (score, at) = (0..words.len())
        .step_by((span / 4).max(1))
        .map(|at| {
            let window: BTreeSet<&str> = words[at..words.len().min(at + span)]
                .iter()
                .copied()
                .collect();
            (wanted.intersection(&window).count(), at)
        })
        .max_by_key(|(score, at)| (*score, std::cmp::Reverse(*at)))?;
    (score * 2 >= wanted.len()).then(|| words[at..words.len().min(at + span)].join(" "))
}

/// Checks the evidence against the texts of its sources, by source id, and the report if given.
pub fn check(
    evidence: &Evidence,
    texts: &BTreeMap<String, String>,
    report: Option<&str>,
) -> Result<Verdict, EvidenceError> {
    if evidence.claims.len() > MAX_CLAIMS || evidence.claims.is_empty() {
        return Err(EvidenceError(format!(
            "{} claims; 1 to {MAX_CLAIMS} can be checked",
            evidence.claims.len()
        )));
    }
    let mut ids = BTreeSet::new();
    for source in &evidence.sources {
        if source.id.is_empty()
            || !source
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
            || !ids.insert(source.id.as_str())
        {
            return Err(EvidenceError(format!(
                "`{}` is not a usable source id",
                source.id
            )));
        }
    }
    let plain_texts: BTreeMap<&str, String> = texts
        .iter()
        .map(|(id, text)| (id.as_str(), plain(text)))
        .collect();
    let mut verdict = Verdict::default();
    let kind = |id: &str| {
        evidence
            .sources
            .iter()
            .find(|source| source.id == id)
            .map(|source| source.kind)
    };
    let mut known: Vec<f64> = Vec::new();
    for claim in &evidence.claims {
        let name = &claim.id;
        let mut good: BTreeSet<&str> = BTreeSet::new();
        let mut quoted: Vec<f64> = Vec::new();
        for (quote, supports) in claim
            .support
            .iter()
            .map(|q| (q, true))
            .chain(claim.against.iter().map(|q| (q, false)))
        {
            verdict.quotes_total += 1;
            let Some(text) = plain_texts.get(quote.source.as_str()) else {
                verdict.problems.push(format!(
                    "{name}: source `{}` is not listed or could not be read",
                    quote.source
                ));
                continue;
            };
            if contains(text, &quote.quote) {
                verdict.quotes_found += 1;
                quoted.extend(numbers_in(&quote.quote));
                if supports {
                    good.insert(&quote.source);
                }
            } else {
                let near = nearest(text, &quote.quote)
                    .map(|near| format!(". Closest text there: \"{near}\""))
                    .unwrap_or_default();
                verdict.problems.push(format!(
                    "{name}: this quote is not in {}: \"{}\"{near}",
                    quote.source, quote.quote
                ));
            }
        }
        let mut own = quoted.clone();
        if !claim.calculation.trim().is_empty() {
            match calculate(&claim.calculation) {
                Ok(result) => {
                    own.push(result.value);
                    own.extend(result.stated);
                    for used in result.inputs {
                        if !quoted.iter().any(|value| close(*value, used))
                            && !small_whole(used)
                            && !CONSTANTS.contains(&used)
                        {
                            verdict.problems.push(format!("{name}: the calculation uses {used}, which is in none of the claim's quotes"));
                        }
                    }
                }
                Err(error) => verdict.problems.push(format!("{name}: {error}")),
            }
        }
        for number in numbers_in(&claim.text) {
            if !own.iter().any(|value| close(*value, number)) && !small_whole(number) {
                verdict.problems.push(format!(
                    "{name}: says {number}, which is in none of its quotes and not calculated"
                ));
            }
        }
        if let Some(value) = claim.value
            && !own.iter().any(|one| close(*one, value))
        {
            verdict.problems.push(format!(
                "{name}: `value` {value} is in none of its quotes and not calculated"
            ));
        }
        if claim.support.is_empty() {
            verdict
                .problems
                .push(format!("{name}: has no supporting quote"));
        } else if claim.confidence == Confidence::High
            && good.len() < 2
            && !good.iter().any(|id| kind(id) == Some(SourceKind::Primary))
        {
            verdict.problems.push(format!(
                "{name}: high confidence needs a primary source or two sources"
            ));
        }
        if !claim.against.is_empty() && claim.resolution.trim().is_empty() {
            verdict.problems.push(format!(
                "{name}: a source disagrees and `resolution` does not say how that was settled"
            ));
        }
        known.extend(own);
        known.extend(numbers_in(&claim.text));
    }
    let mut topics: BTreeMap<&str, Vec<&Claim>> = BTreeMap::new();
    for claim in evidence
        .claims
        .iter()
        .filter(|claim| !claim.topic.is_empty() && claim.value.is_some())
    {
        topics.entry(&claim.topic).or_default().push(claim);
    }
    for (topic, claims) in topics {
        let differ = claims.windows(2).any(|pair| {
            !pair[0]
                .value
                .zip(pair[1].value)
                .is_some_and(|(a, b)| close(a, b))
        });
        if differ
            && claims
                .iter()
                .all(|claim| claim.resolution.trim().is_empty())
        {
            let said: Vec<String> = claims
                .iter()
                .map(|claim| format!("{} says {}", claim.id, claim.value.unwrap_or_default()))
                .collect();
            verdict.problems.push(format!(
                "`{topic}` has different values and no `resolution`: {}",
                said.join(", ")
            ));
        }
    }
    if let Some(report) = report {
        check_report(evidence, report, &known, &mut verdict);
    }
    Ok(verdict)
}

/// Equal as far as the digits written show: 12.3 matches 12.34, and 1,200 matches 1200.
fn close(a: f64, b: f64) -> bool {
    let digits = |value: f64| {
        (0..=6)
            .find(|digits| {
                let scale = 10f64.powi(*digits);
                ((value * scale).round() / scale - value).abs() < 1e-9 * value.abs().max(1.0)
            })
            .unwrap_or(6)
    };
    let step = 0.5 * 10f64.powi(-digits(a).min(digits(b)));
    (a - b).abs()
        <= if digits(a) == digits(b) {
            1e-9 * a.abs().max(1.0)
        } else {
            step * 1.000_001
        }
}

/// Small whole numbers are mostly counts and list numbers ("two studies", "step 3").
fn small_whole(value: f64) -> bool {
    value.fract() == 0.0 && (0.0..=12.0).contains(&value)
}

/// The ids inside `[S1]` or `[S1, S2]`, when every part is a known source.
fn cited<'a>(line: &'a str, ids: &BTreeSet<&str>) -> (Vec<&'a str>, Vec<&'a str>) {
    let (mut good, mut unknown) = (Vec::new(), Vec::new());
    for part in line.split('[').skip(1) {
        let Some((inside, after)) = part.split_once(']') else {
            continue;
        };
        if after.starts_with('(') {
            continue;
        }
        for id in inside.split([',', ';']).map(str::trim) {
            if ids.contains(id) {
                good.push(id);
            } else if id.len() <= 4
                && id.starts_with('S')
                && id[1..].chars().all(|c| c.is_ascii_digit())
                && id.len() > 1
            {
                unknown.push(id);
            }
        }
    }
    (good, unknown)
}

fn check_report(evidence: &Evidence, report: &str, known: &[f64], verdict: &mut Verdict) {
    let ids: BTreeSet<&str> = evidence
        .sources
        .iter()
        .map(|source| source.id.as_str())
        .collect();
    let mut used = BTreeSet::new();
    let mut strange = Vec::new();
    let mut bare = Vec::new();
    let mut in_sources = false;
    let mut in_code = false;
    for line in report.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
        }
        if line.starts_with('#') {
            let title = line.trim_start_matches('#').trim().to_ascii_lowercase();
            in_sources = ["sources", "references", "bibliography"]
                .iter()
                .any(|word| title.starts_with(word));
        }
        if in_code || in_sources || line.starts_with('#') {
            continue;
        }
        let (good, unknown) = cited(line, &ids);
        for id in unknown {
            verdict
                .problems
                .push(format!("the report cites [{id}], which is not a source"));
        }
        let mut without = line.to_string();
        for id in &ids {
            without = without.replace(id, "");
        }
        let numbers: Vec<f64> = numbers_in(&without)
            .into_iter()
            .filter(|value| !small_whole(*value))
            .collect();
        strange.extend(
            numbers
                .iter()
                .filter(|value| !known.iter().any(|one| close(*one, **value)))
                .copied(),
        );
        if !numbers.is_empty() && good.is_empty() && !line.trim_start().starts_with('|') {
            bare.push(line.trim().chars().take(90).collect::<String>());
        }
        used.extend(good);
    }
    if !strange.is_empty() {
        let list: Vec<String> = strange.iter().take(12).map(f64::to_string).collect();
        verdict.problems.push(format!(
            "the report has numbers that no claim supports: {}",
            list.join(", ")
        ));
    }
    if !bare.is_empty() {
        verdict.notes.push(format!(
            "{} lines with numbers carry no citation, such as \"{}\"",
            bare.len(),
            bare[0]
        ));
    }
    if used.is_empty() {
        verdict.problems.push("the report cites no source".into());
    }
    let unused: Vec<&str> = ids.difference(&used).copied().collect();
    if !unused.is_empty() && !used.is_empty() {
        verdict
            .notes
            .push(format!("listed and never cited: {}", unused.join(", ")));
    }
    let low = report.to_ascii_lowercase();
    if !evidence.open.is_empty()
        && !["unresolved", "open question", "not settled", "could not"]
            .iter()
            .any(|word| low.contains(word))
    {
        verdict.problems.push(
            "there are open points in the evidence and the report does not mention them".into(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn sample() -> Value {
        json!({"question": "q", "sources": [
                {"id": "S1", "title": "Trial", "file": "a.txt", "kind": "primary"},
                {"id": "S2", "title": "News", "file": "b.txt"}],
            "claims": [
                {"id": "C1", "text": "Latency fell 25%", "support": [{"source": "S1", "quote": "median latency fell from 120 ms to 90 ms"}],
                    "calculation": "(120 - 90) / 120 * 100 = 25", "confidence": "high"},
                {"id": "C2", "text": "It serves 1,200 users", "support": [{"source": "S2", "quote": "about 1200 users ... every day"}]}]})
    }

    fn run(value: Value, report: Option<&str>) -> Verdict {
        let evidence: Evidence = serde_json::from_value(value).unwrap();
        let texts = BTreeMap::from([
            (
                "S1".to_string(),
                "Results. The **median latency** fell from 120\u{a0}ms\nto 90 ms (n = 40)."
                    .to_string(),
            ),
            (
                "S2".to_string(),
                "It has about 1200 users who come back every day.".to_string(),
            ),
        ]);
        check(&evidence, &texts, report).unwrap()
    }

    #[test]
    fn true_quotes_and_working_arithmetic_pass() {
        let verdict = run(
            sample(),
            Some(
                "# R\nLatency fell 25%, from 120 to 90 ms [S1]. It has 1,200 users [S2].\n\n## Sources\n[S1] Trial, 2031",
            ),
        );
        assert!(verdict.passed(), "{:?}", verdict.problems);
        assert_eq!((verdict.quotes_found, verdict.quotes_total), (3 - 1, 2));
    }

    #[test]
    fn what_is_not_in_the_source_is_caught() {
        let fails = |change: &dyn Fn(&mut Value), needle: &str| {
            let mut value = sample();
            change(&mut value);
            let verdict = run(value, None);
            assert!(
                verdict.problems.iter().any(|p| p.contains(needle)),
                "{needle}: {:?}",
                verdict.problems
            );
        };
        fails(
            &|v| {
                v["claims"][0]["support"][0]["quote"] =
                    json!("median latency fell from 120 ms to 80 ms")
            },
            "Closest text there",
        );
        fails(
            &|v| v["claims"][0]["calculation"] = json!("(120 - 90) / 120 * 100 = 30"),
            "works out to 25",
        );
        fails(
            &|v| v["claims"][0]["calculation"] = json!("(150 - 90) / 120 * 100"),
            "uses 150",
        );
        fails(
            &|v| v["claims"][0]["text"] = json!("Latency fell 40%"),
            "says 40",
        );
        fails(
            &|v| v["claims"][1]["confidence"] = json!("high"),
            "primary source or two",
        );
        fails(
            &|v| v["claims"][1]["against"] = json!([{"source": "S1", "quote": "n = 40"}]),
            "does not say how",
        );
        fails(
            &|v| v["claims"][1]["support"][0]["source"] = json!("S9"),
            "not listed",
        );
        fails(
            &|v| {
                v["claims"][0]["topic"] = json!("t");
                v["claims"][0]["value"] = json!(25);
                v["claims"][1]["topic"] = json!("t");
                v["claims"][1]["value"] = json!(1200);
            },
            "different values",
        );
    }

    #[test]
    fn the_report_may_say_only_what_was_found() {
        let verdict = run(sample(), Some("It is 73% faster [S1] and [S7] agrees."));
        assert!(verdict.problems.iter().any(|p| p.contains("73")));
        assert!(verdict.problems.iter().any(|p| p.contains("[S7]")));
        let mut open = sample();
        open["open"] = json!(["cost"]);
        let verdict = run(open, Some("Latency fell 25% [S1]."));
        assert!(verdict.problems.iter().any(|p| p.contains("open points")));
    }

    #[test]
    fn numbers_match_as_far_as_they_are_written() {
        assert!(close(12.3, 12.34) && close(1200.0, 1200.0) && close(25.0, 25.4));
        assert!(!close(12.3, 12.4) && !close(12.31, 12.34) && !close(25.0, 26.0));
    }
}
