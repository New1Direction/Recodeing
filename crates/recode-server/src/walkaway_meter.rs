//! What the agent program of a run says it has cost.
//!
//! | Agent | What it says | How the cap is kept |
//! | --- | --- | --- |
//! | `claude` | its total, when it is done | it is given the cap, and stops itself |
//! | `recode` | its total, after each request and at the end | it is given the cap, and stops itself |
//! | `opencode` | the cost of each step | it is stopped after the step that passes the cap |
//! | `codex` | its tokens, when it is done | it is not: what it used is known too late |
//!
//! Of a total only what it adds to the one before is counted, so the last one is the whole cost.
//!
//! # Limits
//!
//! - Codex's tokens are priced from Recodeing's table at the short-prompt rate, whatever the person really
//!   pays, so on a ChatGPT plan the amount is what the API would have cost.
//! - A model without a price in that table makes the cost unknown. So does an agent that says that it does
//!   not know, or nothing at all, and once that is so the run's cost stays unknown.
//! - `opencode` is stopped as soon as it has said that a step ended. What a request cost that it had sent by
//!   then, and that had no answer yet, is not counted.

use recode_core::Usage;
use recode_core::dollars::{micro_usd, plain};
use recode_kernel::budget::{Budget, Refusal};
use recode_llm::caps::caps;
use serde_json::Value;
use std::sync::Mutex;

/// Whether `provider` can be held to a cap while it runs.
pub(super) fn keeps_cap(provider: &str) -> bool {
    provider != "codex"
}

/// The arguments that give `provider` the most it may spend, when it takes any.
pub(super) fn cap_args(provider: &str, micro_usd: u64) -> Vec<String> {
    let flag = match provider {
        "claude" => "--max-budget-usd",
        "recode" => "--max-cost",
        _ => return Vec::new(),
    };
    vec![flag.to_string(), plain(micro_usd)]
}

/// What one line says of the program's cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cost {
    /// `None` when the program says that it does not know, or when what it used has no price.
    micro_usd: Option<u64>,
    /// Of one step alone. Otherwise it is all that the program has cost so far.
    is_step: bool,
    /// The program goes on after this line, and may spend more.
    so_far: bool,
}

impl Cost {
    /// `model` is the one that a program which names only its tokens was told to use.
    fn of_line(line: &Value, model: &str) -> Option<Self> {
        let kind = line.get("type").and_then(Value::as_str);
        if kind == Some("step_finish") {
            return Some(Self {
                micro_usd: cost_of_step(&line["part"]),
                is_step: true,
                so_far: true,
            });
        }
        if kind == Some("turn.completed") {
            return Some(Self {
                micro_usd: price_of_tokens(&line["usage"], model),
                is_step: true,
                so_far: false,
            });
        }
        // The total of a helper alone. That of the program itself covers it.
        if line.get("parent_tool_use_id").is_some_and(Value::is_string) {
            return None;
        }
        let dollars = line.get("total_cost_usd").or_else(|| line.get("cost_usd"));
        let in_dollars = dollars.and_then(Value::as_f64).and_then(micro_usd);
        let exact = line.get("cost_micro_usd");
        exact.or(dollars)?;
        Some(Self {
            micro_usd: exact.and_then(Value::as_u64).or(in_dollars),
            is_step: false,
            so_far: kind != Some("result"),
        })
    }
}

/// OpenCode says 0 also for a model whose price it does not know, and for one that a plan pays for. So a 0 is known only
/// for a step that used nothing.
fn cost_of_step(part: &Value) -> Option<u64> {
    let cost = part["cost"].as_f64().and_then(micro_usd)?;
    (cost > 0 || is_zero(&part["tokens"])).then_some(cost)
}

/// Whether every count in `tokens` is 0, also those of the cache, which are a level deeper.
fn is_zero(tokens: &Value) -> bool {
    match tokens {
        Value::Object(kinds) => !kinds.is_empty() && kinds.values().all(is_zero),
        count => count.as_u64() == Some(0),
    }
}

