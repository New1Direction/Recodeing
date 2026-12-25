//! A project, a home and a scripted model for the riff tests.
#![allow(dead_code)]

use recode_agent::{Agent, RiffOptions, Update};
use recode_core::paths::Dirs;
use recode_core::{Block, ModelRequest, Part};
use recode_llm::{MockProvider, MockScript, MockStep};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

pub struct Setup {
    _tmp: tempfile::TempDir,
    pub project: PathBuf,
    pub dirs: Dirs,
}

/// A project and a home of their own, so the person's real riff folders are never read.
pub fn setup() -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let (project, home) = (base.join("project"), base.join("home"));
    fs::create_dir(&project).unwrap();
    fs::create_dir(&home).unwrap();
    let dirs = Dirs {
        config: home.join("config"),
        data: home.join("data"),
        cache: home.join("cache"),
        home,
    };
    Setup {
        _tmp: tmp,
        project,
        dirs,
    }
}

pub struct Run {
    pub agent: Agent,
    pub provider: Arc<MockProvider>,
}

impl Setup {
    pub fn agent(&self, steps: Vec<MockStep>) -> Run {
        let mut script = MockScript::new();
        for step in steps {
            script = script.step(step);
        }
        self.scripted(script)
    }

    pub fn scripted(&self, script: MockScript) -> Run {
        let provider = Arc::new(MockProvider::new("mock", script));
        let agent = Agent::new(provider.clone(), "mock", &self.project, &self.dirs.home).unwrap();
        Run { agent, provider }
    }

    /// An agent with built-in riffs, a trace, and options changed by `change`.
    pub fn with_riffs(&self, steps: Vec<MockStep>, change: impl FnOnce(&mut RiffOptions)) -> Run {
        let mut run = self.agent(steps);
        self.enable(&mut run, change);
        run
    }

    pub fn enable(&self, run: &mut Run, change: impl FnOnce(&mut RiffOptions)) {
        let mut options = RiffOptions {
            trace_dir: Some(self.dirs.data.join("riff-traces")),
            ..RiffOptions::default()
        };
        change(&mut options);
        run.agent
            .enable_riffs(self.dirs.clone(), Vec::new(), options);
    }

    pub fn riff(&self, folder: &str, name: &str, body: &str) {
        let dir = self.project.join(folder).join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: a test riff\n---\n{body}\n"),
        )
        .unwrap();
    }

    /// Every line of every trace.
    pub fn trace(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for entry in fs::read_dir(self.dirs.data.join("riff-traces")).unwrap() {
            for line in fs::read_to_string(entry.unwrap().path()).unwrap().lines() {
                out.push(serde_json::from_str(line).unwrap());
            }
        }
        out
    }
}

impl Run {
    /// Runs a message and returns the notices shown to the person.
    pub async fn turn(&mut self, prompt: &str) -> Vec<String> {
        let mut notices = Vec::new();
        self.agent
            .turn(prompt, |update| {
                if let Update::Notice(text) = update {
                    notices.push(text.to_string());
                }
            })
            .await
            .unwrap();
        notices
    }

    pub fn first_request(&self) -> ModelRequest {
        self.provider.requests().remove(0)
    }

    /// The text of every tool result the model was sent, in order.
    pub fn results(&self) -> Vec<String> {
        let last = self.provider.last_request().unwrap();
        let mut out = Vec::new();
        for message in &last.messages {
            for block in &message.blocks {
                if let Block::ToolResult { parts, .. } = block {
                    let texts: Vec<&str> = parts
                        .iter()
                        .filter_map(|part| match part {
                            Part::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect();
                    out.push(texts.join("\n"));
                }
            }
        }
        out
    }
}

pub fn text(text: &str) -> MockStep {
    MockStep::text(text)
}

pub fn call(name: &str, input: Value) -> MockStep {
    MockStep::tool(name, input)
}

/// A riff tool, called the way a model does.
pub fn tool(name: &str, input: Value) -> MockStep {
    MockStep::tool("use_riff_tool", json!({"tool": name, "input": input}))
}

/// Every text in a request's messages.
pub fn all_text(request: &ModelRequest) -> String {
    let mut out = String::new();
    for message in &request.messages {
        for block in &message.blocks {
            if let Block::Text { text } = block {
                out.push_str(text);
                out.push('\n');
            }
        }
    }
    out
}
