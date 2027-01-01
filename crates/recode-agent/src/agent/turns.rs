//! The ways a front end starts a turn, and the tools a turn offers.

use super::stopped::EndedBy;
use crate::*;

impl Agent {
    pub(crate) fn mechanical_followup_effort(
        &self,
        step_index: usize,
    ) -> Option<recode_core::Effort> {
        if step_index < 2 || self.unplugged.is_some() {
            return None;
        }
        let caps = recode_llm::caps::caps(&self.model);
        if !caps.efforts.contains(&recode_core::Effort::Low) {
            return None;
        }
        let len = self.messages.len();
        if len < 2 {
            return None;
        }
        let last = &self.messages[len - 1];
        if last.meta.kind != recode_core::MessageKind::ToolResults {
            return None;
        }
        let all_ok = !last.blocks.is_empty()
            && last.blocks.iter().all(|b| {
                matches!(
                    b,
                    Block::ToolResult {
                        is_error: false,
                        ..
                    }
                )
            });
        if !all_ok {
            return None;
        }
        let prev_calls = self.messages[len - 2].tool_calls();
        let all_mechanical = !prev_calls.is_empty()
            && prev_calls.iter().all(|c| {
                matches!(
                    c.name.as_str(),
                    "read_file"
                        | "list_files"
                        | "find_files"
                        | "search_code"
                        | "list_symbols"
                        | "code_graph"
                        | "code_impact"
                        | "patch"
                        | "execute_command"
                        | "find_mcp_tools"
                )
            });
        all_mechanical.then_some(recode_core::Effort::Low)
    }

