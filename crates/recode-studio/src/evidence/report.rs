//! Checking a finished report against the texts it was written from, with nothing typed twice:
//! its quotations, its sums, the files it names and where its numbers come from.

use super::numbers::{Amount, amounts_in, sums_in};
use super::{CONSTANTS, Verdict, close, contains, nearest, plain, small_whole};
use std::collections::BTreeSet;

/// A text the report may rest on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    /// A path in the project, or the address of a page that was opened.
    pub name: String,
    pub text: String,
    /// Other names for it, such as a title.
    pub also: Vec<String>,
}

/// Shorter ones are mostly terms and titles, not evidence.
const QUOTED_WORDS: usize = 4;

struct Read<'a> {
    name: &'a str,
    plain: String,
    amounts: Vec<Amount>,
}

impl Document {
    /// What a report may call this source.
    fn called(&self) -> Vec<String> {
        let mut names = vec![self.name.to_lowercase()];
        names.extend(
            self.also
                .iter()
                .filter(|name| !name.trim().is_empty())
                .map(|name| name.to_lowercase()),
        );
        if self.name.contains("://") {
            return names;
        }
        let file = self.name.rsplit('/').next().unwrap_or(&self.name);
        names.push(file.to_lowercase());
        // A stem that could be an ordinary word names nothing.
        if let Some((stem, _)) = file.rsplit_once('.')
            && stem.len() >= 5
            && stem.contains(|c: char| c.is_ascii_digit() || c == '-' || c == '_')
        {
            names.push(stem.to_lowercase());
        }
        let title = self
            .text
            .lines()
            .find(|line| !line.trim().is_empty())
            .map(|line| plain(line.trim_start_matches('#')));
        names.extend(title.filter(|title| (12..=120).contains(&title.len())));
        names
    }
}

/// A stretch of the report that belongs together, without code.
struct Passage {
    text: String,
    heading: bool,
    /// Under a heading such as "Sources": a list, not statements.
    listing: bool,
}

fn passages(report: &str) -> Vec<Passage> {
    let mut out: Vec<Passage> = Vec::new();
    let (mut code, mut listing, mut open, mut quoting) = (false, false, false, false);
    for line in report.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            code = !code;
            open = false;
            continue;
        }
        if code || trimmed.is_empty() {
            open = false;
            continue;
        }
        let heading = trimmed.starts_with('#');
        if heading {
            let title = trimmed.trim_start_matches('#').trim().to_ascii_lowercase();
            listing = ["sources", "references", "bibliography"]
                .iter()
                .any(|word| title.starts_with(word));
        }
        let quote = trimmed.starts_with('>');
        let item = ["- ", "* ", "+ ", "|"]
            .iter()
            .any(|mark| trimmed.starts_with(mark))
            || trimmed.split_once(". ").is_some_and(|(number, _)| {
                !number.is_empty() && number.chars().all(|c| c.is_ascii_digit())
            });
        if open
            && !heading
            && !item
            && quote == quoting
            && let Some(last) = out.last_mut()
        {
            last.text.push('\n');
            last.text.push_str(trimmed);
        } else {
            out.push(Passage {
                text: trimmed.to_string(),
                heading,
                listing,
            });
        }
        open = !heading;
        quoting = quote;
    }
    out
}

/// The sentence around the bytes `from..to`: what it names is what the words are ascribed to.
fn sentence(passage: &str, from: usize, to: usize) -> &str {
    let end_of = |text: &str| {
        [". ", ".\n", ";", "\n- "]
            .iter()
            .filter_map(|mark| text.find(mark))
            .min()
            .unwrap_or(text.len())
    };
    let start = [". ", ".\n", ";", "\n- "]
        .iter()
        .filter_map(|mark| passage[..from].rfind(mark).map(|at| at + mark.len()))
        .max()
        .unwrap_or(0);
    &passage[start..to + end_of(&passage[to..])]
}

/// The quotations of a passage, a block quote or what stands between quotation marks, each with
/// the words around it.
fn quotations(passage: &str) -> Vec<(String, &str)> {
    let mut out = Vec::new();
    if passage.starts_with('>') {
        let lines: Vec<&str> = passage
            .lines()
            .map(|line| line.trim_start_matches(['>', ' ']))
            .take_while(|line| {
                !line.starts_with(['\u{2014}', '\u{2013}']) && !line.starts_with("--")
            })
            .collect();
        out.push((lines.join(" "), passage));
    } else {
        let mut at = 0;
        while let Some(open) = passage[at..].find('\u{201c}') {
            let from = at + open + '\u{201c}'.len_utf8();
            let Some(long) = passage[from..].find('\u{201d}') else {
                break;
            };
            let to = from + long;
            out.push((passage[from..to].to_string(), sentence(passage, from, to)));
            at = to;
        }
        // Straight marks say nothing about which one opens, so an odd one spoils the passage.
        let parts: Vec<&str> = passage.split('"').collect();
        if parts.len() % 2 == 1 {
            let mut from = 0;
            for (index, part) in parts.iter().enumerate() {
                let to = from + part.len();
                if index % 2 == 1 {
                    out.push((part.to_string(), sentence(passage, from, to)));
                }
                from = to + 1;
            }
        }
    }
    out.retain(|(quote, _)| plain(quote).split(' ').count() >= QUOTED_WORDS);
    out
}

