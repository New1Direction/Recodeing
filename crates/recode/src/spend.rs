//! `--max-cost`: the most one run may spend.

use anyhow::{Result, bail};
use recode_agent::budget::{RunBudget, RunLimits};
use recode_core::config::Settings;
use std::sync::Arc;

#[derive(clap::Args, Debug, Default)]
pub(crate) struct SpendArgs {
    /// The most this run may spend, in US dollars, such as 2.50. The lower of this and
    /// `limits.max_cost_micro_usd` in your settings counts. A model without a price is refused.
    #[arg(long, value_name = "USD", value_parser = micro_usd)]
    max_cost: Option<u64>,
}

impl SpendArgs {
    /// Put the limit into the settings the run acts on. It never raises the one that is there.
    pub(crate) fn apply(&self, settings: &mut Settings) {
        let limits = [self.max_cost, settings.limits.max_cost_micro_usd];
        settings.limits.max_cost_micro_usd = limits.into_iter().flatten().min();
    }

    /// A limit that nothing would keep is an error, and not left aside.
    pub(crate) fn only_for_a_run(&self) -> Result<()> {
        if self.max_cost.is_some() {
            bail!(
                "--max-cost is for a run, not for this command. For the dashboard, set limits.max_cost_micro_usd in your settings"
            );
        }
        Ok(())
    }
}

/// One budget for several tasks that run at once, when there is a limit.
pub(crate) fn shared_budget(
    settings: &Settings,
    output_per_request: Option<u32>,
) -> Result<Option<Arc<RunBudget>>> {
    let Some(limit) = settings.limits.max_cost_micro_usd else {
        return Ok(None);
    };
    let budget = RunBudget::new(RunLimits {
        max_requests: u32::MAX,
        output_per_request: output_per_request.unwrap_or(8192),
        max_requested_output: None,
    })?;
    Ok(Some(Arc::new(budget.with_spend_limit(Some(limit))?)))
}

/// Dollars as millionths of a dollar, without going through a float.
fn micro_usd(text: &str) -> Result<u64, String> {
    let wrong = || "an amount in dollars above 0, such as 2.50".to_string();
    let (whole, part) = text.trim().split_once('.').unwrap_or((text.trim(), ""));
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    if (whole.is_empty() && part.is_empty()) || part.len() > 6 || !digits(whole) || !digits(part) {
        return Err(wrong());
    }
    let micro: Option<u64> = format!("{whole}{part:0<6}").parse().ok();
    micro.filter(|micro| *micro > 0).ok_or_else(wrong)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dollars_are_read_exactly() {
        for (text, micro) in [
            ("2.50", 2_500_000),
            ("5", 5_000_000),
            (".25", 250_000),
            ("0.000001", 1),
            (" 1. ", 1_000_000),
        ] {
            assert_eq!(micro_usd(text), Ok(micro), "{text}");
        }
        for text in [
            "",
            ".",
            "0",
            "0.0",
            "-1",
            "+1",
            "1e3",
            "$5",
            "0.0000001",
            "1.2.3",
            "99999999999999",
        ] {
            assert!(micro_usd(text).is_err(), "{text}");
        }
    }

    #[test]
    fn the_lower_limit_counts() {
        for (flag, set, counts) in [
            (Some(5), None, Some(5)),
            (Some(5), Some(3), Some(3)),
            (Some(2), Some(3), Some(2)),
            (None, Some(3), Some(3)),
            (None, None, None),
        ] {
            let mut settings = Settings::default();
            settings.limits.max_cost_micro_usd = set;
            SpendArgs { max_cost: flag }.apply(&mut settings);
            assert_eq!(settings.limits.max_cost_micro_usd, counts);
        }
    }
}
