//! The Pressings tools for Recodeing's own agent: the seven tools of `recode-pressing@v1`, with
//! the same definitions `recode press mcp` offers other agents. Every call goes through the gate
//! first, with the files a publish would read named as reads.

use crate::{Agent, AgentError, ApprovalRequest};
use recode_core::{
    Answer, CallFacts, CancellationToken, Effect, Question, ToolCall, ToolOutput, ToolSpec,
};
use recode_gate::GateRequest;
use recode_press::contract::{self, ToolEffect};
use recode_press::{Press, ops};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// Starts the Pressings server if it is not running, so links in results open. Set by the
/// program that hosts the agent; it runs off the async threads.
pub type StartServer = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// Where the agent's pressings go: a store already open, or Recodeing's data folder, whose
/// `pressings/` is opened (and made) on the first Pressings call. A session that publishes
/// nothing leaves nothing on disk.
pub(crate) enum Source {
    Open(Arc<Press>),
    Folder {
        data: PathBuf,
        opened: Mutex<Option<Arc<Press>>>,
    },
}

impl Source {
    pub(crate) fn folder(data: PathBuf) -> Source {
        Source::Folder {
            data,
            opened: Mutex::new(None),
        }
    }

    /// The store, opening it the first time. Touches the disk, so call it off the async threads.
    fn press(&self) -> Result<Arc<Press>, String> {
        match self {
            Source::Open(press) => Ok(press.clone()),
            Source::Folder { data, opened } => {
                let mut opened = opened
                    .lock()
                    .map_err(|_| "Pressings is unavailable in this session".to_owned())?;
                if let Some(press) = opened.as_ref() {
                    return Ok(press.clone());
                }
                let press = Arc::new(
                    Press::open(data)
                        .map_err(|e| format!("Pressings could not open its folder: {e}"))?,
                );
                *opened = Some(press.clone());
                Ok(press)
            }
        }
    }
}

/// The seven tools, as built-in tool specs.
pub(crate) fn specs() -> Vec<ToolSpec> {
    contract::tool_defs()
        .into_iter()
        .map(|def| {
            let effect = match def.effect {
                ToolEffect::ReadOnly => Effect::ReadOnly,
                ToolEffect::Idempotent => Effect::IdempotentEffect,
                ToolEffect::NonIdempotent => Effect::NonIdempotentEffect,
            };
            ToolSpec::builtin(def.name, def.description, def.input_schema, effect)
        })
        .collect()
}

impl Agent {
    pub(crate) async fn call_pressing(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        gate_channels: (bool, Option<&mpsc::Sender<ApprovalRequest>>),
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let Some(source) = self.pressings.clone() else {
            return Ok(ToolOutput::error(
                "Pressings is not available in this session",
            ));
        };
        let facts = CallFacts {
            reads: contract::file_paths(&call.input),
            ..CallFacts::default()
        };
        let (can_ask, approvals) = gate_channels;
        let request = GateRequest::new(call, spec, &facts);
        let refused = self
            .admit(request, (can_ask, approvals), ask, cancel)
            .await?;
        if let Some(refused) = refused {
            return Ok(refused);
        }
        let author = format!("Recodeing ({})", self.model);
        let name = call.name.clone();
        let input = call.input.clone();
        let start = self
            .pressings_server
            .clone()
            .filter(|_| name != "pressing_guide");
        let outcome = tokio::task::spawn_blocking(move || {
            // Before the call, so the link in its result points at a running server.
            let not_started = start.and_then(|start| start().err());
            let press = source.press()?;
            let value = ops::call(&press, &name, input, &author).map_err(|error| error.0)?;
            Ok::<_, String>((value, not_started))
        })
        .await;
        Ok(match outcome {
            Ok(Ok((value, not_started))) => {
                let mut text =
                    serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
                if let Some(reason) = not_started {
                    text.push_str(&format!(
                        "\n\nThe Pressings server could not start ({reason}), so links will not \
                         open until `recode press serve` runs."
                    ));
                }
                ToolOutput::ok(text).with_data(value)
            }
            Ok(Err(error)) => ToolOutput::error(error),
            Err(_) => ToolOutput::error(format!(
                "{} stopped unexpectedly; check the gallery before trying again",
                call.name
            )),
        })
    }
}
