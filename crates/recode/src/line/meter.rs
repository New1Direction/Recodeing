//! What the `meter` lines say that a run has used.

use recode_agent::budget::{BudgetError, RunBudget, RunUsage};
use recode_core::Usage;
use std::cell::Cell;

/// What a run has used so far. `None` and an empty count mean that it is not known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Total {
    pub(super) tokens: Usage,
    pub(super) cost_micro_usd: Option<u64>,
}

/// What is said of the run's use, and what was said last.
pub(super) struct Meter<'a> {
    budget: &'a RunBudget,
    is_resumed: bool,
    last: Cell<Option<Total>>,
}

impl<'a> Meter<'a> {
    /// Of a resumed conversation only the cost is known as a whole: its earlier tokens are not written down.
    pub(super) fn of(budget: &'a RunBudget, is_resumed: bool) -> Meter<'a> {
        Meter {
            budget,
            is_resumed,
            last: Cell::new(None),
        }
    }

    pub(super) fn usage(&self) -> Result<RunUsage, BudgetError> {
        self.budget.usage()
    }

    pub(super) fn total(&self) -> Result<Total, BudgetError> {
        Ok(reported_total(&self.budget.usage()?, self.is_resumed))
    }

    pub(super) fn said(&self, total: Total) {
        self.last.set(Some(total));
    }

    /// The total after the last request, if no line has said it yet.
    pub(super) fn not_said(&self, usage: &RunUsage) -> Option<Total> {
        let total = reported_total(usage, self.is_resumed);
        (usage.admitted_requests > 0 && self.last.get() != Some(total)).then_some(total)
    }
}

fn reported_total(usage: &RunUsage, is_resumed: bool) -> Total {
    if is_resumed {
        return Total {
            tokens: Usage::default(),
            cost_micro_usd: usage.take_spent_micro_usd.flatten(),
        };
    }
    Total {
        tokens: Usage {
            input: usage.input_tokens,
            output: usage.output_tokens,
            cache_read: usage.cache_read_tokens,
            cache_write: usage.cache_write_tokens,
            cache_creation: usage.cache_creation,
            reasoning: usage.reasoning_tokens,
            // The run's usage counts tokens; what searches cost is in its cost.
            web_searches: None,
        },
        cost_micro_usd: usage.spent_micro_usd,
    }
}

pub(super) fn exact_context_used(usage: &Usage) -> Option<u64> {
    usage
        .input?
        .checked_add(usage.cache_read?)?
        .checked_add(usage.cache_write?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_context_requires_every_input_count_without_overflow() {
        let mut usage = Usage {
            input: Some(10),
            cache_read: Some(2),
            cache_write: Some(3),
            ..Usage::default()
        };
        assert_eq!(exact_context_used(&usage), Some(15));
        usage.cache_write = None;
        assert_eq!(exact_context_used(&usage), None);
        usage.input = Some(u64::MAX);
        usage.cache_write = Some(0);
        assert_eq!(exact_context_used(&usage), None);
        usage.input = Some(0);
        usage.cache_read = Some(0);
        assert_eq!(exact_context_used(&usage), Some(0));
    }
}
