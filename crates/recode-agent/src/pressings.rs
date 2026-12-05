//! The Pressings tools for Recodeing's own agent: the seven tools of `recode-pressing@v1`, with
//! the same definitions `recode press mcp` offers other agents. Every call goes through the gate
//! first, with the files a publish would read named as reads.

use crate::{Agent, AgentError, ApprovalRequest, gate_blocked};
use recode_core::{
    Answer, CallFacts, CancellationToken, Effect, Question, ToolCall, ToolOutput, ToolSpec,
};
use recode_gate::{Decision, GateRequest};
use recode_press::contract::{self, ToolEffect};
use recode_press::ops;
use tokio::sync::mpsc;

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
        let Some(press) = self.pressings.clone() else {
            return Ok(ToolOutput::error(
                "Pressings is not available in this session",
            ));
        };
        let facts = CallFacts {
            reads: contract::file_paths(&call.input),
            ..CallFacts::default()
        };
        let (can_ask, approvals) = gate_channels;
        let outcome = self
            .gate
            .check(
                GateRequest::new(call, spec, &facts)
                    .cwd(&self.root)
                    .can_ask(can_ask || approvals.is_some()),
            )
            .await;
        let decision = self
            .resolve_gate(outcome.decision, call, ask, approvals, cancel)
            .await;
        match decision {
            Decision::Allow => {}
            Decision::Block { code, message, by } => {
                return Ok(gate_blocked(code.as_str(), &message, &by));
            }
            Decision::Ask { .. } => {
                return Ok(ToolOutput::error(format!(
                    "approval is required before running {}",
                    call.name
                )));
            }
            Decision::AllowModified { .. } => {
                return Ok(ToolOutput::error(format!(
                    "modified {} calls are not supported",
                    call.name
                )));
            }
        }
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(AgentError::Stop(
                "the turn was interrupted before the tool ran".into(),
            ));
        }
        let author = format!("Recodeing ({})", self.model);
        let name = call.name.clone();
        let input = call.input.clone();
        let outcome =
            tokio::task::spawn_blocking(move || ops::call(&press, &name, input, &author)).await;
        Ok(match outcome {
            Ok(Ok(value)) => {
                let text =
                    serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
                ToolOutput::ok(text).with_data(value)
            }
            Ok(Err(error)) => ToolOutput::error(error.0),
            Err(_) => ToolOutput::error(format!(
                "{} stopped unexpectedly; check the gallery before trying again",
                call.name
            )),
        })
    }
}
