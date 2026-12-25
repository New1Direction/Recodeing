//! The tools riffs bring. The model calls them through `use_riff_tool`, so adding a riff never
//! changes the list of tools a request sends, and a tool nobody uses costs nothing.
//!
//! Each one is checked by the gate under its own name, with the paths it reads and writes, so a
//! rule about `make_chart` or `run_trial` works like a rule about any other tool. Files are
//! written the way `write_file` writes them: inside the project, not through links, not over a
//! file the model has not read. Commands go through `execute_command`, with its sandbox.
//!
//! # Limits
//!
//! - A person's approval shows a call of up to 16 KiB. A longer one is refused in `ask` mode, as
//!   with every other tool.
//! - `check_page` runs a browser outside the command sandbox, as `verify_ui` does. A page can load
//!   files only from the project, but it can load anything from the network.

mod draw;
mod page;
mod picture;
mod preview;
mod research;
mod sources;
mod trials;
mod web;
mod written;

pub(crate) use research::Scope;

use crate::*;
use recode_core::CallFacts;
use serde::de::DeserializeOwned;
use serde_json::json;

/// The channels a tool call may use to ask the person.
pub(crate) type Channels<'a> = (bool, Option<&'a mpsc::Sender<ApprovalRequest>>);

pub(crate) struct RiffTool {
    pub(crate) name: &'static str,
    effect: Effect,
    /// How to call it, in Markdown.
    doc: &'static str,
}

const fn tool(name: &'static str, effect: Effect, doc: &'static str) -> RiffTool {
    RiffTool { name, effect, doc }
}

use Effect::{IdempotentEffect, NonIdempotentEffect, ReadOnly};

pub(crate) const TOOLS: &[RiffTool] = &[
    tool(
        "make_chart",
        IdempotentEffect,
        include_str!("riff_tools/docs/make_chart.md"),
    ),
    tool(
        "make_diagram",
        IdempotentEffect,
        include_str!("riff_tools/docs/make_diagram.md"),
    ),
    tool(
        "make_scene",
        IdempotentEffect,
        include_str!("riff_tools/docs/make_scene.md"),
    ),
    tool(
        "make_image",
        NonIdempotentEffect,
        include_str!("riff_tools/docs/make_image.md"),
    ),
    tool(
        "check_page",
        NonIdempotentEffect,
        include_str!("riff_tools/docs/check_page.md"),
    ),
    tool(
        "check_sources",
        ReadOnly,
        include_str!("riff_tools/docs/check_sources.md"),
    ),
    tool(
        "research_parallel",
        ReadOnly,
        include_str!("riff_tools/docs/research_parallel.md"),
    ),
    tool(
        "run_trial",
        NonIdempotentEffect,
        include_str!("riff_tools/docs/run_trial.md"),
    ),
    tool(
        "search_web",
        IdempotentEffect,
        include_str!("riff_tools/docs/search_web.md"),
    ),
    tool(
        "fetch_page",
        IdempotentEffect,
        include_str!("riff_tools/docs/fetch_page.md"),
    ),
];

pub(crate) fn find(name: &str) -> Option<&'static RiffTool> {
    TOOLS.iter().find(|tool| tool.name == name)
}

impl RiffTool {
    /// The description, marked so that it is sent once per conversation.
    pub(crate) fn described(&self) -> String {
        format!(
            "<tool name=\"{}\">\n{}\n</tool>\n",
            self.name,
            self.doc.trim()
        )
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::builtin(self.name, self.name, json!({"type": "object"}), self.effect)
    }

    /// An input error, with the description when the conversation does not have it yet.
    fn misuse(&self, error: impl std::fmt::Display, described: bool) -> ToolOutput {
        let help = if described {
            format!("See the description of `{}` above.", self.name)
        } else {
            self.described()
        };
        ToolOutput::error(format!("{}: {error}\n\n{help}", self.name))
    }
}

/// Why a riff tool did not do its work: something to tell the model, or the end of the turn.
pub(crate) enum Stop {
    /// The input does not fit the tool's description.
    Input(String),
    /// A result to return as it is.
    Say(Box<ToolOutput>),
    Turn(AgentError),
}

impl From<AgentError> for Stop {
    fn from(error: AgentError) -> Self {
        Stop::Turn(error)
    }
}

/// A failure that is not about the shape of the input.
fn failed(message: impl Into<String>) -> Stop {
    Stop::Say(Box::new(ToolOutput::error(message)))
}

type Done = Result<ToolOutput, Stop>;

fn parse<T: DeserializeOwned>(input: &Value) -> Result<T, Stop> {
    serde_json::from_value(input.clone()).map_err(|error| Stop::Input(error.to_string()))
}