/// What Codex's token counts cost at list price. Its input counts the cached tokens too.
fn price_of_tokens(usage: &Value, model: &str) -> Option<u64> {
    let input = usage["input_tokens"].as_u64()?;
    let cached = usage["cached_input_tokens"].as_u64().unwrap_or(0);
    let usage = Usage {
        input: Some(input.checked_sub(cached)?),
        output: Some(usage["output_tokens"].as_u64()?),
        cache_read: Some(cached),
        ..Usage::default()
    };
    caps(model).price?.cost_micro_usd(&usage)
}

/// A line that may say something of the cost. The others are not read as JSON, as there are many.
fn telling(line: &str) -> Option<Value> {
    let words = ["cost", "usage", "step_", "error_"];
    if !words.iter().any(|word| line.contains(word)) {
        return None;
    }
    serde_json::from_str(line.trim()).ok()
}

/// Counts in a run's budget what its program says, each amount once.
#[derive(Debug, Default)]
pub(super) struct Meter {
    model: String,
    /// What the run is known to have cost when this program started.
    before_micro_usd: u64,
    counted_micro_usd: u64,
    said: Option<Cost>,
    /// It has said that it does not know its cost, and whether that was passed on.
    is_lost: bool,
    is_told: bool,
    /// Only a part of a line could be read since, which may have said a cost.
    is_unsure: bool,
    /// The last step has ended, and the program did not say that another began.
    is_between_steps: bool,
    /// The program stopped because of the cap it was given.
    is_at_cap: bool,
    /// What it says of actions that were refused, as nobody could be asked.
    refused: Option<String>,
}

impl Meter {
    /// For a program that goes on with a run, and uses `model`.
    pub(super) fn after(budget: &Mutex<Budget>, model: &str) -> Self {
        let budget = budget.lock().unwrap_or_else(|poison| poison.into_inner());
        Self {
            model: model.to_string(),
            before_micro_usd: budget.usage().spent_micro_usd.unwrap_or(0),
            ..Self::default()
        }
    }

    /// Count what `line` adds to the cost, if it names one, and say whether the program may go on.
    pub(super) fn read(
        &mut self,
        budget: &Mutex<Budget>,
        line: &str,
    ) -> Option<Result<(), Refusal>> {
        let line = telling(line)?;
        self.is_between_steps &= line["type"] != "step_start";
        if line["type"] == "result" {
            self.is_at_cap =
                line["subtype"] == "error_max_budget_usd" || line["error_code"] == "spend_limit";
            let is_refused = line["error_code"] == "approval_unavailable";
            let why = line["error"].as_str().filter(|_| is_refused);
            self.refused = why.map(str::to_string);
        }
        let cost = Cost::of_line(&line, &self.model)?;
        self.said = Some(cost);
        self.is_unsure = false;
        self.is_between_steps = cost.is_step && cost.so_far && cost.micro_usd.is_some();
        let mut budget = budget.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(amount) = cost.micro_usd else {
            // The number so far is no longer what it has cost.
            *budget = budget.record_spend(None);
            self.is_lost = true;
            return Some(Ok(()));
        };
        let added = if cost.is_step {
            amount
        } else {
            amount.saturating_sub(self.counted_micro_usd)
        };
        self.counted_micro_usd = self.counted_micro_usd.saturating_add(added);
        *budget = budget.record_spend(Some(added));
        // It is at least what is known, and that alone may be too much. What the budget holds for the program is a guess
        // at the same cost, so it does not count here.
        let known = self.before_micro_usd.saturating_add(self.counted_micro_usd);
        Some(match budget.limits().spend_ceiling() {
            Some(ceiling) if known >= ceiling => Err(Refusal::SpendReached { ceiling }),
            _ => Ok(()),
        })
    }

    /// A line came of which only a part could be read.
    pub(super) fn miss(&mut self) {
        self.is_unsure = true;
        self.is_between_steps = false;
    }

