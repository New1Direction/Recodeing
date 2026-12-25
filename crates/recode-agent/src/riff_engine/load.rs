//! Putting a riff, its sections and its tools' descriptions together as text for the model.

use crate::riff_tools;
use recode_ext::riff_book::{PartName, Reach, RiffBook};
use recode_ext::riffs::RiffSource;
use serde_json::{Value, json};
use std::collections::HashSet;

/// What to load, and for whom.
pub(crate) struct Load {
    pub(crate) name: String,
    pub(crate) sections: Vec<String>,
    pub(crate) arguments: Option<String>,
    pub(crate) reach: Reach,
    pub(crate) model: String,
}

pub(crate) struct LoadedPart {
    pub(crate) name: String,
    pub(crate) source: RiffSource,
    pub(crate) bytes: usize,
    /// The start of the SHA-256 of the text.
    pub(crate) id: String,
    /// It was in the conversation already, so only a pointer was added.
    pub(crate) again: bool,
}

impl LoadedPart {
    pub(crate) fn for_trace(&self) -> Value {
        json!({
            "part": self.name,
            "source": self.source.as_str(),
            "bytes": self.bytes,
            "id": self.id,
            "again": self.again,
        })
    }
}

pub(crate) struct Assembled {
    pub(crate) text: String,
    pub(crate) parts: Vec<LoadedPart>,
}

/// The parts named in `text`: `riff:<name>` and `id:<id>` for each `<riff part= id=>`, and
/// `tool:<name>` for each tool description.
pub(crate) fn marks(text: &str, seen: &mut HashSet<String>) {
    // This reads the whole conversation before each request, and most text has no mark. Looking for
    // one character is several times faster than looking for a word.
    let marked = |(at, _): (usize, &str)| {
        let rest = &text[at..];
        rest.starts_with("<riff ") || rest.starts_with("<tool ")
    };
    if !text.match_indices('<').any(marked) {
        return;
    }
    let value = |rest: &str, key: &str| -> Option<String> {
        let line = rest.split('>').next()?;
        let start = line.find(&format!("{key}=\""))? + key.len() + 2;
        let value = line[start..].split('"').next()?;
        (value.len() <= 140).then(|| value.to_string())
    };
    for piece in text.split("<riff ").skip(1) {
        if let (Some(part), Some(id)) = (value(piece, "part"), value(piece, "id")) {
            seen.insert(format!("riff:{part}"));
            seen.insert(format!("id:{id}"));
        }
    }
    for piece in text.split("<tool ").skip(1) {
        if let Some(name) = value(piece, "name") {
            seen.insert(format!("tool:{name}"));
        }
    }
}

fn short_hash(text: &str) -> String {
    hex::encode(&recode_ffi::sha256(text.as_bytes())[..6])
}

