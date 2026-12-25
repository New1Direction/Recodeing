//! Running one tool call: explicit calls, the gate and the call itself.

use crate::*;

impl Agent {
    /// Execute a tool explicitly requested by the person, keeping the same intent journal and
    /// unknown-outcome rules as a model-requested tool. Used for optional swarm checks.
    pub(crate) async fn run_explicit_tool(
        &mut self,
        call: &ToolCall,
    ) -> Result<ToolOutput, AgentError> {
        let input_hash = checked_hash(&call.input)?;
        let tools = recode_tools::specs();
        let spec = tools
            .iter()
            .find(|spec| spec.name == call.name)
            .ok_or_else(|| AgentError::Session("the requested check tool is unavailable".into()))?;
        let run = if let Some(session) = &self.session {
            let run = RunId::new();
            let started = run.clone();
            let take = session.take.clone();
            blocking(session.store.clone(), move |db| {
                db.start_run(&take, &started)?;
                Ok(())
            })
            .await?;
            Some(run)
        } else {
            None
        };
        let result = async {
            if let (Some(session), Some(run)) = (&self.session, &run) {
                let intent = ToolIntent {
                    call_id: call.id.clone(),
                    tool: call.name.clone(),
                    input_hash,
                    effect: spec.effect,
                };
                let run = run.clone();
                blocking(session.store.clone(), move |db| {
                    db.tool_intent(&run, &intent)?;
                    Ok(())
                })
                .await?;
            }
            let mut output = self
                .call_tool(
                    call,
                    ToolAccess {
                        specs: &tools,
                        external: None,
                        run: None,
                        can_ask: false,
                        cancel: None,
                        choices: None,
                        approvals: None,
                    },
                    &mut |_| Answer::Unavailable,
                )
                .await?;
            for part in &mut output.parts {
                if let Part::Text { text } = part {
                    *text = clean_text(text)?;
                }
            }
            let output_hash = checked_hash(&output.parts)?;
            if let (Some(session), Some(run)) = (&self.session, &run) {
                let result = ToolResult {
                    is_error: output.is_error,
                    output_hash: Some(output_hash),
                    duration_ms: None,
                };
                let run = run.clone();
                let id = call.id.clone();
                blocking(session.store.clone(), move |db| {
                    db.tool_result(&run, &id, &result)?;
                    Ok(())
                })
                .await?;
            }
            Ok::<_, AgentError>(output)
        }
        .await;
        let outcome = match &result {
            Ok(_) => RunOutcome::Finished {
                stop: StopReason::EndTurn,
            },
            Err(error) => RunOutcome::Failed {
                code: error.code().into(),
                message: "check did not finish safely".into(),
            },
        };
        let end = if let (Some(session), Some(run)) = (&self.session, run) {
            blocking(session.store.clone(), move |db| {
                db.end_run(&run, &outcome)?;
                Ok(())
            })
            .await
        } else {
            Ok(())
        };
        self.failed = result.is_err() || end.is_err();
        match (result, end) {
            (Ok(output), Ok(())) => Ok(output),
            (Err(error), _) | (Ok(_), Err(error)) => Err(error),
        }
    }

    pub(crate) async fn resolve_gate(
        &self,
        decision: Decision,
        call: &ToolCall,
        ask: &mut impl FnMut(&Question) -> Answer,
        approvals: Option<&mpsc::Sender<ApprovalRequest>>,
        cancel: Option<&CancellationToken>,
    ) -> Decision {
        let Decision::Ask { ticket } = decision else {
            return decision;
        };
        let mut answer = if let Some(approvals) = approvals {
            // Modified calls are not dispatched by this agent; never ask to approve one.
            if ticket.input.is_some() {
                Answer::Unavailable
            } else {
                match approval::ask(approvals, &ticket.question, call, cancel).await {
                    Ok(answer) => answer,
                    Err(()) => {
                        return Decision::Block {
                            code: recode_gate::BlockCode::ApprovalUnavailable,
                            message: "Approval could not be requested because its review details are unsafe, contain recognized credentials, or exceed the size limit; the call did not run. Do not retry it automatically.".into(),
                            by: "ask.review_unavailable".into(),
                        };
                    }
                }
            }
        } else {
            ask(&ticket.question)
        };
        if approvals.is_some() && cancel.is_some_and(CancellationToken::is_cancelled) {
            answer = Answer::Unavailable;
        }
        let resolution = self.gate.resolve(&ticket, &answer);
        self.call_runs(call, matches!(resolution.decision, Decision::Allow));
        if let Some(program) = &resolution.remembered_outside_sandbox {
            self.outside_sandbox.remember(&self.root, program);
        }
        resolution.decision
    }