/// Whether the words are in the source. The mark that ends a sentence may differ, and words in
/// square brackets are the writer's own.
fn says(source: &str, quote: &str) -> bool {
    let quote = quote
        .trim()
        .trim_matches(['"', '\u{201c}', '\u{201d}'])
        .trim_end_matches(['.', ',', ';', ':']);
    if contains(source, quote) {
        return true;
    }
    let mut open = String::new();
    let mut depth = 0u32;
    for c in quote.chars() {
        match c {
            '[' => {
                depth += 1;
                open.push_str("...");
            }
            ']' => depth = depth.saturating_sub(1),
            c if depth == 0 => open.push(c),
            _ => {}
        }
    }
    open != quote && contains(source, &open)
}

/// Checks a report against the texts it rests on.
pub fn check_written(report: &str, documents: &[Document]) -> Verdict {
    check_knowing(report, documents, &[])
}

/// The same with numbers that were worked out elsewhere.
pub(super) fn check_knowing(report: &str, documents: &[Document], known: &[f64]) -> Verdict {
    let mut verdict = Verdict::default();
    let read: Vec<Read<'_>> = documents
        .iter()
        .map(|document| Read {
            name: &document.name,
            plain: plain(&document.text),
            amounts: amounts_in(&document.text, true),
        })
        .collect();
    let called: Vec<Vec<String>> = documents.iter().map(Document::called).collect();
    let names_in = |text: &str| -> BTreeSet<usize> {
        // Underscores are taken out of the plain form, and file names have them.
        let (raw, low) = (text.to_lowercase(), plain(text));
        let has = |name: &String| raw.contains(name.as_str()) || low.contains(name.as_str());
        (0..called.len())
            .filter(|at| called[*at].iter().any(has))
            .collect()
    };
    let mut named: BTreeSet<usize> = BTreeSet::new();
    let mut own: Vec<Amount> = known.iter().copied().map(Amount::plain).collect();
    let mut said: Vec<(Amount, String)> = Vec::new();
    for passage in passages(report) {
        named.extend(names_in(&passage.text));
        if passage.listing || passage.heading {
            continue;
        }
        for (quote, around) in quotations(&passage.text) {
            verdict.quotes_total += 1;
            let shown: String = quote.chars().take(160).collect();
            let found: Vec<usize> = (0..read.len())
                .filter(|at| says(&read[*at].plain, &quote))
                .collect();
            if found.is_empty() {
                let near = read
                    .iter()
                    .find_map(|one| Some((one.name, nearest(&one.plain, &quote)?)))
                    .map(|(name, near)| format!(". Closest text, in {name}: \"{near}\""))
                    .unwrap_or_default();
                verdict.problems.push(format!(
                    "these words are in no source that was read: \"{shown}\"{near}"
                ));
                continue;
            }
            verdict.quotes_found += 1;
            let here = names_in(around);
            if !here.is_empty() && !found.iter().any(|at| here.contains(at)) {
                let names = |set: &mut dyn Iterator<Item = usize>| {
                    set.map(|at| read[at].name).collect::<Vec<_>>().join(", ")
                };
                verdict.problems.push(format!(
                    "\"{shown}\" is from {}, and the sentence names {}",
                    names(&mut found.iter().copied()),
                    names(&mut here.iter().copied())
                ));
            }
        }
        for sum in sums_in(&passage.text) {
            match sum {
                Ok(sum) => {
                    verdict.sums += 1;
                    own.push(Amount::plain(sum.value));
                    own.push(Amount::plain(sum.value * 100.0));
                    own.extend(sum.stated.map(Amount::plain));
                }
                Err(error) => verdict.problems.push(error),
            }
        }
        said.extend(
            amounts_in(&passage.text, false)
                .into_iter()
                .filter(|amount| !small_whole(amount.value) && !CONSTANTS.contains(&amount.value))
                .map(|amount| (amount, passage.text.clone())),
        );
    }
    let mut strange: Vec<String> = Vec::new();
    for (amount, passage) in said {
        let known = own.iter().any(|one| amount.agrees(one))
            || read
                .iter()
                .any(|one| one.amounts.iter().any(|other| amount.agrees(other)));
        if known {
            verdict.numbers += 1;
        } else {
            let line = passage
                .lines()
                .find(|line| {
                    amounts_in(line, false)
                        .iter()
                        .any(|one| close(one.value, amount.value))
                })
                .unwrap_or(&passage);
            let shown: String = line.chars().take(100).collect();
            let text = format!("{} in \"{shown}\"", amount.value);
            if !strange.contains(&text) {
                strange.push(text);
            }
        }
    }
    if !strange.is_empty() {
        let more = strange.len().saturating_sub(8);
        strange.truncate(8);
        verdict.notes.push(format!(
            "in no source and in no sum written out: {}{}. Right if you worked it out: then show the sum",
            strange.join("; "),
            if more > 0 {
                format!("; and {more} more")
            } else {
                String::new()
            }
        ));
    }
    if named.is_empty() && !documents.is_empty() {
        verdict
            .problems
            .push("the report names none of the sources it rests on".into());
    }
    for (at, one) in read.iter().enumerate() {
        let word = [
            "erratum",
            "corrigendum",
            "supersede",
            "retract",
            "withdrawn",
            "correction",
        ]
        .into_iter()
        .find(|word| one.plain.contains(word));
        if let Some(word) = word
            && !named.contains(&at)
        {
            verdict.notes.push(format!(
                "{} has the word \"{word}\" and the report does not name it: see whether it changes something",
                one.name
            ));
        }
    }
    verdict
}

