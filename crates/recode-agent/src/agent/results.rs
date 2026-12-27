//! What goes back to the model after its tool calls, and in Unplugged mode the context that it wrote itself.

use crate::*;

/// About how much of the results counts as context. A picture counts as 2 KiB.
pub(super) fn results_size(results: &[Block]) -> usize {
    results
        .iter()
        .map(|block| match block {
            Block::ToolResult { parts, .. } => parts
                .iter()
                .map(|p| match p {
                    recode_core::Part::Text { text } => text.len(),
                    recode_core::Part::Image { .. } => 2048,
                })
                .sum(),
            _ => 0,
        })
        .sum()
}

impl Agent {
    /// Adds the results of step `step` to the conversation. `true` when the model edited its context file: that is
    /// its conversation from now on. `ends` says that no request follows at once.
    pub(super) async fn take_results(
        &mut self,
        mut results: Vec<Block>,
        step: usize,
        ends: bool,
        on_update: &mut impl FnMut(Update<'_>),
    ) -> Result<bool, AgentError> {
        let mut adopted: Option<(Vec<Message>, usize)> = None;
        if self.unplugged.is_some() {
            let view = self.meter_view(step);
            if let Some(state) = self.unplugged.as_mut() {
                let outcome = state.check_comp(&self.messages, &results);
                let note = unplugged::comp_note(&outcome);
                let line = state.meter.line(&view, note.as_deref());
                on_update(Update::Meter(&line));
                results.push(Block::text(line));
                match outcome {
                    unplugged::CompOutcome::Adopted {
                        prefix,
                        written_len,
                        ..
                    } => adopted = Some((prefix, written_len)),
                    unplugged::CompOutcome::Rejected(_) => on_update(Update::Notice(
                        "The model's edit to its context file was not used; its meter line says why.",
                    )),
                    _ => {}
                }
            }
        }
        let message = Message::tool_results(results);
        match adopted {
            Some((prefix, written_len)) => {
                let mut before = self.messages.clone();
                before.push(message.clone());
                let mut view = prefix;
                view.extend(self.messages[written_len..].iter().cloned());
                view.push(message);
                self.reframe_unplugged(
                    "Your edited context file is now your context. The full record is kept outside it.",
                    view,
                )
                .await?;
                if let Some(state) = self.unplugged.as_mut() {
                    state.restore = Some(before);
                }
                on_update(Update::Notice("The model edited its own context."));
                Ok(true)
            }
            None => {
                // The next request carries the results, unless a question the person
                // closed ends the turn, which can first wait long for helpers.
                if ends {
                    self.append_message(&message).await?;
                } else {
                    self.append_message_for_request(&message).await?;
                }
                self.messages.push(message);
                Ok(false)
            }
        }
    }

    /// `true` when the provider refused a request that was built from the model's edited context. It did no work
    /// (rule 7), so the context from before the edit comes back and the model is told why. This happens at most
    /// once per edit.
    pub(super) async fn edit_was_refused(
        &mut self,
        error: &LlmError,
        on_update: &mut impl FnMut(Update<'_>),
    ) -> Result<bool, AgentError> {
        let LlmError::InvalidRequest { status, message } = error else {
            return Ok(false);
        };
        let state = self.unplugged.as_mut();
        let Some(previous) = state.and_then(|state| state.restore.take()) else {
            return Ok(false);
        };
        let reason = clean_text(&clipped_first_line(message, 300))
            .unwrap_or_else(|_| "details withheld".into());
        self.reframe_unplugged(
            &format!(
                "The provider refused the request built from your edited context (HTTP {status}: {reason}). This is the context from before that edit; the context file shows it."
            ),
            previous,
        )
        .await?;
        on_update(Update::Notice(
            "The provider refused the model's edited context; the context from before the edit is back.",
        ));
        Ok(true)
    }
}