    pub(crate) async fn call_tool(
        &self,
        call: &ToolCall,
        access: ToolAccess<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
    ) -> Result<ToolOutput, AgentError> {
        let ToolAccess {
            specs: tools,
            external,
            run,
            can_ask,
            cancel,
            choices,
            approvals,
        } = access;
        if !self.profile.allows(&call.name) {
            return Ok(ToolOutput::error(
                "this tool is not available to this swarm role",
            ));
        }
        if !matches!(self.profile, AgentProfile::Normal)
            && call
                .input
                .get("path")
                .and_then(Value::as_str)
                .is_some_and(|path| {
                    let path = Path::new(path);
                    let relative = path.strip_prefix(&self.root).unwrap_or(path);
                    swarm::restricted_path(relative)
                })
        {
            return Ok(ToolOutput::error(
                "this path is not available to swarm roles",
            ));
        }
        let Some(spec) = tools.iter().find(|spec| spec.name == call.name) else {
            if let Some(server) = self.mcp_server_turned_off(&call.name) {
                return Ok(ToolOutput::error(format!(
                    "`{}` is a tool of the MCP server `{server}`, which the person turned off for this conversation. Do the task without it, or ask the person to turn it back on with /mcp on {server}.",
                    call.name
                )));
            }
            if self.helper_is_ruled_out(&call.name) {
                return Ok(ToolOutput::error(super::NO_HELPERS));
            }
            return Ok(ToolOutput::error(format!("unknown tool `{}`", call.name)));
        };
        if let Some(output) = invalid_input_output(call) {
            return Ok(output);
        }
        if let Some(tool) = external.and_then(|external| external.get(&call.name)) {
            let facts = recode_core::CallFacts::default();
            let outcome = self
                .check_call(
                    GateRequest::new(call, spec, &facts)
                        .cwd(&self.root)
                        .can_ask(can_ask || approvals.is_some()),
                )
                .await;
            let decision = self
                .resolve_gate(outcome.decision, call, ask, approvals, cancel)
                .await;
            return match decision {
                Decision::Allow => {
                    let cancel = cancel.cloned().unwrap_or_default();
                    if cancel.is_cancelled() {
                        return Err(AgentError::Stop(
                            "the turn was interrupted before the tool ran".into(),
                        ));
                    }
                    let cx = ToolCx {
                        take: self.session.as_ref().map_or_else(
                            || self.memory_take.clone(),
                            |session| session.take.clone(),
                        ),
                        run: run.cloned().unwrap_or_default(),
                        call_id: call.id.clone(),
                        cwd: self.root.clone(),
                        roots: vec![self.root.clone()],
                        cancel,
                        host: Arc::new(mcp::McpHost),
                        depth: 0,
                    };
                    let output = AssertUnwindSafe(tool.call(call.input.clone(), &cx))
                        .catch_unwind()
                        .await
                        .map_err(|_| unknown_tool_outcome(&call.name, None))?;
                    require_known_tool_outcome(output, &call.name)
                }
                Decision::Block { code, message, by } => {
                    Ok(gate_blocked(code.as_str(), &message, &by))
                }
                Decision::Ask { .. } => Ok(ToolOutput::error(
                    "approval is not available in this version",
                )),
                Decision::AllowModified { .. } => Ok(ToolOutput::error(
                    "modified tool calls are not supported in this version",
                )),
            };
        }
        if call.name == "find_mcp_tools" {
            return Ok(self.handle_find_mcp_tools(call, tools));
        }
        // A call that names an MCP tool was turned into a call of that tool before it got here.
        if call.name == "use_mcp_tool" {
            return Ok(ToolOutput::error(
                "`tool` must be the full name of an MCP tool, such as `mcp__server__tool`; find_mcp_tools lists them",
            ));
        }
        if call.name == "batch_read" {
            return self
                .call_batch_read(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if call.name == "ask_choice" {
            return ask_choice::call(call, can_ask, ask, choices, cancel).await;
        }
        if recode_press::contract::is_tool(&call.name) {
            return self
                .call_pressing(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if matches!(call.name.as_str(), "checklist_read" | "checklist_update") {
            return self.call_checklist_tool(call).await;
        }
        if call.name == "notes" {
            return self
                .call_notes(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if call.name == "read_lessons" {
            return Ok(self.call_read_lessons(call));
        }
        if call.name == "record_lesson" {
            return self
                .call_record_lesson(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if call.name == "checkpoint" {
            return self
                .call_checkpoint(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if call.name == "verify_ui" {
            return self
                .call_verify_ui(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if call.name == "search_subagent" {
            return self
                .call_search_subagent(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if call.name == "librarian_subagent" {
            return self
                .call_librarian_subagent(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if call.name == "swarm" {
            return self
                .call_swarm(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if call.name == "list_riffs" {
            return Ok(
                if call
                    .input
                    .as_object()
                    .is_some_and(|object| object.is_empty())
                {
                    self.skills.list()
                } else {
                    ToolOutput::error("list_riffs takes no arguments")
                },
            );
        }
        if call.name == "load_riff" {
            return match self.riffs() {
                Some(_) => self.call_load_riff(call).await,
                None => Ok(self.skills.load(call)),
            };
        }
        if matches!(call.name.as_str(), "search_web" | "fetch_page") {
            return self.call_helper_web(call, cancel).await;
        }
        if call.name == "use_riff_tool" {
            return self
                .call_riff_tool(call, (can_ask, approvals), ask, cancel)
                .await;
        }
        if matches!(call.name.as_str(), "recall_search" | "recall_read") {
            return self.handle_recall_tool(call, cancel).await;
        }
        if matches!(call.name.as_str(), "find_takes" | "playback_take") {
            let prepared = match history::prepare(call) {
                Ok(prepared) => prepared,
                Err(message) => return Ok(ToolOutput::error(message)),
            };
            let facts = recode_core::CallFacts::default();
            let outcome = self
                .check_call(
                    GateRequest::new(call, spec, &facts)
                        .cwd(&self.root)
                        .can_ask(can_ask || approvals.is_some()),
                )
                .await;
            let decision = self
                .resolve_gate(outcome.decision, call, ask, approvals, cancel)
                .await;
            return match decision {
                Decision::Allow => match prepared {
                    history::PreparedCall::Search(search) => self.find_takes(*search, cancel).await,
                    history::PreparedCall::Read(read) => self.playback_take(read, cancel).await,
                },
                Decision::Block { code, message, by } => {
                    Ok(gate_blocked(code.as_str(), &message, &by))
                }
                Decision::Ask { .. } => Ok(ToolOutput::error("approval is not available")),
                Decision::AllowModified { .. } => Ok(ToolOutput::error(
                    "modified history calls are not supported",
                )),
            };
        }
        if call.name == "delegate_investigation" {
            return self
                .call_delegate(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if call.name == "delegate_investigations" {
            return self
                .call_delegate_batch(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if call.name == "delegate_edit" {
            return self
                .call_delegate_edit(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        if call.name == "delegate_edits" {
            return self
                .call_delegate_edit_batch(call, spec, (can_ask, approvals), ask, cancel)
                .await;
        }
        match self
            .prepare_builtin_tool(call, spec, (can_ask, approvals), ask, cancel)
            .await?
        {
            BuiltinPrepared::Finish(output) => Ok(output),
            BuiltinPrepared::Run(prepared, options, root) => {
                let write_paths = prepared.facts().writes;
                let changed_elsewhere = self.changed_since_read(&write_paths);
                let output = run_tool_worker(&call.name, move || {
                    if options
                        .cancel
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled)
                    {
                        ToolOutput::error("the tool was cancelled before it started")
                    } else {
                        prepared.run_with(&root, &options)
                    }
                })
                .await?;
                let mut output = require_known_tool_outcome(output, &call.name)?;
                if !output.is_error && !write_paths.is_empty() {
                    self.refresh_post_write_paths(&write_paths, &changed_elsewhere);
                    if call.name == "patch" {
                        self.note_changed_elsewhere(&changed_elsewhere, &mut output);
                    }
                }
                Ok(output)
            }
        }
    }

    pub(crate) async fn record_tool_intent(
        &self,
        run: Option<&RunId>,
        tools: &mcp::Snapshot,
        call: &ToolCall,
    ) -> Result<Effect, AgentError> {
        let effect = tools
            .specs
            .iter()
            .find(|spec| spec.name == call.name)
            .map_or(Effect::NonIdempotentEffect, |spec| spec.effect);
        let input_hash = checked_hash(&call.input)?;
        if let (Some(session), Some(run)) = (&self.session, run) {
            let intent = ToolIntent {
                call_id: call.id.clone(),
                tool: call.name.clone(),
                input_hash,
                effect,
            };
            let run = run.clone();
            blocking(session.store.clone(), move |db| {
                db.tool_intent(&run, &intent)?;
                Ok(())
            })
            .await?;
        }
        Ok(effect)
    }
}