/// Runs work that blocks or takes the processor for a while.
async fn blocking_work<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Stop> {
    tokio::task::spawn_blocking(work).await.map_err(|_| {
        Stop::Turn(AgentError::Session(
            "a riff tool stopped unexpectedly".into(),
        ))
    })
}

impl Agent {
    pub(crate) async fn call_riff_tool(
        &self,
        call: &ToolCall,
        channels: Channels<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let Some(engine) = self.riffs() else {
            return Ok(ToolOutput::error("riff tools are not on"));
        };
        let name = call.input.get("tool").and_then(Value::as_str);
        let known = name
            .and_then(find)
            .filter(|tool| engine.web_on() || !matches!(tool.name, "search_web" | "fetch_page"));
        let Some(tool) = known else {
            let names: Vec<&str> = TOOLS.iter().map(|tool| tool.name).collect();
            return Ok(ToolOutput::error(format!(
                "no riff tool is called `{}`. There are: {}. The web tools need the setting `riffs.web`.",
                name.unwrap_or_default(),
                names.join(", ")
            )));
        };
        if self.helper_is_ruled_out(tool.name) {
            return Ok(ToolOutput::error(crate::agent::NO_HELPERS));
        }
        // Some models send the input as text.
        let input = match call.input.get("input") {
            Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
            Some(input) => input.clone(),
            None => Value::Null,
        };
        let inner = ToolCall {
            id: call.id.clone(),
            name: tool.name.to_string(),
            input,
        };
        let described = self.parts_seen().contains(&format!("tool:{}", tool.name));
        if !inner.input.is_object() {
            return Ok(tool.misuse("`input` must be an object", described));
        }
        let started = Instant::now();
        let done = match tool.name {
            "make_chart" | "make_diagram" | "make_scene" => {
                self.draw(tool, &inner, channels, ask, cancel).await
            }
            "make_image" => self.make_image(tool, &inner, channels, ask, cancel).await,
            "check_page" => self.check_page(tool, &inner, channels, ask, cancel).await,
            "check_sources" => {
                self.check_sources(tool, &inner, channels, ask, cancel)
                    .await
            }
            "research_parallel" => self.research(tool, &inner, channels, ask, cancel).await,
            "run_trial" => self.run_trial(tool, &inner, channels, ask, cancel).await,
            "search_web" => self.search_web(tool, &inner, channels, ask, cancel).await,
            _ => self.fetch_page(tool, &inner, channels, ask, cancel).await,
        };
        let mut output = match done {
            Ok(output) => output,
            Err(Stop::Say(output)) => *output,
            Err(Stop::Input(error)) => tool.misuse(error, described),
            Err(Stop::Turn(error)) => return Err(error),
        };
        for part in &mut output.parts {
            if let Part::Text { text } = part {
                *text = clean_text(text)?;
            }
        }
        let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut line = json!({"tool": tool.name, "ms": ms, "ok": !output.is_error});
        if let (Some(line), Some(own)) = (line.as_object_mut(), output.data.as_object()) {
            line.extend(own.clone());
        }
        self.trace_riff("tool", line);
        if let Some(problem) = engine.trace.problem() {
            output.parts.push(Part::Text {
                text: format!("(For the person: {problem})"),
            });
        }
        Ok(output)
    }

    /// Asks the gate, and refuses protected paths, for a riff tool under its own name.
    async fn allow(
        &self,
        tool: &RiffTool,
        call: &ToolCall,
        facts: &CallFacts,
        channels: Channels<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), Stop> {
        for path in facts.reads.iter().chain(&facts.writes) {
            let normal = recode_gate::paths::normalize(path, &self.root);
            if let Some(hit) = self.guarded.check(&normal) {
                return Err(failed(format!(
                    "protected path: {} ({})",
                    hit.path.display(),
                    hit.category
                )));
            }
        }
        let (can_ask, approvals) = channels;
        let spec = tool.spec();
        let outcome = self
            .check_call(
                GateRequest::new(call, &spec, facts)
                    .cwd(&self.root)
                    .can_ask(can_ask || approvals.is_some()),
            )
            .await;
        let decision = self
            .resolve_gate(outcome.decision, call, ask, approvals, cancel)
            .await;
        match decision {
            Decision::Allow if cancel.is_some_and(CancellationToken::is_cancelled) => {
                Err(Stop::Turn(AgentError::Stop(
                    "the turn was interrupted before the tool ran".into(),
                )))
            }
            Decision::Allow => Ok(()),
            Decision::Block { code, message, by } => Err(Stop::Say(Box::new(gate_blocked(
                code.as_str(),
                &message,
                &by,
            )))),
            Decision::Ask { .. } => Err(failed("approval is not available")),
            Decision::AllowModified { .. } => Err(failed("modified calls are not supported")),
        }
    }

