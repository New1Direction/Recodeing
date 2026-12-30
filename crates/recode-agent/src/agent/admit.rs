//! Whether a tool may run: the gate is asked, then the person when the gate wants that. Every tool that a rule can refuse
//! comes through here. Those that only read what the agent itself keeps or was given to use do not: the list of
//! checks, riffs, lessons, notes, the names of MCP tools, a question to the person, and the web pages of a helper.

use crate::*;

/// Whether somebody can answer a question, and how one gets to them in an interface of its own.
pub(crate) type Channels<'a> = (bool, Option<&'a mpsc::Sender<ApprovalRequest>>);

impl Agent {
    /// `None` when the call may begin. Otherwise its answer, which says why it did not run. An interrupted turn is an
    /// error: a hook or a person can take long, and a yes that comes after the person pressed stop starts nothing.
    /// Where the conversation goes on after a stop, the call has its answer then, too.
    pub(crate) async fn admit(
        &self,
        request: GateRequest<'_>,
        (can_ask, approvals): Channels<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<Option<ToolOutput>, AgentError> {
        let call = request.call;
        let request = request.cwd(&self.root);
        let request = request.can_ask(can_ask || approvals.is_some());
        let is_stopped = || cancel.is_some_and(|cancel| self.is_stopped(cancel));
        let not_run = || Ok(Some(ToolOutput::error(super::stopped::NOT_RUN)));
        let outcome = self.check_call(request, cancel).await;
        if is_stopped() {
            return not_run();
        }
        let answer = self.resolve_gate(outcome?.decision, call, ask, approvals, cancel);
        let answer = answer.await;
        if is_stopped() {
            return not_run();
        }
        let refused = match answer {
            Decision::Allow if cancel.is_some_and(CancellationToken::is_cancelled) => {
                let why = "the turn was interrupted before the tool ran";
                return Err(AgentError::Stop(why.into()));
            }
            Decision::Allow => return Ok(None),
            Decision::Block { code, message, by } => gate_blocked(code.as_str(), &message, &by),
            Decision::Ask { .. } => ToolOutput::error(format!(
                "`{}` needs an approval, and did not run",
                call.name
            )),
            Decision::AllowModified { .. } => ToolOutput::error(format!(
                "`{}` did not run: a hook changed its input, which is not supported",
                call.name
            )),
        };
        Ok(Some(refused))
    }

    async fn resolve_gate(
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
        self.record(|recorder| recorder.asked(&call.id, &ticket.question.title));
        let mut answer = if let Some(approvals) = approvals {
            // Modified calls are not dispatched by this agent; never ask to approve one.
            if ticket.input.is_some() {
                Answer::Unavailable
            } else {
                match approval::ask(approvals, &ticket.question, call, cancel).await {
                    Ok(answer) => answer,
                    Err(()) => {
                        self.record(|recorder| recorder.answered(&call.id, false, None));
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
        let may_run = matches!(resolution.decision, Decision::Allow);
        self.record(|recorder| recorder.answered(&call.id, may_run, Some(&answer)));
        self.call_runs(call, may_run);
        if let Some(program) = &resolution.remembered_outside_sandbox {
            self.outside_sandbox.remember(&self.root, program);
        }
        if resolution.network_in_folder {
            self.folder_network.allow(&self.root, call);
        }
        resolution.decision
    }
}
