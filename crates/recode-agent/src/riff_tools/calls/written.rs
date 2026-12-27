//! The other way to call `check_sources`: a finished report and where its sources are. The
//! program finds the quotations, the sums and the files itself.

use super::{Channels, Done, RiffTool, Stop, blocking_work, failed, parse};
use crate::*;
use recode_core::CallFacts;
use recode_studio::evidence::{Document, check_written};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;

const MAX_FILES: usize = 60;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 4;
/// Words with these endings are taken for file names when a report has them.
const ENDINGS: [&str; 24] = [
    "md", "txt", "csv", "tsv", "json", "jsonl", "html", "htm", "pdf", "yaml", "yml", "toml", "rst",
    "log", "xml", "tex", "docx", "xlsx", "rs", "py", "js", "ts", "c", "go",
];

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Input {
    report: String,
    sources: Vec<String>,
}

/// The words of a report that name a file.
fn file_names(report: &str) -> BTreeSet<String> {
    report
        .split(|c: char| c.is_whitespace() || "()[]<>{}\"'`,;|*\u{201c}\u{201d}".contains(c))
        .map(|word| {
            word.trim_start_matches([':', '!', '?', '#'])
                .trim_end_matches(['.', ':', '!', '?', '#'])
        })
        .filter(|word| !word.contains("://") && word.len() < 200)
        .filter(|word| {
            word.rsplit_once('.').is_some_and(|(stem, ending)| {
                ENDINGS.contains(&ending)
                    && stem
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_')
                    && !word
                        .split('/')
                        .any(|part| part.starts_with('.') && part.len() > 2)
            })
        })
        .map(String::from)
        .collect()
}

fn links(report: &str) -> BTreeSet<String> {
    report
        .split(|c: char| c.is_whitespace() || "()[]<>\"`|\u{201c}\u{201d}".contains(c))
        .filter(|word| word.starts_with("https://") || word.starts_with("http://"))
        .map(|word| {
            word.trim_end_matches(|c: char| ".,;:!?*".contains(c))
                .into()
        })
        .collect()
}

/// The files of a folder that are not hidden or ignored, in order.
fn inside(folder: &Path) -> Vec<PathBuf> {
    ignore::WalkBuilder::new(folder)
        .follow_links(false)
        .require_git(false)
        .git_global(false)
        .max_depth(Some(MAX_DEPTH))
        .sort_by_file_path(|a, b| a.cmp(b))
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .map(ignore::DirEntry::into_path)
        .take(MAX_FILES + 1)
        .collect()
}

impl Agent {
    /// The file a report means by a name: from the project, from the folder of the report, or
    /// the one file in the project that is called that.
    fn meant(&self, name: &str, beside: Option<&Path>, all: &[PathBuf]) -> Option<PathBuf> {
        let at = |path: &Path| {
            recode_tools::project_file(&self.root, &path.to_string_lossy())
                .ok()
                .filter(|path| path.is_file())
        };
        if let Some(path) = at(Path::new(name)) {
            return Some(path);
        }
        if let Some(path) = beside.and_then(|folder| at(&folder.join(name))) {
            return Some(path);
        }
        let mut same = all.iter().filter(|path| path.ends_with(name));
        same.next().filter(|_| same.next().is_none()).cloned()
    }