#[cfg(test)]
mod tests {
    use super::*;

    fn documents() -> Vec<Document> {
        let document = |name: &str, text: &str| Document {
            name: name.into(),
            text: text.into(),
            also: Vec::new(),
        };
        vec![
            document(
                "docs/audit_2024.md",
                "# Energy audit of the north site\nThe site used **412 MWh** in 2024, against 522 MWh in 2022.\nRevenue was 4,612,345 dollars. Signed 2024-03-28.",
            ),
            document(
                "docs/letter.md",
                "To the board\nWe expect savings of a third, the manager said on Monday.",
            ),
            document("docs/note.md", "This erratum replaces table 2."),
        ]
    }

    fn check(report: &str) -> Verdict {
        check_written(report, &documents())
    }

    #[test]
    fn a_sound_report_passes_as_people_write_it() {
        let verdict = check(
            "Energy use fell 21% (audit_2024.md): (522 - 412) / 522 = 21.1%.\n\n\
             The audit says \u{201c}the site used 412 MWh in 2024\u{201d}, signed 28 March 2024, and revenue of $4.6 million.\n\
             The manager wrote \"We expect savings of [about] a third,\" in letter.md.\n\n\
             > The site used 412 MWh in 2024 ... in 2022.\n> \u{2014} audit_2024.md\n\n\
             ## Sources\n- audit_2024.md, 999 pages\n- note.md\n",
        );
        assert_eq!(verdict.problems, Vec::<String>::new());
        assert_eq!(verdict.notes, Vec::<String>::new());
        assert_eq!((verdict.quotes_found, verdict.quotes_total), (3, 3));
        assert_eq!(verdict.sums, 1);
    }

    #[test]
    fn what_a_reader_would_trust_wrongly_is_found() {
        let wrong = |report: &str, needle: &str| {
            let verdict = check(report);
            assert!(
                verdict.problems.iter().any(|one| one.contains(needle)),
                "{needle}: {verdict:?}"
            );
        };
        wrong(
            "audit_2024.md: \"the site used 312 MWh in 2024\"",
            "Closest text, in docs/audit_2024.md",
        );
        wrong(
            "letter.md says \"the site used 412 MWh in 2024\".",
            "is from docs/audit_2024.md, and the sentence names docs/letter.md",
        );
        wrong(
            "audit_2024.md gives (522 - 412) / 522 = 26%.",
            "works out to",
        );
        wrong("Use fell a lot.", "names none of the sources");
    }

    #[test]
    fn unexplained_numbers_and_unread_corrections_are_notes() {
        let verdict = check("It fell by 37 MWh (audit_2024.md).");
        assert!(verdict.passed());
        assert!(verdict.notes[0].contains("37 in"), "{verdict:?}");
        assert!(verdict.notes[1].contains("erratum"), "{verdict:?}");
    }

    #[test]
    fn code_headings_and_unpaired_marks_are_not_quotations() {
        let verdict = check(
            "## A \"heading with some quoted words\" here\naudit_2024.md, a 5\" pipe of this and that kind\n```\n\"four words in code\"\n```\n",
        );
        assert_eq!((verdict.quotes_total, verdict.problems.len()), (0, 0));
    }
}
