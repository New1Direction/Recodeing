//! Riffs that load themselves in pieces: the built-in ones, the person's own, their sections and
//! the tools they bring.
//!
//! What a request pays for, in order:
//!
//! 1. Two small tool descriptions, always the same, so the provider's prompt cache holds:
//!    `load_riff` and `use_riff_tool`.
//! 2. When a request fits a riff, one line that says so ([`Agent::prepare_riffs`]). For a riff that
//!    only the person may start, the line goes to the person and costs nothing.
//! 3. A riff's text when the person types `/name` or the model calls `load_riff`.
//! 4. A section of it, when that part of the work starts.
//! 5. A tool's full description, inside the section that needs it.
//!
//! A part already in the conversation is not sent again. Which parts are there is read from the
//! messages themselves, so it stays right after a resume or a compaction.
//!
//! # Limits
//!
//! - Riff text gives no permission. Every riff tool goes through the gate as itself.
//! - The main model and its effort are not changed: either would throw away the prompt cache.
//!   Routing chooses helpers, their effort, and the output limit ([`route`]).
//! - A project's riff is loaded only when the person types its name. So is one that says
//!   `disable-model-invocation: true`. While its text is in the conversation, which a compaction
//!   keeps, the model can load its sections.

pub(crate) mod load;
pub(crate) mod route;
pub(crate) mod trace;

use crate::riff_tools;
use crate::*;
use load::{Assembled, Load};
use recode_core::MessageKind;
use recode_core::config::WebSettings;
use recode_core::riff_config::RiffSettings;
use recode_ext::riff_book::{Fit, Reach, RiffBook};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::Mutex;

/// The most a riff and the sections it brings may add at once.
pub(crate) const MAX_LOADED_BYTES: usize = 64 * 1024;
/// How many riffs one request can be said to fit.
const MAX_SUGGESTED: usize = 2;

/// What a front end decides about riffs.
#[derive(Clone, Default)]
pub struct RiffOptions {
    pub settings: RiffSettings,
    pub web: WebSettings,
    /// The key for the image service, when there is one.
    pub image_key: Option<String>,
    /// The key for the search service, when there is one.
    pub search_key: Option<String>,
    /// Keep the trace of riffs and their tools in this folder. `None` keeps none on disk.
    pub trace_dir: Option<PathBuf>,
}

impl fmt::Debug for RiffOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RiffOptions")
            .field("settings", &self.settings)
            .field("web", &self.web)
            .field("image_key", &self.image_key.as_ref().map(|_| "set"))
            .field("search_key", &self.search_key.as_ref().map(|_| "set"))
            .field("trace_dir", &self.trace_dir)
            .finish()
    }
}

/// What riffs remember during one conversation.
#[cfg_attr(
    not(feature = "riff-tools"),
    allow(dead_code, reason = "for the tools of riffs")
)]
pub(crate) struct RiffEngine {
    pub(crate) options: RiffOptions,
    pub(crate) trace: trace::Trace,
    /// The last description each drawn file was made from, so a change need not send it all.
    pub(crate) drawn: Mutex<HashMap<PathBuf, Value>>,
    /// Where in the scroll each scene page should be looked at.
    pub(crate) stops: Mutex<HashMap<PathBuf, Vec<f64>>>,
    /// The text of web pages read in this conversation, by address.
    pub(crate) pages: Mutex<BTreeMap<String, String>>,
    /// Riffs the person was told of. Once is enough.
    pub(crate) hinted: Mutex<HashSet<String>>,
}

impl RiffEngine {
    pub(crate) fn web_on(&self) -> bool {
        self.options.settings.web
    }

    /// `true` the first time.
    fn hint_once(&self, name: &str) -> bool {
        self.hinted
            .lock()
            .is_ok_and(|mut hinted| hinted.insert(name.to_string()))
    }
}

/// A line for the person, and the text of a harness message when the model gets one too.
pub(crate) struct RiffNote {
    pub(crate) notice: String,
    pub(crate) message: Option<String>,
}

pub(crate) fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec::builtin(
            "load_riff",
            "Load instructions for a kind of work, and the tools that go with them. Built in: \
             cinematic (scroll-driven product pages), design (web interfaces), visualize (charts, \
             diagrams, interactive figures). Load one before work it fits, and a section when you \
             reach that part. Without a name, lists every riff.",
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "sections": {"type": "array", "items": {"type": "string"}, "maxItems": 6},
                    "arguments": {"type": "string"}
                },
                "additionalProperties": false
            }),
            Effect::ReadOnly,
        ),
        ToolSpec::builtin(
            "use_riff_tool",
            "Run a tool that a loaded riff describes, with the input described there.",
            json!({
                "type": "object",
                "properties": {
                    "tool": {"type": "string"},
                    "input": {"type": "object"}
                },
                "required": ["tool", "input"],
                "additionalProperties": false
            }),
            Effect::NonIdempotentEffect,
        ),
    ]
}

