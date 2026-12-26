//! What a Walk Away run has cost, read from what its agent prints, and how each agent is held to the
//! run's limit.
//!
//! | Agent | What it says | How the limit is kept |
//! | --- | --- | --- |
//! | `claude` | its total, when it is done | it is given the limit, and stops itself |
//! | `recode` | its total, after each step | it is given the limit, and stops itself |
//! | `opencode` | the cost of each step | it is stopped after the step that passes the limit |
//! | `codex` | its tokens, when it is done | it is not: what it used is known too late |
//!
//! Limits: Codex's tokens are priced from Recodeing's table at the short-prompt rate, whatever the
//! person really pays, so on a ChatGPT plan the amount is what the API would have cost. What an agent
//! never says is unknown, and never zero.

use recode_core::Usage;
use recode_llm::caps;
use serde_json::Value;

/// Whether `provider` can be held to a limit while it runs.
pub(super) fn keeps_limit(provider: &str) -> bool {
    provider != "codex"
}

/// The arguments that give `provider` the most it may spend.
pub(super) fn limit_args(provider: &str, micro_usd: u64) -> Vec<String> {
    let flag = match provider {
        "claude" => "--max-budget-usd",
        "codex" | "opencode" => return Vec::new(),
        _ => "--max-cost",
    };
    vec![flag.to_string(), dollars(micro_usd)]
}

/// An amount the way `--max-cost` and Claude Code's `--max-budget-usd` read it.
pub(crate) fn dollars(micro_usd: u64) -> String {
    format!("{}.{:06}", micro_usd / 1_000_000, micro_usd % 1_000_000)
}

/// Follows what an agent says of its cost, line by line.
#[derive(Debug, Default)]
pub(super) struct Meter {
    /// What it said so far, in millionths of a dollar.
    total: u64,
    said: bool,
    /// Something was used that has no price.
    unpriced: bool,
    /// The agent gave its account for the whole run.
    closed: bool,
    /// The agent stopped because of the limit it was given.
    pub(super) at_limit: bool,
}

impl Meter {
    /// Read one line. Returns by how much the known cost grew, when the line says anything of it.
    pub(super) fn read(&mut self, line: &str, model: &str) -> Option<u64> {
        let line: Value = serde_json::from_str(line.trim()).ok()?;
        let kind = line["type"].as_str().unwrap_or_default();
        let usd = |value: &Value| {
            let usd = value
                .as_f64()
                .filter(|usd| usd.is_finite() && *usd >= 0.0)?;
            Some((usd * 1_000_000.0).round() as u64)
        };
        if kind == "result" {
            self.at_limit |=
                line["subtype"] == "error_max_budget_usd" || line["error_code"] == "spend_limit";
        }
        let total = if kind == "step_finish" {
            self.total + usd(&line["part"]["cost"])?
        } else if kind == "turn.completed" {
            self.closed = true;
            let Some(cost) = tokens(&line["usage"], model) else {
                self.unpriced = true;
                return None;
            };
            self.total + cost
        } else {
            // A running total, which says again what was said before.
            let total = usd(&line["total_cost_usd"]).or_else(|| usd(&line["cost_usd"]))?;
            self.closed |= kind == "result";
            total
        };
        self.said = true;
        let more = total.saturating_sub(self.total);
        self.total += more;
        Some(more)
    }

    /// Whether the known cost is all there is, now that the agent has ended. One that was stopped or
    /// failed may have used more than it said, unless it gave its account.
    pub(super) fn is_all(&self, succeeded: bool) -> bool {
        self.said && !self.unpriced && (succeeded || self.closed)
    }

    /// Whether the agent has said its last word on the cost. It is ending by itself.
    pub(super) fn is_closed(&self) -> bool {
        self.closed
    }
}

/// What Codex's token counts cost at list price. Its input counts the cached tokens too.
fn tokens(usage: &Value, model: &str) -> Option<u64> {
    let input = usage["input_tokens"].as_u64()?;
    let cached = usage["cached_input_tokens"].as_u64().unwrap_or(0);
    let usage = Usage {
        input: Some(input.checked_sub(cached)?),
        output: Some(usage["output_tokens"].as_u64()?),
        cache_read: Some(cached),
        ..Usage::default()
    };
    caps::caps(model).price?.cost_micro_usd(&usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: &str = r#"{"type":"step_finish","part":{"type":"step-finish","cost":0.2}}"#;
    const DONE: &str = r#"{"type":"result","subtype":"success","total_cost_usd":0.5}"#;

    #[test]
    fn what_was_not_said_is_unknown_unless_the_agent_gave_its_account() {
        let mut silent = Meter::default();
        assert_eq!(silent.read("not json", "m"), None);
        assert_eq!(silent.read(r#"{"type":"system"}"#, "m"), None);
        assert!(!silent.is_all(true), "it said nothing");

        let mut steps = Meter::default();
        assert_eq!(steps.read(STEP, "m"), Some(200_000));
        assert!(steps.is_all(true));
        assert!(!steps.is_all(false), "the step it was in is not counted");

        let mut done = Meter::default();
        assert_eq!(done.read(DONE, "m"), Some(500_000));
        assert_eq!(done.read(DONE, "m"), Some(0), "the same total again");
        assert!(done.is_all(false));
    }

    #[test]
    fn an_agent_says_that_it_stopped_at_the_limit() {
        for line in [
            r#"{"type":"result","subtype":"error_max_budget_usd","total_cost_usd":0.5}"#,
            r#"{"type":"result","is_error":true,"error_code":"spend_limit","total_cost_usd":0.4}"#,
        ] {
            let mut meter = Meter::default();
            meter.read(line, "m");
            assert!(meter.at_limit, "{line}");
        }
        let mut meter = Meter::default();
        meter.read(DONE, "m");
        assert!(!meter.at_limit);
    }

    #[test]
    fn the_limit_is_given_to_those_that_can_keep_it() {
        assert_eq!(
            limit_args("claude", 2_500_000),
            ["--max-budget-usd", "2.500000"]
        );
        assert_eq!(limit_args("recode", 40), ["--max-cost", "0.000040"]);
        assert!(limit_args("opencode", 1).is_empty() && keeps_limit("opencode"));
        assert!(limit_args("codex", 1).is_empty() && !keeps_limit("codex"));
    }
}