    /// Whether the program has said its last word on the cost. It is ending by itself.
    pub(super) fn has_given_account(&self) -> bool {
        self.said.is_some_and(|said| !said.so_far)
    }

    /// Whether the program ended because of the cap it was given.
    pub(super) fn is_at_cap(&self) -> bool {
        self.is_at_cap
    }

    /// Why it did not do all that it wanted, if somebody would have had to allow it.
    pub(super) fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// True once, after the program has said that it does not know its cost.
    pub(super) fn has_just_lost_count(&mut self) -> bool {
        let is_news = self.is_lost && !self.is_told;
        self.is_told |= is_news;
        is_news
    }

    /// What the run has cost at least, if this program's last word on it was a number.
    pub(super) fn known_micro_usd(&self) -> Option<u64> {
        self.said?.micro_usd?;
        Some(self.before_micro_usd.saturating_add(self.counted_micro_usd))
    }

    /// What the program cost beyond what was counted, now that it has ended: nothing when it said its
    /// whole cost, and `None` when that cannot be known. After a total so far, a program that was
    /// `cut_short` may have spent more, and so may one that said something since that could not be read.
    pub(super) fn rest(&self, cut_short: bool) -> Option<u64> {
        let said = self.said.filter(|_| !self.is_unsure)?;
        if cut_short && said.so_far {
            return None;
        }
        said.micro_usd.map(|_| 0)
    }

