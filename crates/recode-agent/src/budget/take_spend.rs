//! What a take had cost before a run, or had spent by others while the run lasts, and how much of it is new.

use recode_core::Usage;

/// What a take has cost: its own requests, its overdubs, and what is journaled nowhere else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TakeSpend {
    known_micro_usd: u64,
    /// Requests of unknown cost.
    unknown: u64,
}

impl TakeSpend {
    pub(crate) fn of(
        own: &recode_store::Totals,
        overdubs: &recode_store::Totals,
        settled: &recode_store::SettledSpend,
    ) -> Self {
        let known = [own, overdubs].map(|totals| totals.known_cost_micro_usd.unwrap_or(0));
        Self {
            known_micro_usd: known
                .iter()
                .fold(settled.known_cost_micro_usd, |sum, cost| {
                    sum.saturating_add(*cost)
                }),
            unknown: own
                .unpriced_calls
                .saturating_add(overdubs.unpriced_calls)
                .saturating_add(settled.unknown_costs),
        }
    }

    /// What came after `before`. `None` when the cost of a part of it is unknown.
    pub(crate) fn since(self, before: Self) -> Option<u64> {
        (self.unknown <= before.unknown)
            .then(|| self.known_micro_usd.saturating_sub(before.known_micro_usd))
    }
}

/// What the take spent that the budget has not counted yet, given the take's own totals, its
/// overdubs' totals, what its requests journaled nowhere else cost (its settled claims), and the
/// overdub totals counted last time (`None` on a resumed take's first turn). Returns the tokens
/// to add and the cost, each `None` when some of it is unknown.
///
/// On a resumed take's first turn this is everything spent before this process, cost only, as
/// the budget's token totals cover this process's requests. After that it is what the overdubs
/// added since the last look: the take's own requests, and its settled claims, are this
/// process's, counted as they finish.
pub(crate) fn uncounted_spend(
    own: &recode_store::Totals,
    overdubs: &recode_store::Totals,
    settled: &recode_store::SettledSpend,
    counted: Option<&recode_store::Totals>,
) -> (Option<Usage>, Option<u64>) {
    let Some(counted) = counted else {
        let known =
            own.unpriced_calls == 0 && overdubs.unpriced_calls == 0 && settled.unknown_costs == 0;
        let cost = known.then(|| {
            own.known_cost_micro_usd
                .unwrap_or(0)
                .saturating_add(overdubs.known_cost_micro_usd.unwrap_or(0))
                .saturating_add(settled.known_cost_micro_usd)
        });
        return (Some(Usage::default()), cost);
    };
    let since =
        |now: Option<u64>, then: Option<u64>| now.map(|now| now.saturating_sub(then.unwrap_or(0)));
    let usage = Usage {
        input: since(overdubs.usage.input, counted.usage.input),
        output: since(overdubs.usage.output, counted.usage.output),
        cache_read: since(overdubs.usage.cache_read, counted.usage.cache_read),
        cache_write: since(overdubs.usage.cache_write, counted.usage.cache_write),
        reasoning: since(overdubs.usage.reasoning, counted.usage.reasoning),
        // A take keeps what searches cost, not how many there were.
        web_searches: None,
    };
    // A request of unknown cost may have failed or been lost, so its tokens are unknown too.
    let known = overdubs.unpriced_calls <= counted.unpriced_calls;
    let cost = known.then(|| {
        overdubs
            .known_cost_micro_usd
            .unwrap_or(0)
            .saturating_sub(counted.known_cost_micro_usd.unwrap_or(0))
    });
    (known.then_some(usage), cost)
}
