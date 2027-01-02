//! The turn loop: one request after another until the model stops or a limit is reached.
//!
//! Here is only what follows what. A step's parts are in files of their own: [`super::request`] is what is sent,
//! [`super::reply`] what comes back and what the journal keeps, [`super::calls`] runs tools, [`super::results`]
//! gives the model what they found, and [`super::finish`] is what runs before a turn may end.

use super::calls::CallsWith;
use crate::check_run::interrupted;
use crate::*;

impl Agent {
    pub(crate) async fn run_turn(
        &mut self,
        prompt: Vec<Block>,
        run: Option<&RunId>,
        callbacks: (
            &mut impl FnMut(Update<'_>),
            &mut impl FnMut(TurnObservation<'_>),
            &mut impl FnMut(TurnProgress),
            InteractionChannels<'_>,
            impl FnMut() -> Option<Vec<Block>>,
        ),
        can_ask: bool,
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: &CancellationToken,
    ) -> Result<Option<(u64, u64)>, AgentError> {
        let (on_update, on_observation, on_progress, channels, mut steering) = callbacks;
        let began = self.messages.len();
        self.begin_turn(prompt, on_update, on_observation).await?;
        let mut tools = self.offered_tools_for_turn(cancel).await?;
        let effects = run.cloned().unwrap_or_default();
        let with = CallsWith {
            run,
            effects: &effects,
            can_ask,
            channels,
            cancel,
        };
        let max_requests = self.turn_request_limit();
        let _awake = self.begin_persistent(on_update)?;
        self.turn_requests_started = 0;
        let mut warned_about_context = false;
        let mut last_context: Option<(u64, u64)> = None;
        let mut verify_nudged = false;
        let mut second_ear_reviewed = false;
        let mut rolling = self.start_rolling(on_update).await?;
        self.turn = super::TurnSoFar::begun(&self.messages, began);
        for index in 0..max_requests {
            if cancel.is_cancelled() {
                return Err(interrupted());
            }
            self.wait_if_paused(cancel, on_update).await?;
            self.check_time(index)?;
            let unplugged_prompt = self.unplugged_prompt();
            let mut request = self.step_request(index, unplugged_prompt.as_deref(), &tools)?;
            // Admitted once the request is whole, so its worst case counts everything it sends,
            // and, with a saved take, claimed there, so other processes count it now too. The
            // permit counts the request even when this turn returns early or is cancelled.
            let mut in_flight = match &self.budget {
                Some(budget) => {
                    let (budget, server_tools) = (budget.clone(), self.offered_server_tools());
                    let journaled = self.session.is_some();
                    let permit = self
                        .admit_request(&budget, &mut request, server_tools, journaled, on_update)
                        .await?;
                    request.max_output_tokens = request.max_output_tokens.min(permit.output());
                    Some(permit)
                }
                None => {
                    request.server_tools = self.offered_server_tools();
                    None
                }
            };
            let request_hash = self.checked.check(&mut request)?;
            let call_id = self.note_sent(run, request_hash.clone()).await?;
            self.record_request(&request, &request_hash);
            self.turn_requests_started = index.saturating_add(1);
            let step = u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX);
            on_observation(TurnObservation::RequestStarted { step });
            let (priced_model, tempo) = (request.model.clone(), request.tempo);
            if let Some(permit) = &mut in_flight {
                permit.mark_sent();
            }
            let mut wait = self.persistent.wait.take();
            let reply = match self.provider.stream(request, cancel.clone()).await {
                Ok(stream) => {
                    super::reply::drain_reply(
                        stream,
                        self.stream_deltas,
                        step,
                        &mut wait,
                        on_update,
                        on_observation,
                        &mut |progress| {
                            self.record(|recorder| recorder.first_word());
                            on_progress(progress);
                        },
                    )
                    .await
                }
                Err(error) => Err(error),
            };
            self.persistent.wait = wait;
            let cost = self.reply_cost(&priced_model, tempo, &reply);
            // The claim ends once the request is journaled: its cost is then in the take's totals.
            let claim = match in_flight {
                Some(permit) => permit.settle(
                    reply.as_ref().ok().map(|completion| &completion.usage),
                    cost,
                )?,
                None => None,
            };
            if let (Some(state), Ok(completion)) = (self.unplugged.as_mut(), &reply) {
                state.meter.record(&completion.usage, cost);
                state.restore = None;
            }
            let mut completion = match reply {
                Ok(completion) => {
                    self.note_answer(on_update);
                    completion
                }
                Err(error) => {
                    self.note_failed(call_id, &error, claim, cost).await?;
                    self.record(|recorder| recorder.request_failed(error.code(), cost));
                    if self.edit_was_refused(&error, on_update).await?
                        || self.waited(&error, cost, on_update, cancel).await?
                    {
                        continue;
                    }
                    return Err(error.into());
                }
            };
            if self.stream_deltas || self.redact_prose {
                redact_message_prose(&mut completion.message);
            }
            let context_window = self
                .provider
                .caps(&self.model)
                .context_window
                .filter(|w| *w > 0);
            if let (Some(used), Some(window)) =
                (observed_context_used(&completion.usage), context_window)
            {
                last_context = Some((used, window));
            }
            if !self.bounce.enabled
                && !warned_about_context
                && let Some(notice) =
                    context_warning(&completion.usage, context_window, self.session.is_some())
            {
                on_update(Update::Notice(&notice));
                warned_about_context = true;
            }
            let different_model = completion.served_by.is_some();
            // A declined reply that another model answers is not kept (`agent::refusal`).
            let switching = self.switches_on(&completion.stop);
            let reply_clean = require_clean(&serde_json::to_value(&completion.message)?).is_ok()
                && require_clean(&serde_json::to_value(&completion.stop)?).is_ok();
            let keep = reply_clean && !different_model && !switching;
            self.note_completed(call_id, &completion, (claim, cost), reply_clean, keep)
                .await?;
            self.record(|recorder| recorder.replied(&completion, cost, reply_clean, keep));
            if keep && (!cancel.is_cancelled() || self.is_stopped(cancel)) {
                on_observation(TurnObservation::AssistantMessage(&completion.message));
            }
            on_observation(TurnObservation::ModelCompleted {
                step,
                usage: completion.usage,
                context_window,
            });
            if different_model {
                self.model_stop = Some(StopReason::Other {
                    name: super::refusal::DIFFERENT_MODEL.into(),
                });
                return Err(AgentError::Stop(
                    "the provider answered using a different model; the turn stopped before acting on its reply".into(),
                ));
            }
            if cancel.is_cancelled() {
                // The saved conversation has this reply already.
                if keep {
                    self.messages.push(completion.message);
                }
                return Err(interrupted());
            }
            if !reply_clean {
                let last = index + 1 == max_requests;
                self.withhold_reply(&completion, last, on_update).await?;
                continue;
            }
            if switching {
                self.switch_after_refusal(&completion.stop, on_update);
                continue;
            }
            for block in &completion.message.blocks {
                if let Block::Text { text } = block {
                    on_update(Update::Text(text));
                }
            }
            let calls = tools.calls_in(&completion.message);
            let stop = completion.stop;
            self.messages.push(completion.message);
            match stop {
                StopReason::EndTurn if calls.is_empty() => {
                    if index + 1 == max_requests {
                        self.stop_background_helpers(
                            &format!("the turn reached its limit of {max_requests} model requests"),
                            on_update,
                            on_observation,
                        )
                        .await?;
                        self.must_go_on(&mut rolling, false, on_update, cancel)
                            .await?;
                        return Ok(last_context);
                    }
                    let mut delivered = self
                        .append_steering(&mut steering, on_update, on_observation, cancel)
                        .await?;
                    delivered += self
                        .deliver_finished_helpers(on_update, on_observation)
                        .await?;
                    if delivered > 0 {
                        continue;
                    }
                    // The reply is done but helpers still run: their reports come before the end.
                    if self
                        .wait_for_helpers(on_update, on_observation, cancel)
                        .await?
                        > 0
                    {
                        continue;
                    }
                    if !verify_nudged && self.nudge_to_verify(on_update).await? {
                        verify_nudged = true;
                        continue;
                    }
                    if self
                        .second_ear_objects(&mut second_ear_reviewed, on_update, cancel)
                        .await?
                    {
                        continue;
                    }
                    if self
                        .must_go_on(&mut rolling, true, on_update, cancel)
                        .await?
                    {
                        continue;
                    }
                    return Ok(last_context);
                }
                // A search of the provider's own takes long. It goes on when the conversation comes back
                // as it is.
                StopReason::PauseTurn if calls.is_empty() && index + 1 < max_requests => {}
                StopReason::ToolUse if !calls.is_empty() => {
                    if index + 1 == max_requests {
                        return Err(self.out_of_requests(max_requests, &calls).await);
                    }
                    let (results, question_closed) = self
                        .run_calls(
                            &calls,
                            &mut tools,
                            &mut rolling,
                            with,
                            ask,
                            on_update,
                            on_observation,
                        )
                        .await?;
                    let step_paths = collect_tool_call_paths(&calls, &results, &self.root);
                    let result_bytes = super::results::results_size(&results);
                    if self
                        .take_results(results, index + 1, question_closed, on_update)
                        .await?
                    {
                        // The last observed size is from before the edit; the next reply
                        // measures the edited context.
                        last_context = None;
                    }
                    self.stop_if_stuck()?;
                    self.activate_nested_guidance(&step_paths, !question_closed)
                        .await?;
                    let delivered = self
                        .append_steering(&mut steering, on_update, on_observation, cancel)
                        .await?;
                    if delivered > 0 {
                        self.begin_loop_breaker();
                    }
                    self.deliver_finished_helpers(on_update, on_observation)
                        .await?;
                    // The person closed a question without answering: the turn ends here, so the
                    // model does not choose for them. A message they sent meanwhile answers it, and
                    // the turn goes on with that.
                    if question_closed && delivered == 0 {
                        // Running helpers still report; the reports are saved for the next turn.
                        self.wait_for_all_helpers(on_update, on_observation, cancel)
                            .await?;
                        return Ok(last_context);
                    }
                    self.compact_if_due(
                        &mut last_context,
                        (result_bytes, run),
                        on_update,
                        on_observation,
                        cancel,
                    )
                    .await;
                }
                other => {
                    let message = self.stop_message(&other)?;
                    self.model_stop = Some(other);
                    return Err(AgentError::Stop(message));
                }
            }
        }
        Err(AgentError::Limit(max_requests))
    }
}