    /// [`Self::rest`] of a program that was stopped at its cap, right after it named a cost. A step that has
    /// ended is paid for, and it was stopped before it said that another began.
    pub(super) fn rest_at_cap(&self, cut_short: bool) -> Option<u64> {
        if self.is_between_steps {
            return Some(0);
        }
        self.rest(cut_short)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_kernel::budget::Limits;

    #[test]
    fn a_line_says_a_total_or_that_it_is_unknown_or_nothing() {
        let cost = |micro_usd, so_far| {
            Some(Cost {
                micro_usd,
                is_step: false,
                so_far,
            })
        };
        for (line, expected) in [
            (
                r#"{"type":"result","total_cost_usd":0.25}"#,
                cost(Some(250_000), false),
            ),
            (
                r#"{"type":"result","cost_usd":0.25}"#,
                cost(Some(250_000), false),
            ),
            (r#"{"cost_micro_usd":7}"#, cost(Some(7), true)),
            (
                r#"{"type":"result","total_cost_usd":null}"#,
                cost(None, false),
            ),
            (
                r#"{"type":"result","total_cost_usd":-1}"#,
                cost(None, false),
            ),
            (
                r#"{"subtype":"meter","total_cost_usd":0.1,"parent_tool_use_id":null}"#,
                cost(Some(100_000), true),
            ),
            (
                r#"{"subtype":"meter","total_cost_usd":0.1,"parent_tool_use_id":"c1"}"#,
                None,
            ),
            (r#"{"type":"assistant","text":"the cost is $3"}"#, None),
            (r#"{"message":{"total_cost_usd":3.0}}"#, None),
            ("total_cost_usd: 3", None),
        ] {
            let said = telling(line).and_then(|line| Cost::of_line(&line, "m"));
            assert_eq!(said, expected, "{line}");
        }
    }

    /// What is held while a program runs is a guess at what it will cost. It is no part of what it did cost.
    #[test]
    fn what_is_held_for_a_program_brings_its_cap_no_nearer() {
        let budget = budget_of(1_000_000);
        let held = budget.lock().unwrap().admit_estimated(Some(10_000));
        *budget.lock().unwrap() = held.unwrap().0;
        let mut meter = Meter::after(&budget, "m");
        assert_eq!(
            meter.read(&budget, r#"{"cost_micro_usd":999999}"#),
            Some(Ok(()))
        );
        let over = Err(Refusal::SpendReached { ceiling: 1_000_000 });
        assert_eq!(
            meter.read(&budget, r#"{"cost_micro_usd":1000000}"#),
            Some(over)
        );
    }

    #[test]
    fn a_step_that_used_tokens_did_not_cost_nothing() {
        for (part, expected) in [
            (
                r#"{"cost":0.2,"tokens":{"input":5,"output":1}}"#,
                Some(200_000),
            ),
            (
                r#"{"cost":0,"tokens":{"input":0,"output":0,"cache":{"read":0}}}"#,
                Some(0),
            ),
            (
                r#"{"cost":0,"tokens":{"input":0,"output":0,"cache":{"read":9}}}"#,
                None,
            ),
            (r#"{"cost":0,"tokens":{}}"#, None),
            (r#"{"cost":0,"tokens":{"input":5,"output":1}}"#, None),
            (r#"{"cost":0,"tokens":{"input":0,"output":1}}"#, None),
            (r#"{"cost":0}"#, None),
            (r#"{"tokens":{"input":0,"output":0}}"#, None),
        ] {
            let line = format!(r#"{{"type":"step_finish","part":{part}}}"#);
            let said = telling(&line).and_then(|line| Cost::of_line(&line, "m"));
            assert_eq!(said.unwrap().micro_usd, expected, "{line}");
        }
    }

    #[test]
    fn a_total_that_falls_takes_nothing_back() {
        let limits = Limits::new(10, 10).unwrap();
        let limits = limits.with_spend_ceiling(Some(1_000)).unwrap();
        let budget = Mutex::new(Budget::new(limits));
        let mut meter = Meter::default();
        let mut read = |line: &str| meter.read(&budget, line);
        assert_eq!(read(r#"{"cost_micro_usd":500}"#), Some(Ok(())));
        assert_eq!(read(r#"{"cost_micro_usd":200}"#), Some(Ok(())));
        assert_eq!(read("words"), None);
        assert_eq!(
            read(r#"{"cost_micro_usd":1000}"#),
            Some(Err(Refusal::SpendReached { ceiling: 1_000 }))
        );
        let spent = budget.lock().unwrap().usage().spent_micro_usd;
        assert_eq!(spent, Some(1_000));
    }

    #[test]
    fn a_total_that_is_lost_is_unknown_and_a_later_one_still_meets_the_cap() {
        let limits = Limits::new(10, 10).unwrap();
        let limits = limits.with_spend_ceiling(Some(1_000)).unwrap();
        let budget = Mutex::new(Budget::new(limits));
        let mut meter = Meter::default();
        let spent = || budget.lock().unwrap().usage().spent_micro_usd;
        for (line, expected, is_news) in [
            (r#"{"cost_micro_usd":500}"#, Ok(()), false),
            (r#"{"total_cost_usd":null}"#, Ok(()), true),
            (r#"{"total_cost_usd":null}"#, Ok(()), false),
            (r#"{"cost_micro_usd":900}"#, Ok(()), false),
            (
                r#"{"cost_micro_usd":1000}"#,
                Err(Refusal::SpendReached { ceiling: 1_000 }),
                false,
            ),
        ] {
            assert_eq!(meter.read(&budget, line), Some(expected), "{line}");
            assert_eq!(meter.has_just_lost_count(), is_news, "{line}");
        }
        assert_eq!(spent(), None);
    }

    #[test]
    fn what_the_run_cost_before_counts_after_the_count_was_lost() {
        let limits = Limits::new(10, 10).unwrap();
        let limits = limits.with_spend_ceiling(Some(2_000)).unwrap();
        let budget = Mutex::new(Budget::new(limits).record_spend(Some(1_200)));
        let mut meter = Meter::after(&budget, "m");
        let over = Err(Refusal::SpendReached { ceiling: 2_000 });
        for (total, expected) in [
            ("100", Ok(())),
            ("null", Ok(())),
            ("799", Ok(())),
            ("800", over),
        ] {
            let line = format!(r#"{{"cost_micro_usd":{total}}}"#);
            assert_eq!(meter.read(&budget, &line), Some(expected), "{line}");
        }
        assert_eq!(meter.known_micro_usd(), Some(2_000));
    }

    const STEP: &str = r#"{"type":"step_finish","part":{"type":"step-finish","cost":0.2}}"#;

    fn budget_of(ceiling: u64) -> Mutex<Budget> {
        let limits = Limits::new(10, 10).unwrap();
        Mutex::new(Budget::new(
            limits.with_spend_ceiling(Some(ceiling)).unwrap(),
        ))
    }

    #[test]
    fn steps_are_added_up_and_one_that_began_is_not_known() {
        let budget = budget_of(300_000);
        let mut meter = Meter::default();
        assert_eq!(meter.read(&budget, STEP), Some(Ok(())));
        assert_eq!(meter.rest(false), Some(0));
        assert_eq!(meter.rest(true), None, "it may have been in the next step");
        let over = Err(Refusal::SpendReached { ceiling: 300_000 });
        assert_eq!(meter.read(&budget, STEP), Some(over));
        assert_eq!(meter.known_micro_usd(), Some(400_000));
        assert!(!meter.has_given_account());
        assert_eq!(meter.rest_at_cap(true), Some(0));
        assert_eq!(meter.read(&budget, r#"{"type":"step_start"}"#), None);
        assert_eq!(meter.rest_at_cap(true), None);

        let mut silent = Meter::default();
        silent.read(&budget, r#"{"type":"step_finish","part":{}}"#);
        assert_eq!(silent.rest_at_cap(true), None, "a step without a cost");
    }

    #[test]
    fn tokens_are_priced_unless_the_model_has_no_price() {
        let line = r#"{"type":"turn.completed","usage":{"input_tokens":3,"cached_input_tokens":1,"output_tokens":2}}"#;
        let price = caps("claude-sonnet-5-5").price.unwrap();
        let expected = price.cost_micro_usd(&Usage {
            input: Some(2),
            output: Some(2),
            cache_read: Some(1),
            ..Usage::default()
        });
        for (model, spent) in [("claude-sonnet-5-5", expected), ("nobody-knows-it", None)] {
            let budget = budget_of(1_000_000);
            let mut meter = Meter::after(&budget, model);
            assert!(meter.read(&budget, line).is_some());
            assert!(meter.has_given_account());
            let known = budget.lock().unwrap().usage().spent_micro_usd;
            assert_eq!(
                (known, meter.rest(true)),
                (spent, spent.map(|_| 0)),
                "{model}"
            );
        }
    }

    #[test]
    fn a_program_says_that_it_stopped_at_its_cap() {
        for (line, at_cap) in [
            (
                r#"{"type":"result","subtype":"error_max_budget_usd","total_cost_usd":0.5}"#,
                true,
            ),
            (
                r#"{"type":"result","is_error":true,"error_code":"spend_limit","total_cost_usd":0.4}"#,
                true,
            ),
            (
                r#"{"type":"result","subtype":"success","total_cost_usd":0.5}"#,
                false,
            ),
        ] {
            let mut meter = Meter::default();
            meter.read(&budget_of(1_000_000), line);
            assert_eq!(meter.is_at_cap(), at_cap, "{line}");
            assert_eq!(meter.rest(true), Some(0), "it gave its account");
        }
    }

    #[test]
    fn what_was_refused_for_want_of_an_answer_is_kept() {
        for (code, expected) in [("approval_unavailable", Some("1 action")), ("other", None)] {
            let mut meter = Meter::default();
            let line = format!(r#"{{"type":"result","error_code":"{code}","error":"1 action"}}"#);
            meter.read(&budget_of(1_000_000), &line);
            assert_eq!(meter.refused(), expected);
        }
    }

    #[test]
    fn the_cap_is_given_to_those_that_can_keep_it() {
        assert_eq!(
            cap_args("claude", 2_500_000),
            ["--max-budget-usd", "2.500000"]
        );
        assert_eq!(cap_args("recode", 40), ["--max-cost", "0.000040"]);
        assert!(cap_args("opencode", 1).is_empty() && keeps_cap("opencode"));
        assert!(cap_args("codex", 1).is_empty() && !keeps_cap("codex"));
    }
}