/// Everything `ask` needs that is not in the conversation yet. An `Err` is a sentence for whoever
/// asked.
pub(crate) fn assemble(
    book: &RiffBook,
    ask: &Load,
    seen: &HashSet<String>,
    web: bool,
) -> Result<Assembled, String> {
    let Some(riff) = book.get(&ask.name, ask.reach) else {
        if book.get(&ask.name, Reach::Used).is_some() {
            return Err(format!(
                "`{name}` runs only when the person types /{name}. Go on without it.",
                name = ask.name
            ));
        }
        let known: Vec<&str> = book
            .all(ask.reach)
            .iter()
            .map(|riff| riff.name.as_str())
            .collect();
        return Err(format!(
            "no riff is called `{}`. There are: {}",
            ask.name,
            known.join(", ")
        ));
    };
    let mut sections = ask.sections.clone();
    for section in book.sections_for_model(riff, &ask.model) {
        if !sections.contains(&section) {
            sections.push(section);
        }
    }
    let plan = book
        .plan(&ask.name, &sections, ask.reach)
        .map_err(|error| error.to_string())?;
    let mut tools: HashSet<String> = seen.clone();
    let mut out = Assembled {
        text: String::new(),
        parts: Vec::new(),
    };
    for part in &plan.parts {
        let first = part.riff == ask.name;
        let reach = if first { ask.reach } else { Reach::Used };
        let source = book
            .get(&part.riff, reach)
            .map_or(riff.source, |riff| riff.source);
        let arguments = (first && part.section.is_none())
            .then_some(ask.arguments.as_deref())
            .flatten();
        let plain = book
            .text(part, None, reach)
            .map_err(|error| error.to_string())?;
        let id = short_hash(&plain);
        let again = seen.contains(&format!("id:{id}")) && arguments.is_none();
        let before = out.text.len();
        if again {
            out.text.push_str(&format!(
                "<riff part=\"{part}\">Already in this conversation, above.</riff>\n\n"
            ));
        } else {
            let text = if arguments.is_some() {
                book.text(part, arguments, reach)
                    .map_err(|error| error.to_string())?
            } else {
                plain
            };
            let text = with_tools(&text, &mut tools, web);
            out.text.push_str(&format!(
                "<riff part=\"{part}\" id=\"{id}\">\n{}\n</riff>\n\n",
                text.trim()
            ));
        }
        out.parts.push(LoadedPart {
            name: part.to_string(),
            source,
            bytes: out.text.len() - before,
            id,
            again,
        });
    }
    add_model_notes(book, ask, seen, &mut out);
    // A riff on disk may not mention its own sections.
    let sections = book.sections(riff);
    if riff.source != RiffSource::Builtin && !sections.is_empty() {
        out.text
            .push_str(&format!("Sections to load: {}\n", sections.join(", ")));
    }
    if !plan.missing.is_empty() {
        out.text.push_str(&format!(
            "Not found: {}. `{}` has: {}.\n",
            plan.missing.join(", "),
            ask.name,
            sections.join(", ")
        ));
    }
    if out.text.len() > super::MAX_LOADED_BYTES {
        return Err(format!(
            "`{}` is {} KiB with what it brings; a riff can add at most 64 KiB at once. Load fewer sections, or split it.",
            ask.name,
            out.text.len().div_ceil(1024)
        ));
    }
    Ok(out)
}

fn add_model_notes(book: &RiffBook, ask: &Load, seen: &HashSet<String>, out: &mut Assembled) {
    let Some(riff) = book.get(&ask.name, ask.reach) else {
        return;
    };
    let Some(notes) = book.model_notes(riff, &ask.model) else {
        return;
    };
    // A line that only brings in a section has done its work.
    let notes = notes
        .lines()
        .filter(|line| !line.trim_start().starts_with("{{section:"))
        .collect::<Vec<_>>()
        .join("\n");
    let notes = notes.trim();
    if notes.is_empty() {
        return;
    }
    let (part, id) = (
        PartName {
            riff: ask.name.clone(),
            section: Some("models".into()),
        },
        short_hash(notes),
    );
    if seen.contains(&format!("id:{id}")) {
        return;
    }
    let text = format!("<riff part=\"{part}\" id=\"{id}\">\n{notes}\n</riff>\n\n");
    out.parts.push(LoadedPart {
        name: part.to_string(),
        source: riff.source,
        bytes: text.len(),
        id,
        again: false,
    });
    out.text.push_str(&text);
}

/// Fills in `{{tool:name}}` with that tool's description, once per conversation.
fn with_tools(text: &str, known: &mut HashSet<String>, web: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{tool:") {
        out.push_str(&rest[..start]);
        let Some(length) = rest[start..].find("}}") else {
            break;
        };
        let name = &rest[start + 7..start + length];
        let names: &[&str] = match name {
            "web" if web => &["search_web", "fetch_page"],
            "web" => {
                out.push_str("Web tools are off (the setting `riffs.web`). Work from the project's files, and say so if the question needs the web.");
                &[]
            }
            _ => std::slice::from_ref(&name),
        };
        for name in names {
            if !known.insert(format!("tool:{name}")) {
                out.push_str(&format!("`{name}` is described above.\n"));
            } else if let Some(tool) = riff_tools::find(name) {
                out.push_str(&tool.described());
            }
        }
        rest = &rest[start + length + 2..];
    }
    out.push_str(rest);
    out
}
