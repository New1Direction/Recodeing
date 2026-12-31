//! What a branch does at the moment, and what it has used, from the index of its chat.
//!
//! # Limits
//!
//! - What the chat had before the branch is not counted: those requests are the other chat's.
//! - When a request has no known cost, the cost of all of them is not known either.

use super::super::viewed::{self, Looking, now};
use super::super::{Answer, clean};
use super::plan::{for_each_mark, requests, tokens_of};
use crate::Shared;
use recode_core::TakeId;
use recode_debugger::event::Kind;
use recode_debugger::index::{Filter, Name};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

/// What of an agent's work is a step to name.
const STEPS: [Kind; 5] = [
    Kind::Request,
    Kind::Tool,
    Kind::Ask,
    Kind::Command,
    Kind::Helper,
];

/// `None` for both while the branch has not done anything that is written down.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Numbers {
    /// The newest step.
    pub doing: Option<Value>,
    pub totals: Option<Value>,
}

/// What the chat `take` of a branch of `project` has by now.
pub(super) async fn numbers(state: &Arc<Shared>, take: &TakeId, project: &Path) -> Answer<Numbers> {
    let viewed = viewed::open_in(state, take.as_str(), project).await?;
    viewed.ask_all(count).await
}

/// How many tokens the next request of the chat `take` can count as at most: its last one, and what was said since.
/// `None` when it has sent none.
pub(super) async fn next_tokens(
    state: &Arc<Shared>,
    take: &TakeId,
    project: &Path,
) -> Answer<Option<u64>> {
    let viewed = viewed::open_in(state, take.as_str(), project).await?;
    let look = |it: &mut Looking<'_>| {
        let Some(last) = it.index.previous(i64::MAX, &requests())? else {
            return Ok(None);
        };
        let carried = it.index.carried(it.store, last.id)?;
        let all = |carried| it.index.messages(&carried, 0, u64::MAX);
        let carried = carried.map_or(Ok(Vec::new()), all)?;
        let sent: HashSet<&str> = carried.iter().map(|sent| &*sent.message).collect();
        let mut since = 0_u64;
        for_each_mark(it, |mark| {
            since = match sent.contains(mark.id.as_str()) {
                true => 0,
                false => since.saturating_add(mark.bytes),
            };
            true
        })?;
        Ok(Some(tokens_of(it, last.id)?.saturating_add(since)))
    };
    viewed.ask_all(look).await
}

pub(super) fn count(it: &mut Looking<'_>) -> Answer<Numbers> {
    let steps = Filter {
        kinds: STEPS.to_vec(),
        ..Filter::default()
    };
    let Some(newest) = it.index.previous(i64::MAX, &steps)? else {
        return Ok(Numbers::default());
    };
    let doing = json!({ "kind": newest.kind, "name": newest.name, "label": newest.label });
    let (now, all) = (now(), u64::MAX);
    let totals = it.index.totals(0, all)?;
    let names = it.index.summary()?.names;
    let sum = |kinds: &[Kind], of: fn(&Name) -> u64| -> u64 {
        let names = names.iter().filter(|name| kinds.contains(&name.kind));
        names.map(of).sum()
    };
    let repeated = it.index.profile(0, all, now)?.repeated;
    // The first of them was not a repetition.
    let repeated: u64 = repeated.iter().map(|it| it.count.saturating_sub(1)).sum();
    let totals = json!({
        "input": totals.input,
        "output": totals.output,
        "cache_read": totals.cache_read,
        "cache_write": totals.cache_write,
        "reasoning": totals.reasoning,
        "requests": totals.requests,
        "calls": sum(&[Kind::Tool], |name| name.count),
        "failures": sum(&[Kind::Tool, Kind::Request], |name| name.failed),
        "repeated": repeated,
        "cost_micro_usd": totals.cost.filter(|_| totals.without_cost == 0),
        "peak_bytes": totals.peak,
        "cpu_ms": totals.cpu.map(|cpu| cpu / 1_000),
    });
    Ok(Numbers {
        doing: Some(clean(&doing)?),
        totals: Some(totals),
    })
}
