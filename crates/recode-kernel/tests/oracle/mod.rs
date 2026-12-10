//! The run budget as it was before the kernel: `crates/recode-agent/src/budget.rs` at v0.8.1,
//! with the lock and the error types taken out and nothing else changed. A test oracle for the
//! differential property in `properties.rs`; nothing in the product uses it.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OldError {
    RequestsExhausted(u32),
    OutputExhausted,
    CostExhausted,
    SpendExhausted { limit: u64 },
    SpendUnknown,
}

/// The token counts of one completed request, as `recode_core::Usage` carried them.
#[derive(Clone, Copy, Debug, Default)]
pub struct OldReport {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub reasoning: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OldUsage {
    pub admitted_requests: u32,
    pub completed_requests: u32,
    pub failed_requests: u32,
    pub in_flight_requests: u32,
    pub requested_output_tokens: u64,
    pub reserved_micro_usd: Option<u64>,
    pub reservation_limit_micro_usd: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    /// Not part of the old usage report; read from its spend for the comparison.
    pub spent_micro_usd: Option<u64>,
}

#[derive(Clone)]
pub struct OldBudget {
    max_requests: u32,
    output_per_request: u32,
    max_requested_output: Option<u64>,
    /// `(max_micro_usd, per_request_micro_usd)`.
    cost: Option<(u64, u64)>,
    spend_limit: Option<u64>,
    state: State,
}

#[derive(Clone, Default)]
struct State {
    admitted: u32,
    completed: u32,
    failed: u32,
    reserved_output: u64,
    reserved_micro_usd: u64,
    input: Count,
    output: Count,
    cache_read: Count,
    cache_write: Count,
    reasoning: Count,
    spent: Spend,
}

#[derive(Clone, Default)]
struct Spend {
    known: u64,
    unknown: bool,
}

impl Spend {
    fn add(&mut self, cost: Option<u64>) {
        match cost.and_then(|cost| self.known.checked_add(cost)) {
            Some(total) => self.known = total,
            None => self.unknown = true,
        }
    }
}

#[derive(Clone, Default)]
struct Count {
    total: Option<u64>,
    missing: bool,
}

impl Count {
    fn observe(&mut self, value: Option<u64>) {
        match value.and_then(|value| self.total.unwrap_or(0).checked_add(value)) {
            Some(total) => self.total = Some(total),
            None => self.missing = true,
        }
    }

    fn reported(&self, all_complete: bool) -> Option<u64> {
        (all_complete && !self.missing)
            .then_some(self.total)
            .flatten()
    }
}

impl OldBudget {
    /// The limits must already be valid; the old constructor's checks are not repeated here.
    pub fn new(
        max_requests: u32,
        output_per_request: u32,
        max_requested_output: Option<u64>,
        cost: Option<(u64, u64)>,
        spend_limit: Option<u64>,
    ) -> Self {
        Self {
            max_requests,
            output_per_request,
            max_requested_output,
            cost,
            spend_limit,
            state: State::default(),
        }
    }

    pub fn record_spend(&mut self, cost_micro_usd: Option<u64>) {
        self.state.spent.add(cost_micro_usd);
    }

    pub fn check_spend(&self) -> Result<(), OldError> {
        let Some(limit) = self.spend_limit else {
            return Ok(());
        };
        if self.state.spent.unknown {
            return Err(OldError::SpendUnknown);
        }
        if self.state.spent.known >= limit {
            return Err(OldError::SpendExhausted { limit });
        }
        Ok(())
    }

    pub fn reserve(&mut self) -> Result<u32, OldError> {
        if self.state.admitted >= self.max_requests {
            return Err(OldError::RequestsExhausted(self.max_requests));
        }
        let remaining = self
            .max_requested_output
            .map(|total| total.saturating_sub(self.state.reserved_output))
            .unwrap_or(u64::MAX);
        if remaining == 0 {
            return Err(OldError::OutputExhausted);
        }
        self.check_spend()?;
        let state = &mut self.state;
        if let Some((max_micro_usd, per_request_micro_usd)) = self.cost {
            if per_request_micro_usd > max_micro_usd.saturating_sub(state.reserved_micro_usd) {
                return Err(OldError::CostExhausted);
            }
            state.reserved_micro_usd += per_request_micro_usd;
        }
        let output = u64::from(self.output_per_request).min(remaining) as u32;
        state.admitted += 1;
        state.reserved_output += u64::from(output);
        Ok(output)
    }

    pub fn finish(&mut self, usage: Option<&OldReport>, cost_micro_usd: Option<u64>) {
        let state = &mut self.state;
        if let Some(usage) = usage {
            state.completed += 1;
            state.input.observe(usage.input);
            state.output.observe(usage.output);
            state.cache_read.observe(usage.cache_read);
            state.cache_write.observe(usage.cache_write);
            state.reasoning.observe(usage.reasoning);
            state.spent.add(cost_micro_usd);
        } else {
            state.failed += 1;
            state.spent.add(cost_micro_usd);
        }
    }

    pub fn in_flight(&self) -> u32 {
        self.state
            .admitted
            .saturating_sub(self.state.completed + self.state.failed)
    }

    pub fn usage(&self) -> OldUsage {
        let state = &self.state;
        let in_flight = self.in_flight();
        let complete = state.admitted > 0 && state.failed == 0 && in_flight == 0;
        OldUsage {
            admitted_requests: state.admitted,
            completed_requests: state.completed,
            failed_requests: state.failed,
            in_flight_requests: in_flight,
            requested_output_tokens: state.reserved_output,
            reserved_micro_usd: self.cost.map(|_| state.reserved_micro_usd),
            reservation_limit_micro_usd: self.cost.map(|(max, _)| max),
            input_tokens: state.input.reported(complete),
            output_tokens: state.output.reported(complete),
            cache_read_tokens: state.cache_read.reported(complete),
            cache_write_tokens: state.cache_write.reported(complete),
            reasoning_tokens: state.reasoning.reported(complete),
            spent_micro_usd: (!state.spent.unknown).then_some(state.spent.known),
        }
    }
}