    /// Why a research helper may not read these places, if it may not.
    pub(crate) fn outside_research_scope(&self, facts: &CallFacts) -> Option<String> {
        let scope = self.research_scope.as_ref()?;
        let outside = facts.reads.iter().find(|path| !scope.holds(path))?;
        let inside: Vec<String> = scope.paths.iter().map(|path| self.shown(path)).collect();
        Some(format!(
            "`{}` is outside the places given for this question ({}). Give a `path` inside them.",
            self.shown(outside),
            inside.join(", ")
        ))
    }

    /// The web tools as a research helper sees them: by name, with their own inputs.
    pub(crate) fn helper_web_specs(&self) -> Vec<ToolSpec> {
        if !matches!(self.profile, AgentProfile::Researcher)
            || !self.web_engine().is_some_and(|engine| engine.web_on())
        {
            return Vec::new();
        }
        let spec = |name: &str, properties: Value, required: &str| {
            let tool = find(name)?;
            let mut spec = tool.spec();
            spec.description = tool.doc.trim().to_string();
            spec.input_schema = json!({"type": "object", "properties": properties,
                "required": [required], "additionalProperties": false});
            Some(spec)
        };
        let text = || json!({"type": "string"});
        let number = || json!({"type": "integer", "minimum": 0});
        [
            spec(
                "search_web",
                json!({"query": text(), "count": number()}),
                "query",
            ),
            spec(
                "fetch_page",
                json!({"url": text(), "find": text(), "from": number()}),
                "url",
            ),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// A web tool called by a research helper under its own name.
    pub(crate) async fn call_helper_web(
        &self,
        call: &ToolCall,
        cancel: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let Some(tool) = find(&call.name) else {
            return Ok(ToolOutput::error("this tool is not available"));
        };
        let mut never = |_: &Question| Answer::Unavailable;
        let none: Channels<'_> = (false, None);
        let done = if tool.name == "search_web" {
            self.search_web(tool, call, none, &mut never, cancel).await
        } else {
            self.fetch_page(tool, call, none, &mut never, cancel).await
        };
        match done {
            Ok(output) => Ok(output),
            Err(Stop::Say(output)) => Ok(*output),
            Err(Stop::Input(error)) => Ok(tool.misuse(error, true)),
            Err(Stop::Turn(error)) => Err(error),
        }
    }

    /// The project file a tool was asked to write, with an ending it can write.
    fn output_file(&self, named: &str, endings: &[&str]) -> Result<PathBuf, Stop> {
        if named.trim().is_empty() {
            return Err(Stop::Input("`out` names the file to write".into()));
        }
        let path = recode_tools::project_file(&self.root, named.trim()).map_err(Stop::Input)?;
        let ending = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if endings.contains(&ending) {
            return Ok(path);
        }
        Err(Stop::Input(format!(
            "`out` must end in .{}",
            endings.join(" or .")
        )))
    }

    /// Writes files a tool made. The gate has allowed it; a file the model has not read, or that
    /// changed since, is still not replaced.
    async fn write_made(&self, files: Vec<(PathBuf, Vec<u8>)>) -> Result<(), Stop> {
        let paths: Vec<PathBuf> = files.iter().map(|(path, _)| path.clone()).collect();
        let existing: Vec<PathBuf> = paths.iter().filter(|path| path.exists()).cloned().collect();
        if let Some(refusal) = self.refusal_until_paths_read(&existing) {
            return Err(failed(refusal));
        }
        let root = self.root.clone();
        blocking_work(move || {
            files
                .iter()
                .try_for_each(|(path, bytes)| recode_tools::write_bytes(&root, path, bytes))
        })
        .await?
        .map_err(failed)?;
        // The model knows what these files hold: it had them made.
        self.record_read_paths(paths);
        Ok(())
    }

    /// The text of a project file, for a tool the gate has allowed to read it.
    async fn read_text(&self, path: &Path, most: usize) -> Result<String, Stop> {
        let (root, path) = (self.root.clone(), path.to_path_buf());
        let name = self.shown(&path);
        let bytes = blocking_work(move || recode_tools::read_bytes(&root, &path, most))
            .await?
            .map_err(|error| failed(format!("`{name}`: {error}")))?;
        String::from_utf8(bytes).map_err(|_| failed(format!("`{name}` is not UTF-8 text")))
    }

    /// A path as the model names it.
    fn shown(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .display()
            .to_string()
    }
}

#[cfg(test)]
mod tests;
