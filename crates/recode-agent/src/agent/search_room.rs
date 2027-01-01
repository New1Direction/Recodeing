//! The provider's own web search under a spend ceiling: as much of it as still fits.
//!
//! Inside one request the provider may search several times, and the model reads all that was found
//! again each time. So a request's worst case grows by a whole context window with every search
//! (`recode_llm::worst_case`). A request therefore offers fewer searches as the ceiling comes closer,
//! and none when not one fits. The turn goes on without them, and the person is told once.
//!
//! # Limits
//!
//! - A search seldom reads a whole window, so search goes away long before the ceiling is reached. With a
//!   window of a million tokens at $5 a million one search counts as $5.
//! - The number of searches is part of what a provider caches, so a change makes one request dearer. That is
//!   why there are only the steps of [`STEPS`].
//! - A connection that takes no limit on searches has none under a ceiling, and neither has a model whose
//!   context window is not known.
//! - A search that is under way needs its tool: when that does not fit, the turn stops at the ceiling.
//! - The clock of the persistent mode is no search. It always stays, with one look at it under a ceiling.

use super::persistent::is_clock;
use crate::budget::{BudgetError, InFlight, RunBudget, SERVER_TOOL_USES_UNDER_A_CEILING};
use crate::*;
use recode_core::content::Block;
use recode_core::{ModelCaps, Role, ServerTool};
use recode_llm::worst_case::worst_case_cost_micro_usd;

/// How many uses are tried, most first.
const STEPS: [u32; 2] = [SERVER_TOOL_USES_UNDER_A_CEILING, 1];

const NO_ROOM: &str = "The provider's own web search is off for now: under the spend ceiling there is no room for what one search may read. The turn goes on without it. A higher ceiling brings it back; so does no ceiling.";
const NO_LIMIT: &str = "The provider's own web search is off under the spend ceiling: this connection takes no limit on how often one request searches, so no ceiling could hold. The turn goes on without it. It is on again without a ceiling.";
const NO_WINDOW: &str = "The provider's own web search is off under the spend ceiling: how much one search can cost with this model is not known. The turn goes on without it. It is on again without a ceiling, or once the model's context window is known.";

/// Why a ceiling leaves no search to a model with these `caps`.
const fn why_off(caps: &ModelCaps) -> &'static str {
    if caps.ignores_search_cap {
        NO_LIMIT
    } else if caps.context_window.is_none() {
        NO_WINDOW
    } else {
        NO_ROOM
    }
}

/// `tools`, each with at most `most` uses.
fn at_most(tools: &[ServerTool], most: u32) -> Vec<ServerTool> {
    let least = |max_uses: Option<u32>| Some(max_uses.map_or(most, |uses| uses.min(most)));
    tools
        .iter()
        .map(|tool| match *tool {
            ServerTool::WebSearch { max_uses } => ServerTool::WebSearch {
                max_uses: least(max_uses),
            },
            ServerTool::WebFetch { max_uses } => ServerTool::WebFetch {
                max_uses: least(max_uses),
            },
            ServerTool::Clock { max_uses } => ServerTool::Clock {
                max_uses: least(max_uses),
            },
        })
        .collect()
}

/// Whether the last reply asked for something that its provider has not answered yet. The provider then
/// takes the conversation back only with the same tool.
fn is_under_way(messages: &[Message]) -> bool {
    let mut from_the_end = messages.iter().rev();
    let Some(last) = from_the_end.find(|message| message.role == Role::Assistant) else {
        return false;
    };
    let raw = last.blocks.iter().filter_map(|block| match block {
        Block::Opaque { raw, .. } => Some(raw),
        _ => None,
    });
    let answered = |id: &Value| {
        raw.clone()
            .any(|block| block.get("tool_use_id") == Some(id))
    };
    raw.clone()
        .filter(|block| block["type"] == "server_tool_use")
        .any(|block| !answered(&block["id"]))
}

impl Agent {
    /// Admits `request`, whole but for its server tools, against the budget, and gives it as many uses of
    /// `wanted` as fit under the ceiling.
    pub(super) async fn admit_request(
        &mut self,
        budget: &Arc<RunBudget>,
        request: &mut ModelRequest,
        wanted: Vec<ServerTool>,
        journaled: bool,
        on_update: &mut impl FnMut(Update<'_>),
    ) -> Result<InFlight, AgentError> {
        let caps: ModelCaps = self.provider.caps(&request.model);
        let target = self.spend_target();
        let has_ceiling = budget.spend_ceiling()?.is_some();
        let searches = |tools: &[ServerTool]| tools.iter().any(|tool| !is_clock(tool));
        let clock: Vec<_> = wanted
            .iter()
            .filter(|tool| is_clock(tool))
            .cloned()
            .collect();
        if has_ceiling && !clock.is_empty() {
            request.server_tools = at_most(&clock, 1);
            self.fit_reply(budget, request, &caps)?;
        }
        if has_ceiling && searches(&wanted) {
            for uses in STEPS {
                request.server_tools = at_most(&wanted, uses);
                let worst_case = worst_case_cost_micro_usd(&request.model, &caps, request);
                let Some(cost) = worst_case else { break };
                if !budget.has_room(cost)? {
                    continue;
                }
                match budget
                    .admit_claimed(worst_case, target.as_ref(), journaled)
                    .await
                {
                    // Another process has claimed the room meanwhile.
                    Err(BudgetError::SpendExhausted { .. }) => {}
                    admitted => {
                        self.search_is_off = false;
                        return Ok(admitted?);
                    }
                }
            }
        }
        request.server_tools = match has_ceiling {
            true if !is_under_way(&request.messages) => at_most(&clock, 1),
            true => at_most(&wanted, 1),
            false => wanted.clone(),
        };
        let worst_case = worst_case_cost_micro_usd(&request.model, &caps, request);
        let permit = budget
            .admit_claimed(worst_case, target.as_ref(), journaled)
            .await?;
        let is_off = searches(&wanted) && !searches(&request.server_tools);
        if is_off && !self.search_is_off {
            on_update(Update::Notice(why_off(&caps)));
        }
        self.search_is_off = is_off;
        Ok(permit)
    }
}
