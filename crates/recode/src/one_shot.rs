//! The prompts given on the command line or stdin, run one after the other: as text, as one JSON summary
//! (`--output-format json`) or as JSON lines (`--stream-json`).

use crate::args::Args;
use crate::flags::{OutputFormatArg, provider_arg_name};
use crate::interrupts::InterruptState;
use crate::live_input::LiveInput;
use crate::permissions::{UnaskedRefusals, unasked_failure};
use crate::prompt_context::{PromptContext, add_context, add_context_blocks, blocks_text};
use crate::providers::Connection;
use crate::spending::{Spending, print_usage};
use crate::terminal::terminal_safe_field;
use crate::turn_print::{self, Turns};
use crate::{bench_cli, line, permissions};
use anyhow::{Context, Result};
use recode_agent::budget::RunBudget;
use recode_agent::{Agent, Update};
use recode_core::{Answer, Block, CancellationToken, Delivery, ModelRef};
use std::path::Path;

/// What JSON output says of a run besides its turns.
pub(crate) struct Reported<'a> {
    pub(crate) cwd: &'a Path,
    pub(crate) saved: Option<line::SavedTake>,
    pub(crate) connection: &'a Connection,
    pub(crate) mcp_hub: Option<&'a recode_mcp::Hub>,
    pub(crate) thinking: bool,
}

/// The messages that came in on stdin or, without any, the prompt. The context goes in the first.
pub(crate) fn prompts(
    prompt: &str,
    queued: Option<Vec<(Vec<Block>, Delivery)>>,
    context: Option<PromptContext>,
) -> Result<Vec<(Vec<Block>, Delivery)>> {
    if let Some(mut queued) = queued {
        if let Some(first) = queued.first_mut() {
            add_context_blocks(&mut first.0, context)?;
        }
        Ok(queued)
    } else {
        let prompt = add_context(prompt, context)?;
        Ok(vec![(
            vec![Block::Text { text: prompt }],
            Delivery::PunchIn,
        )])
    }
}

pub(crate) async fn run(
    agent: &mut Agent,
    args: &Args,
    prompts: &[(Vec<Block>, Delivery)],
    live_input: Option<LiveInput>,
    turns: &Turns<'_>,
    spending: &Spending,
    reported: Reported<'_>,
) -> Result<()> {
    let line_model = args.stream_json.then(|| {
        format!(
            "{}/{}",
            reported.connection.provider.connection(),
            reported.connection.model
        )
    });
    let result = if args.stream_json {
        line::run(
            agent,
            prompts,
            turns.interrupts,
            line::Options {
                cwd: reported.cwd,
                saved: reported.saved,
                model: line_model.as_deref(),
                budget: spending
                    .budget
                    .as_deref()
                    .context("JSON usage meter unavailable")?,
                live_input,
                mcp_hub: reported.mcp_hub,
                partial_messages: args.partial_messages,
                thinking: reported.thinking,
                unasked: turns.unasked,
            },
        )
        .await
    } else if matches!(args.output_format, OutputFormatArg::Json) {
        let mut combined_prompt = Vec::new();
        for (blocks, _) in prompts {
            combined_prompt.push(blocks_text(blocks));
        }
        let single_prompt = combined_prompt.join("\n\n");
        run_json_summary(
            agent,
            &single_prompt,
            turns.interrupts,
            reported.connection,
            spending.budget.as_deref(),
            turns.unasked,
        )
        .await
    } else {
        let mut result = Ok(());
        for (blocks, _) in prompts {
            let prompt = blocks_text(blocks);
            result = turn_print::run(agent, &prompt, turns).await;
            if result.is_err() {
                break;
            }
        }
        result.and_then(|()| unasked_failure(turns.unasked))
    };
    if spending.is_reported
        && let Some(budget) = &spending.budget
    {
        print_usage(&budget.usage()?);
    }
    result
}

/// The provider and model that the summary names.
#[derive(Debug, PartialEq)]
struct AnsweredBy {
    provider: String,
    model: Option<String>,
}

impl AnsweredBy {
    /// `asked` is what the command line calls the provider the run began with, `connection` what that
    /// provider calls itself, and `now` where requests go after the turn.
    fn of(asked: &str, connection: &str, now: Option<ModelRef>) -> Self {
        let Some(now) = now else {
            return Self {
                provider: asked.to_owned(),
                model: None,
            };
        };
        let switched = now.connection != connection;
        Self {
            provider: if switched {
                now.connection
            } else {
                asked.to_owned()
            },
            model: Some(recode_tape::redact::redact_string(&now.model).0),
        }
    }
}

