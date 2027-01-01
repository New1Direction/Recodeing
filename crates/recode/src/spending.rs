//! What a run may spend, and the line that says what it used.

use crate::args::Args;
use crate::flags::OutputFormatArg;
use anyhow::Result;
use recode_agent::Agent;
use recode_agent::budget::{BudgetError, CostReservation, RunBudget, RunLimits, RunUsage};
use recode_core::Effort;
use recode_core::config::Settings;
use recode_core::dollars::{Digits, dollars};
use recode_llm::worst_case::{LONGEST_OUTPUT, USUAL_OUTPUT};
use std::sync::Arc;

/// The budget of a conversation.
pub(crate) struct Spending {
    pub(crate) budget: Option<Arc<RunBudget>>,
    /// A flag set a limit, so what was used is printed when the prompts of the command line are done.
    pub(crate) is_reported: bool,
}

impl Spending {
    /// Holds the agent to the limits of the flags and the settings.
    pub(crate) fn limit(agent: &mut Agent, args: &Args, settings: &Settings) -> Result<Self> {
        agent.raise_turn_request_limit(args.max_requests);
        let is_measured = args.stream_json || matches!(args.output_format, OutputFormatArg::Json);
        let budget = budget(args, settings, is_measured)?;
        if let Some(budget) = &budget {
            agent.set_budget(budget.clone());
        }
        Ok(Self {
            budget,
            is_reported: is_limited(args),
        })
    }
}

/// Whether a flag limits what the run may use.
pub(crate) fn is_limited(args: &Args) -> bool {
    args.max_requests.is_some()
        || args.output_per_request.is_some()
        || args.max_requested_output.is_some()
        || args.max_reserved_micro_usd.is_some()
}

/// One budget with every limit of the flags and the spend ceiling of the settings, for all agents
/// of the run together. None when nothing limits the run and nobody asked to have it measured.
pub(crate) fn budget(
    args: &Args,
    settings: &Settings,
    is_measured: bool,
) -> Result<Option<Arc<RunBudget>>, BudgetError> {
    // A spend ceiling in settings needs a budget to enforce it, in every front end.
    let spend_limit = settings.limits.max_cost_micro_usd;
    if !is_measured && !is_limited(args) && spend_limit.is_none() {
        return Ok(None);
    }
    let unchosen = match args.effort {
        Some(Effort::Persistent) => LONGEST_OUTPUT,
        _ => USUAL_OUTPUT,
    };
    let limits = RunLimits {
        max_requests: args.max_requests.unwrap_or(u32::MAX),
        output_per_request: args.output_per_request.unwrap_or(unchosen),
        max_requested_output: args.max_requested_output,
    };
    let budget = RunBudget::with_cost_reservation(limits, cost_reservation(args))?
        .with_spend_limit(spend_limit)?;
    let budget = match args.output_per_request {
        Some(_) => budget,
        None => budget.with_usual_output(USUAL_OUTPUT),
    };
    Ok(Some(Arc::new(budget)))
}

/// What several runs cost together. One whose cost nobody knows makes the sum a lower bound.
pub(crate) fn total_cost(costs: impl IntoIterator<Item = Option<u64>>) -> String {
    let (mut known, mut is_complete) = (0u64, true);
    for cost in costs {
        match cost {
            Some(cost) => known = known.saturating_add(cost),
            None => is_complete = false,
        }
    }
    match (is_complete, known) {
        (true, _) => dollars(known, Digits::FourOrSix),
        (false, 0) => "unknown".into(),
        (false, _) => format!("at least {}", dollars(known, Digits::FourOrSix)),
    }
}

pub(crate) fn print_usage(usage: &RunUsage) {
    let count = |value: Option<u64>| value.map_or_else(|| "unknown".into(), |v| v.to_string());
    eprintln!(
        "[model requests admitted: {}; completed: {}; failed: {}; in flight: {}; requested output caps: {}; fresh input: {}; cache read: {}; cache write: {}; output: {}; reasoning: {}; cost: {}]",
        usage.admitted_requests,
        usage.completed_requests,
        usage.failed_requests,
        usage.in_flight_requests,
        usage.requested_output_tokens,
        count(usage.input_tokens),
        count(usage.cache_read_tokens),
        count(usage.cache_write_tokens),
        count(usage.output_tokens),
        count(usage.reasoning_tokens),
        total_cost([usage.spent_micro_usd]),
    );
    if let (Some(reserved), Some(limit)) =
        (usage.reserved_micro_usd, usage.reservation_limit_micro_usd)
    {
        eprintln!(
            "[user-declared cost reservations: {reserved}/{limit} micro-USD; what you declared, not what was charged, and not a billing cap]"
        );
    }
}

pub(crate) fn cost_reservation(args: &Args) -> Option<CostReservation> {
    Some(CostReservation {
        max_micro_usd: args.max_reserved_micro_usd?,
        per_request_micro_usd: args.reserve_micro_usd_per_request?,
    })
}

#[cfg(test)]
mod tests {
    use super::total_cost;

    #[test]
    fn known_costs_are_added_up() {
        assert_eq!(total_cost([Some(1_200), Some(300)]), "$0.0015");
        assert_eq!(total_cost([Some(0), Some(0)]), "$0.0000");
    }

    #[test]
    fn a_small_cost_is_not_shown_as_nothing() {
        assert_eq!(total_cost([Some(20)]), "$0.000020");
        assert_eq!(total_cost([Some(1_234_567)]), "$1.234567");
    }

    #[test]
    fn an_unknown_part_makes_the_sum_a_lower_bound() {
        assert_eq!(total_cost([Some(1_200), None]), "at least $0.0012");
        assert_eq!(total_cost([None, None]), "unknown");
        assert_eq!(total_cost([Some(0), None]), "unknown");
    }
}