    /// Run one user message, preserving the conversation for subsequent turns.
    pub async fn turn(
        &mut self,
        prompt: &str,
        on_update: impl FnMut(Update<'_>),
    ) -> Result<(), AgentError> {
        self.turn_asking(prompt, on_update, false, |_| Answer::Unavailable)
            .await
    }

    /// Run one message with a front end capable of answering permission and choice questions.
    pub async fn turn_asking(
        &mut self,
        prompt: &str,
        on_update: impl FnMut(Update<'_>),
        can_ask: bool,
        ask: impl FnMut(&Question) -> Answer,
    ) -> Result<(), AgentError> {
        let cancel = self.execution.cancel.clone().unwrap_or_default();
        self.turn_asking_with_cancel(prompt, on_update, can_ask, ask, cancel)
            .await
    }

    /// Run a turn that can be interrupted. This token also controls its commands and takes
    /// precedence over the execution-options token. A started command may already have changed
    /// files; cancellation never retries it or implies rollback.
    pub async fn turn_asking_with_cancel(
        &mut self,
        prompt: &str,
        on_update: impl FnMut(Update<'_>),
        can_ask: bool,
        ask: impl FnMut(&Question) -> Answer,
        cancel: CancellationToken,
    ) -> Result<(), AgentError> {
        self.turn_asking_observed_with_cancel(prompt, on_update, |_| {}, can_ask, ask, cancel)
            .await
    }

    /// Run an interruptible turn while also observing completed structured messages and tools.
    /// An observation is not evidence that a failed or interrupted turn completed successfully.
    pub async fn turn_asking_observed_with_cancel(
        &mut self,
        prompt: &str,
        on_update: impl FnMut(Update<'_>),
        on_observation: impl FnMut(TurnObservation<'_>),
        can_ask: bool,
        ask: impl FnMut(&Question) -> Answer,
        cancel: CancellationToken,
    ) -> Result<(), AgentError> {
        self.turn_observed_inner(
            vec![Block::text(prompt)],
            (on_update, on_observation, |_| {}),
            (can_ask, ask, None, None),
            cancel,
            || None,
        )
        .await
    }

    /// Run an interruptible turn with an asynchronous channel for model choices. Permission
    /// decisions remain unavailable; closing the channel or cancelling never supplies a guess.
    pub async fn turn_observed_with_choices(
        &mut self,
        prompt: &str,
        on_update: impl FnMut(Update<'_>),
        on_observation: impl FnMut(TurnObservation<'_>),
        choices: mpsc::Sender<ChoiceRequest>,
        cancel: CancellationToken,
    ) -> Result<(), AgentError> {
        self.turn_observed_inner(
            vec![Block::text(prompt)],
            (on_update, on_observation, |_| {}),
            (
                false,
                |_: &Question| Answer::Unavailable,
                Some(choices),
                None,
            ),
            cancel,
            || None,
        )
        .await
    }

    /// Run an interruptible turn with separate channels for model choices and single-call gate
    /// approvals. Dropped channels, invalid answers and cancellation never approve a call.
    pub async fn turn_observed_with_interactions(
        &mut self,
        prompt: &str,
        on_update: impl FnMut(Update<'_>),
        on_observation: impl FnMut(TurnObservation<'_>),
        choices: mpsc::Sender<ChoiceRequest>,
        approvals: Option<mpsc::Sender<ApprovalRequest>>,
        cancel: CancellationToken,
    ) -> Result<(), AgentError> {
        self.turn_observed_inner(
            vec![Block::text(prompt)],
            (on_update, on_observation, |_| {}),
            (
                false,
                |_: &Question| Answer::Unavailable,
                Some(choices),
                approvals,
            ),
            cancel,
            || None,
        )
        .await
    }

    /// Run a turn with content-free response progress as well as choices and gate approvals.
    /// Progress can be absent or delayed when a provider buffers its response; it is not a
    /// checked message, live text, or evidence that the request will succeed.
    pub async fn turn_observed_with_progress(
        &mut self,
        prompt: &str,
        on_update: impl FnMut(Update<'_>),
        on_observation: impl FnMut(TurnObservation<'_>),
        on_progress: impl FnMut(TurnProgress),
        interactions: (
            mpsc::Sender<ChoiceRequest>,
            Option<mpsc::Sender<ApprovalRequest>>,
        ),
        cancel: CancellationToken,
    ) -> Result<(), AgentError> {
        self.turn_observed_inner(
            vec![Block::text(prompt)],
            (on_update, on_observation, on_progress),
            (
                false,
                |_: &Question| Answer::Unavailable,
                Some(interactions.0),
                interactions.1,
            ),
            cancel,
            || None,
        )
        .await
    }

    /// Run an interruptible turn with an optional source of queued mid-turn user text.
    ///
    /// The callback is polled only after an entire model reply and its tool results have been
    /// recorded, never between a tool call and its result. Text is redacted and appended before
    /// the next request. A cancelled or failed turn never retries pending work. Once the last
    /// permitted request returns a final answer, the callback is not polled and the caller keeps
    /// its remaining messages. Providers may charge for the additional requests.
    pub async fn turn_observed_with_steering(
        &mut self,
        prompt: &str,
        callbacks: (
            impl FnMut(Update<'_>),
            impl FnMut(TurnObservation<'_>),
            impl FnMut(TurnProgress),
        ),
        interactions: (
            mpsc::Sender<ChoiceRequest>,
            Option<mpsc::Sender<ApprovalRequest>>,
        ),
        mut next_steering: impl FnMut() -> Option<String>,
        cancel: CancellationToken,
    ) -> Result<(), AgentError> {
        self.turn_observed_inner(
            vec![Block::text(prompt)],
            callbacks,
            (
                false,
                |_: &Question| Answer::Unavailable,
                Some(interactions.0),
                interactions.1,
            ),
            cancel,
            move || next_steering().map(|text| vec![Block::text(text)]),
        )
        .await
    }

    /// Run an interruptible turn starting from structured user content blocks (text, images,
    /// documents) and optional structured mid-turn steering blocks.
    pub async fn turn_blocks_observed_with_steering(
        &mut self,
        blocks: Vec<Block>,
        callbacks: (
            impl FnMut(Update<'_>),
            impl FnMut(TurnObservation<'_>),
            impl FnMut(TurnProgress),
        ),
        interactions: (
            mpsc::Sender<ChoiceRequest>,
            Option<mpsc::Sender<ApprovalRequest>>,
        ),
        next_steering: impl FnMut() -> Option<Vec<Block>>,
        cancel: CancellationToken,
    ) -> Result<(), AgentError> {
        self.turn_observed_inner(
            blocks,
            callbacks,
            (
                false,
                |_: &Question| Answer::Unavailable,
                Some(interactions.0),
                interactions.1,
            ),
            cancel,
            next_steering,
        )
        .await
    }

    async fn turn_observed_inner(
        &mut self,
        prompt: Vec<Block>,
        callbacks: (
            impl FnMut(Update<'_>),
            impl FnMut(TurnObservation<'_>),
            impl FnMut(TurnProgress),
        ),
        interaction: (
            bool,
            impl FnMut(&Question) -> Answer,
            Option<mpsc::Sender<ChoiceRequest>>,
            Option<mpsc::Sender<ApprovalRequest>>,
        ),
        cancel: CancellationToken,
        steering: impl FnMut() -> Option<Vec<Block>>,
    ) -> Result<(), AgentError> {
        let (mut on_update, mut on_observation, mut on_progress) = callbacks;
        let (can_ask, mut ask, choices, approvals) = interaction;
        self.model_stop = None;
        if self.is_stopped_before_it_begins(&cancel) {
            return Ok(());
        }
        if cancel.is_cancelled() {
            return Err(AgentError::Stop(
                "the turn was cancelled before it started".into(),
            ));
        }
        if self.failed {
            return Err(AgentError::Stop(super::stopped::NOT_WHOLE.into()));
        }
        self.check_persistent()?;
        self.withheld_replies = 0;
        // Before anything is recorded, so that a message a hook objects to leaves no trace.
        self.begin_hooks();
        self.begin_limits();
        self.begin_loop_breaker();
        let context = self.prompt_hooks(&prompt, &mut on_update, &cancel).await;
        if self.is_stopped_before_it_begins(&cancel) {
            return Ok(());
        }
        self.pending_hook_context = context?;
        self.delegate_calls.store(0, Ordering::Relaxed);
        self.begin_background_turn(&mut on_update, &mut on_observation)
            .await?;
        self.count_spend_elsewhere().await?;
        if let Some(notice) = self.reopened_notice.take() {
            on_update(Update::Notice(&notice));
        }
        let run = if let Some(session) = &self.session {
            let run = RunId::new();
            let take = session.take.clone();
            let started = run.clone();
            let expected: Vec<_> = self
                .messages
                .iter()
                .map(|message| message.id.clone())
                .collect();
            let before = self.recorder.take();
            let (is_recording, root) = (self.is_recording, self.root.clone());
            self.recorder = blocking(session.store.clone(), move |db| {
                db.start_run(&take, &started)?;
                let actual: Vec<_> = db.context(&take)?.into_iter().map(|stored| stored.message.id).collect();
                if actual != expected {
                    db.end_run(&started, &RunOutcome::Failed { code: "history_changed".into(), message: "conversation changed before this turn started".into() })?;
                    return Err(AgentError::Session("the saved conversation changed in another process; reopen it before continuing".into()));
                }
                if !is_recording {
                    return Ok(None);
                }
                Ok(crate::recorder::Recorder::begin(before, db, &take, &root, &started))
            })
            .await?;
            Some(run)
        } else {
            None
        };
        // Until everything that belongs to the turn is done nobody else records the conversation.
        let _held = run.as_ref().and(self.recorder.as_ref());
        let _held = _held.map(crate::recorder::Recorder::held);
        let mut unsaid = super::stopped::Unsaid::default();
        let mut noted = |observation: TurnObservation<'_>| {
            unsaid.note(&observation);
            on_observation(observation);
        };
        let result = self
            .run_turn(
                prompt,
                run.as_ref(),
                (
                    &mut on_update,
                    &mut noted,
                    &mut on_progress,
                    InteractionChannels {
                        choices: choices.as_ref(),
                        approvals: approvals.as_ref(),
                    },
                    steering,
                ),
                can_ask,
                &mut ask,
                &cancel,
            )
            .await;
        let reason = crate::background::stop_reason(&result, &cancel);
        // Whether the next turn can begin after this one failed. It is made whole before the notes about its helpers,
        // because the answer to a call has to follow it at once.
        let mut is_whole = false;
        let result = match result {
            Err(error) if self.is_stop(&error, &cancel) => {
                self.was_stopped = true;
                let by = EndedBy::ThePerson;
                let closed = self.close_turn(unsaid, by, &mut on_observation).await;
                closed.map(|()| None)
            }
            Err(error) => {
                if self.goes_on_after_a_failure() {
                    let by = EndedBy::AFailure;
                    let closed = self.close_turn(unsaid, by, &mut on_observation).await;
                    is_whole = closed.is_ok();
                }
                Err(error)
            }
            result => result,
        };
        // However the turn ended, no helper outlives it.
        let stopped = self
            .stop_background_helpers(&reason, &mut on_update, &mut on_observation)
            .await;
        let result = match (result, stopped) {
            (Ok(_), Err(error)) => Err(error),
            (result, _) => result,
        };
        let outcome = match &result {
            Ok(_) if self.was_stopped => RunOutcome::Finished {
                stop: StopReason::Cancelled,
            },
            Ok(_) => RunOutcome::Finished {
                stop: StopReason::EndTurn,
            },
            Err(error) => RunOutcome::Failed {
                code: error.code().into(),
                message: "turn did not finish; see the terminal for details".into(),
            },
        };
        let end = if let (Some(session), Some(run)) = (&self.session, run) {
            let outcome = outcome.clone();
            blocking(session.store.clone(), move |db| {
                db.end_run(&run, &outcome)?;
                Ok(())
            })
            .await
        } else {
            Ok(())
        };
        if let Some(recorder) = &mut self.recorder {
            recorder.turn_ended(&outcome);
        }
        self.see_to_the_room();
        let last_context = match (result, end) {
            (Ok(ctx), Ok(())) => ctx,
            (Err(mut err), Ok(())) => {
                self.failed = !is_whole;
                if is_whole
                    && let AgentError::Model {
                        code: "context_overflow",
                        message,
                    } = &mut err
                {
                    let helps = self.shorten_what_did_not_fit(&mut on_observation, &cancel);
                    *message = format!("{}. {}", message.trim_end_matches('.'), helps.await);
                }
                return Err(err);
            }
            (Err(err), Err(_)) | (Ok(_), Err(err)) => {
                self.failed = true;
                return Err(err);
            }
        };
        if let Some((used, window)) = last_context
            && !cancel.is_cancelled()
            && let Some(kept) = self.kept_when_due(used, used, window)
        {
            match self.shorten(Some(used), (kept, None), &cancel).await {
                Ok(after) => {
                    on_observation(TurnObservation::Bounced {
                        before_tokens: Some(used),
                        after_tokens: Some(after),
                    });
                    on_update(Update::Notice(
                        "The conversation got long, so its older part was summarized. The next turn goes on with the summary.",
                    ));
                }
                Err(error) => {
                    on_update(Update::Notice(&super::compact::not_shortened(&error)));
                }
            }
        }
        if self.memory_dir.is_some() && self.session.is_some() && !self.was_stopped {
            let _ = self.project_session_to_memory().await;
        }
        // Also when the last reply was there already: a hook may have looked at it still.
        self.was_stopped |= self.is_stopped(&cancel);
        Ok(())
    }

    /// Names offered to the current model profile; the permission gate can still refuse a call.
    /// Checking an attached project hub performs blocking trust and approval file reads.
    pub fn offered_tool_names(&self) -> Result<Vec<String>, AgentError> {
        Ok(self
            .offered_tools()?
            .specs
            .into_iter()
            .map(|tool| tool.name)
            .collect())
    }

    /// Capture offered names without blocking the async worker on project trust or approval I/O.
    /// Cancellation stops waiting; an underlying filesystem operation may continue in its worker.
    pub async fn offered_tool_names_with_cancel(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, AgentError> {
        Ok(self
            .offered_tools_for_turn(cancel)
            .await?
            .specs
            .into_iter()
            .map(|tool| tool.name)
            .collect())
    }

    fn offered_tools(&self) -> Result<mcp::Snapshot, AgentError> {
        let hub = self.offered_hub();
        let tools = self.builtin_tools();
        mcp::Snapshot::capture(tools, hub.as_ref(), &self.mcp_off, &self.tool_choice)
    }

    fn builtin_tools(&self) -> Vec<ToolSpec> {
        if self.unplugged.is_some() && matches!(self.profile, AgentProfile::Normal) {
            return recode_tools::specs()
                .into_iter()
                .filter(|spec| spec.name == "execute_command")
                .collect();
        }
        let mut tools: Vec<_> = recode_tools::specs()
            .into_iter()
            .filter(|spec| self.profile.allows(&spec.name))
            .collect();
        if self.worker_dirs.is_some() {
            tools.push(batch_read::spec());
        }
        if self.delegate_dirs.is_some() && matches!(self.profile, AgentProfile::Normal) {
            tools.push(self.offered_helper(delegate::spec()));
            tools.push(delegate::batch_spec());
        }
        if self.edit_delegate_dirs.is_some() && matches!(self.profile, AgentProfile::Normal) {
            tools.push(self.offered_helper(delegate::edit_spec()));
            if self.parallel_edit_delegation {
                tools.push(delegate::edit_batch_spec());
            }
        }
        tools.extend(self.helper_web_specs());
        if matches!(self.profile, AgentProfile::Normal) {
            if self.offer_choices {
                tools.push(ask_choice::spec());
            }
            tools.push(notes_spec());
            tools.push(read_lessons_spec());
            tools.push(record_lesson_spec());
            tools.push(checkpoint::spec());
            tools.push(verify_ui_spec());
            tools.push(search_subagent_spec());
            tools.push(librarian_subagent_spec());
            if swarm_tool::is_available() {
                tools.push(swarm_tool::spec());
            }
            tools.extend(self.riff_specs());
            if self.history_store.is_some() {
                tools.push(history::spec());
                if self.history_read_enabled {
                    tools.push(history::read_spec());
                }
            }
            if self.memory_dir.is_some() || self.history_store.is_some() {
                tools.push(recall::search_spec());
            }
            if self.pressings.is_some() {
                tools.extend(pressings::specs());
            }
            if self.checklist_path.is_some() {
                tools.extend(checklist::specs());
            }
            if self.session.is_some() || self.history_store.is_some() {
                tools.push(recall::read_spec());
            }
        }
        tools.retain(|tool| !self.helper_is_ruled_out(&tool.name));
        tools
    }

    pub(crate) fn offered_hub(&self) -> Option<recode_mcp::Hub> {
        matches!(self.profile, AgentProfile::Normal)
            .then(|| self.mcp.clone())
            .flatten()
    }

    pub(crate) async fn offered_tools_for_turn(
        &self,
        cancel: &CancellationToken,
    ) -> Result<mcp::Snapshot, AgentError> {
        if cancel.is_cancelled() {
            return Err(AgentError::Stop(
                "the turn was interrupted before tool discovery".into(),
            ));
        }
        let tools = self.builtin_tools();
        let hub = self.offered_hub();
        if hub.is_none() {
            return mcp::Snapshot::capture(tools, None, &self.mcp_off, &self.tool_choice);
        }
        let (off, choice) = (self.mcp_off.clone(), self.tool_choice.clone());
        let worker = tokio::task::spawn_blocking(move || {
            mcp::Snapshot::capture(tools, hub.as_ref(), &off, &choice)
        });
        tokio::select! {
            result = worker => result.map_err(|_| AgentError::Session("the tool catalog worker stopped unexpectedly".into()))?,
            _ = cancel.cancelled() => Err(AgentError::Stop("the turn was interrupted during tool discovery".into())),
        }
    }
}