/// What the agent said and used, gathered for the summary.
struct Answered<'a> {
    text: String,
    /// How much of `text` belongs to finished messages.
    kept: usize,
    streamed_any: bool,
    tools: Vec<String>,
    unasked: Option<&'a UnaskedRefusals>,
}

impl Answered<'_> {
    /// Every message begins a paragraph of its own.
    fn say(&mut self, more: &str) {
        let begins = self.kept > 0 && self.text.len() == self.kept;
        if begins && !more.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str(more);
    }

    fn take(&mut self, update: Update<'_>) {
        match update {
            Update::TextDelta(t) => {
                self.streamed_any = true;
                self.say(t);
            }
            Update::Text(t) => {
                if !self.streamed_any {
                    self.say(t);
                }
                self.kept = self.text.len();
            }
            Update::ToolCall(call) => {
                self.streamed_any = false;
                self.kept = self.text.len();
                self.tools.push(call.name.clone());
            }
            // A declined reply's streamed text is not part of the answer.
            Update::Withdrawn => {
                self.streamed_any = false;
                self.text.truncate(self.kept);
            }
            Update::ToolResult(output) => {
                if let Some(unasked) = self.unasked {
                    unasked.observe(output);
                }
            }
            _ => {}
        }
    }
}

async fn run_json_summary(
    agent: &mut Agent,
    prompt: &str,
    interrupts: &InterruptState,
    connection: &Connection,
    budget: Option<&RunBudget>,
    unasked: Option<&UnaskedRefusals>,
) -> Result<()> {
    let cancel = CancellationToken::new();
    let prompt_cancel = cancel.clone();
    interrupts.working(Some(cancel))?;

    let mut answer = Answered {
        text: String::new(),
        kept: 0,
        streamed_any: false,
        tools: Vec::new(),
        unasked,
    };
    let result = agent
        .turn_asking_with_cancel(
            prompt,
            |update| answer.take(update),
            false,
            |_| Answer::Dismissed,
            prompt_cancel,
        )
        .await;
    interrupts.working(None)?;

    let answered_by = AnsweredBy::of(
        provider_arg_name(connection.arg),
        connection.provider.connection(),
        agent.model_in_use(),
    );
    let usage_json = budget
        .and_then(|b| b.usage().ok())
        .map(bench_cli::usage_summary_json)
        .unwrap_or(serde_json::Value::Null);

    let refused = unasked.and_then(UnaskedRefusals::failure);
    match (result, refused) {
        (Ok(()), Some(failure)) => {
            let clean_text = recode_tape::redact::redact_string(answer.text.trim()).0;
            let payload = serde_json::json!({
                "ok": false,
                "provider": answered_by.provider,
                "model": answered_by.model,
                "code": permissions::APPROVAL_UNAVAILABLE,
                "error": failure,
                "text": clean_text,
                "tools": answer.tools,
                "usage": usage_json,
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
            Err(anyhow::anyhow!(failure))
        }
        (Ok(()), None) => {
            let clean_text = recode_tape::redact::redact_string(answer.text.trim()).0;
            let payload = serde_json::json!({
                "ok": true,
                "provider": answered_by.provider,
                "model": answered_by.model,
                "text": clean_text,
                "tools": answer.tools,
                "usage": usage_json,
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
            Ok(())
        }
        (Err(err), _) => {
            let payload = serde_json::json!({
                "ok": false,
                "provider": answered_by.provider,
                "model": answered_by.model,
                "error": terminal_safe_field(&format!("{err:#}")),
                "tools": answer.tools, "usage": usage_json,
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
            Err(anyhow::anyhow!("{err:#}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(now: Option<ModelRef>) -> (String, Option<String>) {
        let answered = AnsweredBy::of("anthropic", "my-proxy", now);
        (answered.provider, answered.model)
    }

    #[test]
    fn the_summary_names_the_model_that_answers_now() {
        let asked = ModelRef::new("my-proxy", "claude-opus-5-5");
        assert_eq!(
            named(Some(asked)),
            ("anthropic".into(), Some("claude-opus-5-5".into()))
        );
        let other = ModelRef::new("deepseek", "deepseek-flash");
        assert_eq!(
            named(Some(other)),
            ("deepseek".into(), Some("deepseek-flash".into()))
        );
    }

    #[test]
    fn a_model_that_nobody_knows_is_not_named() {
        assert_eq!(named(None), ("anthropic".into(), None));
    }
}
