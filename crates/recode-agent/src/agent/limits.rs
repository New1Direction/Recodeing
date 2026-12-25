//! The person's `limits`, as a turn keeps them.
//!
//! A limit ends the turn, not the conversation: every call of the last reply has an answer by then,
//! so the next message can go on from there, now or after the conversation is opened again.
//!
//! # Limits
//!
//! - They are those of the main agent. Helpers have fixed request limits of their own, and what they
//!   ask for counts against the spend ceiling and `--max-requests`.
//! - Two calls are identical when the tool and its input are. What the tool said is not compared.

use crate::*;

/// The codes of a turn that a limit here ended.
const CODES: [&str; 2] = ["turn_limit", "identical_failures"];

/// The tools that start other agents.
const HELPER_TOOLS: [&str; 7] = [
    "delegate_investigation",
    "delegate_investigations",
    "delegate_edit",
    "delegate_edits",
    "search_subagent",
    "librarian_subagent",
    "swarm",
];

/// The answer to a call for a helper when there are none.
pub(crate) const NO_HELPERS: &str = "The person's settings allow no helpers \
     (`limits.max_overdub_depth` is 0). Do this yourself.";

#[derive(Default)]
pub(crate) struct TurnLimits {
    /// Model requests in one turn. `None`: the built-in limit, which some modes raise.
    pub(crate) max_requests: Option<usize>,
    max_identical_failures: Option<u32>,
    no_helpers: bool,
    failures: std::sync::Mutex<Failures>,
}

/// The failing calls at the end of the turn so far.
#[derive(Default)]
struct Failures {
    /// The last call, if it failed, and how often it has in a row.
    last: Option<(String, u32)>,
    /// The tool whose call failed as often as the limit says.
    stuck: Option<String>,
}

/// Whether the turn that ended with this code was stopped by one of these limits.
pub(crate) fn ended_by_a_limit(code: &str) -> bool {
    CODES.contains(&code)
}

impl Agent {
    /// Keep the `limits` of the settings that are about a turn.
    pub fn set_limits(&mut self, limits: &recode_core::config::Limits) {
        self.set_max_parallel_tools(usize::try_from(limits.max_parallel_tools).unwrap_or(8));
        self.limits = TurnLimits {
            max_requests: limits.max_steps.map(|max| max as usize),
            max_identical_failures: limits.max_identical_failures,
            no_helpers: limits.max_overdub_depth == 0,
            ..TurnLimits::default()
        };
    }

    /// Whether `max_overdub_depth` rules this tool out.
    pub(crate) fn helper_is_ruled_out(&self, tool: &str) -> bool {
        self.limits.no_helpers && (HELPER_TOOLS.contains(&tool) || tool == "research_parallel")
    }

    /// Before a turn: count its failures from the start.
    pub(crate) fn begin_limits(&mut self) {
        self.limits.failures = std::sync::Mutex::default();
    }

    /// Count a finished call towards `max_identical_failures`.
    pub(crate) fn count_failure(&self, call: &ToolCall, failed: bool) {
        let (Some(max), Ok(mut failures)) = (
            self.limits.max_identical_failures,
            self.limits.failures.lock(),
        ) else {
            return;
        };
        if !failed {
            failures.last = None;
            return;
        }
        let this = format!("{} {}", call.name, call.input);
        let times = match failures.last.take() {
            Some((last, times)) if last == this => times.saturating_add(1),
            _ => 1,
        };
        if times >= max && failures.stuck.is_none() {
            failures.stuck = Some(call.name.clone());
        }
        failures.last = Some((this, times));
    }

    /// Stop here if a call has failed as often as the person allows. The results are saved by now.
    pub(crate) fn stop_if_stuck(&self) -> Result<(), AgentError> {
        let failures = self.limits.failures.lock().ok();
        match failures.and_then(|failures| failures.stuck.clone()) {
            Some(tool) => Err(AgentError::Stuck {
                tool: clean_text(&tool)?,
                times: self.limits.max_identical_failures.unwrap_or_default(),
            }),
            None => Ok(()),
        }
    }

    /// The turn has made its last request, and the reply asks for `calls`. Answer them, so that the
    /// conversation is whole, and return why the turn ends.
    pub(crate) async fn out_of_requests(&mut self, max: usize, calls: &[ToolCall]) -> AgentError {
        let text = format!(
            "This call did not run: the turn reached its limit of {max} model requests before it."
        );
        let answer = |call: &ToolCall| Block::tool_result_text(call.id.clone(), text.clone(), true);
        let message = Message::tool_results(calls.iter().map(answer).collect());
        if let Err(error) = self.append_message(&message).await {
            return error;
        }
        self.messages.push(message);
        AgentError::Limit(max)
    }
}