    pub(super) async fn check_written(
        &self,
        tool: &RiffTool,
        call: &ToolCall,
        channels: Channels<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Done {
        let input: Input = parse(&call.input)?;
        let named = input.report.trim();
        if named.is_empty() {
            return Err(Stop::Input(
                "give `report`, the finished text or its path, or `claims`".into(),
            ));
        }
        let short = named.len() < 300 && !named.contains('\n');
        let file = short
            .then(|| recode_tools::project_file(&self.root, named).ok())
            .flatten()
            .filter(|path| path.is_file());
        if short && file.is_none() && file_names(named).contains(named) {
            return Err(Stop::Input(format!("`{named}` is not a file here")));
        }

        // First what the caller named, then what the report names.
        let mut files: Vec<PathBuf> = Vec::new();
        let mut pages: BTreeSet<String> = BTreeSet::new();
        for source in &input.sources {
            if source.contains("://") {
                pages.insert(source.clone());
                continue;
            }
            let path = recode_tools::project_file(&self.root, source)
                .map_err(|error| Stop::Input(format!("`{source}`: {error}")))?;
            if path.is_dir() {
                files.extend(blocking_work(move || inside(&path)).await?);
            } else if path.is_file() {
                files.push(path);
            } else {
                return Err(Stop::Input(format!("source `{source}` is not here")));
            }
        }
        let mut facts = CallFacts::default();
        facts.reads.extend(file.clone());
        facts.reads.extend(files.iter().cloned());
        self.allow(tool, call, &facts, channels, ask, cancel)
            .await?;
        let report = match &file {
            Some(path) => self.read_text(path, MAX_BYTES).await?,
            None => input.report.clone(),
        };

        let mut missing = Vec::new();
        let mut more = Vec::new();
        let root = self.root.clone();
        let all = blocking_work(move || inside(&root)).await?;
        let beside = file.as_deref().and_then(Path::parent);
        for name in file_names(&report) {
            match self.meant(&name, beside, &all) {
                Some(path) if Some(&path) == file.as_ref() || files.contains(&path) => {}
                Some(path) => more.push(path),
                None if files.iter().any(|path| path.ends_with(&name)) => {}
                None => missing.push(name),
            }
        }
        if !more.is_empty() {
            let facts = CallFacts {
                reads: more.clone(),
                ..CallFacts::default()
            };
            self.allow(tool, call, &facts, channels, ask, cancel)
                .await?;
            files.extend(more);
        }
        pages.extend(links(&report));
        files.sort();
        files.dedup();
        files.retain(|path| Some(path) != file.as_ref());
        if files.len() > MAX_FILES {
            return Err(Stop::Input(format!(
                "more than {MAX_FILES} source files; name the ones the report rests on"
            )));
        }

        let mut documents = Vec::new();
        let mut unread = Vec::new();
        for path in &files {
            let name = self.shown(path);
            match self.read_text(path, MAX_BYTES).await {
                Ok(text) => {
                    let web = path.extension().is_some_and(|e| e == "html" || e == "htm");
                    documents.push(Document {
                        name,
                        text: if web {
                            recode_studio::web::page_text(&text).text
                        } else {
                            text
                        },
                        also: Vec::new(),
                    });
                }
                Err(Stop::Say(_)) => unread.push(name),
                Err(other) => return Err(other),
            }
        }
        let mut closed = Vec::new();
        for page in pages {
            match self.page_read(&page) {
                Some(text) => documents.push(Document {
                    name: page,
                    text,
                    also: Vec::new(),
                }),
                None => closed.push(page),
            }
        }
        if documents.is_empty() {
            return Err(failed(
                "the report names no source that could be read here. Name the files or folders in `sources`",
            ));
        }
        let count = documents.len();
        let mut verdict = blocking_work(move || check_written(&report, &documents)).await?;
        let mut note = |names: Vec<String>, what: &str| {
            if !names.is_empty() {
                verdict.notes.push(format!("{what}: {}", names.join(", ")));
            }
        };
        note(missing, "named in the report and not in this project");
        note(
            closed,
            "linked in the report and not opened with `fetch_page`",
        );
        note(unread, "not text, so not checked");
        let mut text = format!(
            "{}: {} of {} quotations found, {} sums right, {} numbers traced, against {count} sources.\n",
            if verdict.passed() {
                "Holds up"
            } else {
                "Needs work"
            },
            verdict.quotes_found,
            verdict.quotes_total,
            verdict.sums,
            verdict.numbers,
        );
        for problem in &verdict.problems {
            text.push_str(&format!("- fix: {problem}\n"));
        }
        for note in &verdict.notes {
            text.push_str(&format!("- note: {note}\n"));
        }
        Ok(ToolOutput::ok(text).with_data(json!({
            "sources": count,
            "quotes_found": verdict.quotes_found,
            "quotes_total": verdict.quotes_total,
            "problems": verdict.problems.len(),
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_and_links_are_found_in_prose() {
        let report = "See `docs/audit.md`, table 3 (audit_2.csv). Also https://a.example/x.html, i.e. v1.2, a.b and .env.md.";
        let names: Vec<String> = file_names(report).into_iter().collect();
        assert_eq!(names, ["audit_2.csv", "docs/audit.md"]);
        assert_eq!(
            links(report).into_iter().collect::<Vec<_>>(),
            ["https://a.example/x.html"]
        );
    }
}