/// What the person typed, before files they mentioned are filled in: the only text that is
/// matched against riffs.
pub(crate) fn typed_text(blocks: &[Block]) -> String {
    let mut out = String::new();
    for block in blocks {
        if let Block::Text { text } = block {
            out.push_str(text);
            out.push('\n');
        }
    }
    out
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoadInput {
    #[serde(default)]
    name: String,
    #[serde(default)]
    sections: Vec<String>,
    #[serde(default)]
    arguments: Option<String>,
}

impl Agent {
    /// Offer the built-in riffs, let the model load riffs, and add the tools riffs bring. Turns
    /// on `/name` too. Does nothing when `riffs.builtin` is off, so requests stay as they were.
    pub fn enable_riffs(&mut self, dirs: Dirs, extra_dirs: Vec<String>, options: RiffOptions) {
        self.enable_riff_commands(dirs, extra_dirs);
        self.riff_engine = options.settings.builtin.then(|| {
            Arc::new(RiffEngine {
                trace: trace::Trace::new(options.trace_dir.clone()),
                options,
                drawn: Mutex::default(),
                stops: Mutex::default(),
                pages: Mutex::default(),
                hinted: Mutex::default(),
            })
        });
    }

    /// The riff engine, when this agent may use it.
    pub(crate) fn riffs(&self) -> Option<&Arc<RiffEngine>> {
        self.riff_engine
            .as_ref()
            .filter(|_| matches!(self.profile, AgentProfile::Normal) && self.unplugged.is_none())
    }

    pub(crate) fn trace_riff(&self, event: &str, fields: Value) {
        if let Some(engine) = self.riffs() {
            engine
                .trace
                .add(self.current_take_id().as_str(), event, fields);
        }
    }

    /// The riffs folder walk, off the async threads.
    pub(crate) async fn riff_book(&self) -> Result<Option<RiffBook>, AgentError> {
        let Some(commands) = self.riff_commands.clone() else {
            return Ok(None);
        };
        let (root, builtin) = (self.root.clone(), self.riffs().is_some());
        tokio::task::spawn_blocking(move || commands.book(&root, builtin))
            .await
            .map(Some)
            .map_err(|_| AgentError::Session("the riff finder stopped unexpectedly".into()))
    }

    /// The riff the person's message names, or a line about the riffs it fits. `typed` is the
    /// message before mentioned files were filled in.
    pub(crate) async fn prepare_riffs(
        &self,
        blocks: &[Block],
        typed: &str,
    ) -> Result<Option<RiffNote>, AgentError> {
        if let Some(note) = self.prepare_riff_command(blocks).await? {
            return Ok(Some(note));
        }
        let Some(engine) = self.riffs() else {
            return Ok(None);
        };
        if !engine.options.settings.suggest || typed.trim_start().starts_with('/') {
            return Ok(None);
        }
        let Some(book) = self.riff_book().await? else {
            return Ok(None);
        };
        let seen = self.parts_seen();
        let (mut hints, mut fits): (Vec<Fit>, Vec<Fit>) = book
            .fitting(typed, usize::MAX)
            .into_iter()
            .filter(|fit| !seen.contains(&format!("riff:{}", fit.name)))
            .partition(|fit| fit.typed_only);
        fits.truncate(MAX_SUGGESTED);
        hints.truncate(1);
        hints.retain(|fit| engine.hint_once(&fit.name));
        for fit in fits.iter().chain(&hints) {
            self.trace_riff(
                "matched",
                json!({"riff": fit.name, "score": fit.score, "found": fit.found, "sections": fit.sections, "typed_only": fit.typed_only}),
            );
        }
        let hint = hints.first().map(|fit| {
            format!(
                "This fits /{name}, which runs only when you ask for it: begin the request with /{name}",
                name = fit.name
            )
        });
        if fits.is_empty() {
            return Ok(hint.map(|notice| RiffNote {
                notice,
                message: None,
            }));
        }
        let named: Vec<String> = fits
            .iter()
            .map(|fit| {
                if fit.sections.is_empty() {
                    fit.name.clone()
                } else {
                    format!("{} (sections {})", fit.name, fit.sections.join(", "))
                }
            })
            .collect();
        let names: Vec<&str> = fits.iter().map(|fit| fit.name.as_str()).collect();
        let mut notice = format!("This fits the riff {}", names.join(" and "));
        if let Some(hint) = hint {
            notice.push_str(&format!(". {hint}"));
        }
        Ok(Some(RiffNote {
            notice,
            message: Some(format!(
                "This request fits a riff: {}. Call load_riff with its name and those sections \
                 before you start. Skip it if the request is not that kind of work.",
                named.join("; ")
            )),
        }))
    }

    /// Everything riffs have already put in this conversation: `riff:<name>` for each part, and
    /// the id of its text.
    pub(crate) fn parts_seen(&self) -> HashSet<String> {
        let mut seen = HashSet::new();
        for message in &self.messages {
            if !matches!(
                message.meta.kind,
                MessageKind::Harness | MessageKind::ToolResults
            ) {
                continue;
            }
            for block in &message.blocks {
                match block {
                    Block::Text { text } => load::marks(text, &mut seen),
                    Block::ToolResult { parts, .. } => {
                        for part in parts {
                            if let Part::Text { text } = part {
                                load::marks(text, &mut seen);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        seen
    }

    pub(crate) async fn assemble_riff(&self, ask: Load) -> Result<Assembled, AgentError> {
        let Some(book) = self.riff_book().await? else {
            return Err(AgentError::Riff("riffs are not on".into()));
        };
        let seen = self.parts_seen();
        let web = self.riffs().is_some_and(|engine| engine.web_on());
        let assembled =
            tokio::task::spawn_blocking(move || load::assemble(&book, &ask, &seen, web))
                .await
                .map_err(|_| AgentError::Session("the riff loader stopped unexpectedly".into()))?
                .map_err(AgentError::Riff)?;
        for part in &assembled.parts {
            self.trace_riff("loaded", part.for_trace());
        }
        Ok(Assembled {
            text: clean_text(&assembled.text)?,
            ..assembled
        })
    }

    /// `load_riff`, when the built-in riffs are on. A riff the person selected by path wins.
    pub(crate) async fn call_load_riff(&self, call: &ToolCall) -> Result<ToolOutput, AgentError> {
        let input: LoadInput = match serde_json::from_value(call.input.clone()) {
            Ok(input) => input,
            Err(error) => {
                return Ok(ToolOutput::error(format!(
                    "{error}. Use {{\"name\": \"design\", \"sections\": [\"type\"]}}."
                )));
            }
        };
        if self.skills.has(&input.name) {
            return Ok(self.skills.load(call));
        }
        if input.name.is_empty() {
            return self.list_all_riffs().await;
        }
        // `design/type` is how loaded riffs name a section.
        let (name, mut sections) = match input.name.split_once('/') {
            Some((name, section)) => (name.to_string(), vec![section.to_string()]),
            None => (input.name.clone(), Vec::new()),
        };
        sections.extend(input.sections.iter().map(|section| {
            section
                .strip_prefix(&format!("{name}/"))
                .unwrap_or(section)
                .to_string()
        }));
        // A riff that is in use may go on, whoever started it.
        let in_use = self.parts_seen().contains(&format!("riff:{name}"));
        let ask = Load {
            name,
            sections,
            arguments: input.arguments,
            reach: if in_use { Reach::Used } else { Reach::Model },
            model: self.model.clone(),
        };
        match self.assemble_riff(ask).await {
            Ok(assembled) => Ok(ToolOutput::ok(assembled.text).with_data(json!({
                "loaded": assembled.parts.iter().map(load::LoadedPart::for_trace).collect::<Vec<_>>(),
            }))),
            Err(AgentError::Riff(message)) => Ok(ToolOutput::error(message)),
            Err(error) => Err(error),
        }
    }

    async fn list_all_riffs(&self) -> Result<ToolOutput, AgentError> {
        let Some(book) = self.riff_book().await? else {
            return Ok(ToolOutput::error("riffs are not on"));
        };
        let mut out = String::new();
        for riff in book.all(Reach::Model) {
            let line: String = riff
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let line: String = line.chars().take(200).collect();
            out.push_str(&format!("- {} ({}): {line}\n", riff.name, riff.source));
        }
        Ok(ToolOutput::ok(clean_text(&out)?))
    }

    /// The output limit of a request that has no budget: more once a riff is in use, because its
    /// work ends in whole files and thinking counts against the same limit.
    pub(crate) fn unbudgeted_output(&self) -> u32 {
        const USUAL: u32 = 8192;
        if self.riffs().is_none() || self.parts_seen().is_empty() {
            return USUAL;
        }
        let caps = self.provider.caps(&self.model);
        route::route(&self.model, &caps).output.max(USUAL)
    }

    pub(crate) fn riff_specs(&self) -> Vec<ToolSpec> {
        if self.riffs().is_none() {
            return if self.skills.is_empty() {
                Vec::new()
            } else {
                skills::specs().to_vec()
            };
        }
        let mut out = specs();
        if !self.skills.is_empty() {
            out.extend(
                skills::specs()
                    .into_iter()
                    .filter(|spec| spec.name == "list_riffs"),
            );
        }
        out
    }

    /// Names of the tools riffs bring, for a front end's help.
    pub fn riff_tool_names() -> Vec<&'static str> {
        riff_tools::TOOLS.iter().map(|tool| tool.name).collect()
    }
}
