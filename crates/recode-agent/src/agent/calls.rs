//! Running the tool calls of one reply: calls that only read together, the others one after another.
//!
//! # Limits
//!
//! - Results are given and shown in the order of the calls, so a quick one can wait for a slow one before it.
//! - When the turn is interrupted, what a read that still runs would have found is dropped.

use crate::check_run::interrupted;
use crate::*;
use std::collections::HashMap;

/// What every call of a turn is run with.
#[derive(Clone, Copy)]
pub(super) struct CallsWith<'a> {
    /// The saved run, in whose journal the calls are.
    pub(super) run: Option<&'a RunId>,
    /// The run that calls to other programs name, saved or not.
    pub(super) effects: &'a RunId,
    pub(super) can_ask: bool,
    pub(super) channels: InteractionChannels<'a>,
    pub(super) cancel: &'a CancellationToken,
}

/// Built-in deterministic file, search, and shell tools whose identical repetition inside a
/// single assistant reply batch is redundant; delegation/interactive/MCP tools are excluded.
fn is_batch_dedup_eligible(name: &str) -> bool {
    matches!(
        name,
        "execute_command"
            | "vm_exec"
            | "read_file"
            | "list_files"
            | "search_code"
            | "find_files"
            | "list_symbols"
            | "code_graph"
            | "code_impact"
            | "patch"
            | "write_file"
            | "delete_file"
            | "move_file"
    )
}

impl Agent {
    /// The results of `calls`, in order, and whether the person closed a question without an answer. `tools` is
    /// another list afterwards when a call started a server.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_calls(
        &self,
        calls: &[ToolCall],
        tools: &mut mcp::Snapshot,
        rolling: &mut Option<super::finish::Rolling>,
        with: CallsWith<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
    ) -> Result<(Vec<Block>, bool), AgentError> {
        let mut results = Vec::with_capacity(calls.len());
        let mut question_closed = false;
        let mut batch_seen: HashMap<(String, String), String> = HashMap::new();
        let mut idx = 0usize;
        while idx < calls.len() {
            self.wait_if_paused(with.cancel, on_update).await?;
            if self.max_parallel_tools > 1 && is_parallel_readonly_call(&calls[idx], tools) {
                let end = calls[idx..]
                    .iter()
                    .position(|c| !is_parallel_readonly_call(c, tools))
                    .map_or(calls.len(), |rel| idx + rel);
                if end - idx >= 2 {
                    let read = self
                        .run_together(
                            &calls[idx..end],
                            tools,
                            with,
                            ask,
                            on_update,
                            on_observation,
                        )
                        .await?;
                    results.extend(read);
                    idx = end;
                    continue;
                }
            }

            let call = calls[idx].clone();
            idx += 1;
            if with.cancel.is_cancelled() {
                return Err(interrupted());
            }
            let effect = self.record_tool_intent(with.run, tools, &call).await?;
            super::finish::call_begins(rolling, &call.name, &call.input, effect);
            let starts_server = tools.starts_server(&call);
            let id = call.id.clone();
            let started = Instant::now();
            on_update(Update::ToolCall(&call));
            on_observation(TurnObservation::ToolStarted {
                call: &call,
                effect,
            });
            // A helper is a whole agent inside this call. In a box it does not make the turn itself larger.
            let batch_key = is_batch_dedup_eligible(&call.name)
                .then(|| {
                    checked_hash(&call.input)
                        .ok()
                        .map(|h| (call.name.clone(), h))
                })
                .flatten();
            let output = if let Some(first_id) =
                batch_key.as_ref().and_then(|k| batch_seen.get(k)).cloned()
            {
                ToolOutput::ok(format!(
                    "[Recodeing duplicate call] Skipped identical `{}` already executed as `{first_id}` in this same reply batch; use that result above.",
                    call.name
                ))
                .with_data(serde_json::json!({"duplicate_of": first_id}))
            } else if let Some(blocked) = self.loop_breaker_blocked(&call) {
                blocked
            } else {
                if effect != Effect::ReadOnly {
                    batch_seen.clear();
                }
                let output = Box::pin(self.call_tool(
                    &call,
                    ToolAccess {
                        specs: &tools.specs,
                        external: Some(&tools.external),
                        run: Some(with.effects),
                        can_ask: with.can_ask,
                        cancel: Some(with.cancel),
                        choices: with.channels.choices,
                        approvals: with.channels.approvals,
                    },
                    ask,
                ))
                .await;
                if let Err(error) = &output {
                    self.record(|recorder| recorder.broke_off(&call.id, error));
                }
                // Its answer then says that nobody knows what it did.
                if output.is_err() && self.is_stopped(with.cancel) {
                    return Err(interrupted());
                }
                if let Some(key) = batch_key {
                    batch_seen.insert(key, call.id.clone());
                }
                output?
            };
            let took = Took {
                ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                times: None,
            };
            question_closed |= call.name == "ask_choice"
                && output.data.get("answer_dismissed").and_then(Value::as_bool) == Some(true);
            let block = self
                .finish_tool_call(
                    with.run,
                    tools,
                    call,
                    output,
                    took,
                    with.cancel,
                    &mut *on_update,
                    &mut *on_observation,
                )
                .await?;
            super::finish::call_ended(rolling, &id, effect);
            results.push(block);
            // The server that just started may list its tools differently than last
            // time. If the new list cannot be taken, calls to it say why.
            if starts_server && let Ok(current) = self.offered_tools_for_turn(with.cancel).await {
                *tools = current;
            }
        }
        Ok((results, question_closed))
    }

    /// `calls`, which only read, noted in the journal and allowed or answered with why not. None has run yet.
    async fn prepared_reads(
        &self,
        calls: &[ToolCall],
        tools: &mcp::Snapshot,
        with: CallsWith<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
    ) -> Result<Vec<ParallelItem>, AgentError> {
        let mut prepared_batch = Vec::with_capacity(calls.len());
        let mut seen_reads: HashMap<(String, String), String> = HashMap::new();
        for call in calls.iter().cloned() {
            if with.cancel.is_cancelled() {
                return Err(interrupted());
            }
            self.record_tool_intent(with.run, tools, &call).await?;
            if is_batch_dedup_eligible(&call.name)
                && let Ok(hash) = checked_hash(&call.input)
            {
                let key = (call.name.clone(), hash);
                if let Some(first_id) = seen_reads.get(&key) {
                    let output = ToolOutput::ok(format!(
                        "[Recodeing duplicate call] Skipped identical `{}` already queued as `{first_id}` in this same reply batch; use that result above.",
                        call.name
                    ))
                    .with_data(serde_json::json!({"duplicate_of": first_id}));
                    prepared_batch.push(ParallelItem::Immediate { call, output });
                    continue;
                }
                seen_reads.insert(key, call.id.clone());
            }
            if let Some(output) = self.loop_breaker_blocked(&call) {
                prepared_batch.push(ParallelItem::Immediate { call, output });
                continue;
            }
            let Some(spec) = tools.specs.iter().find(|s| s.name == call.name) else {
                prepared_batch.push(ParallelItem::Immediate {
                    call: call.clone(),
                    output: ToolOutput::error(format!("unknown tool `{}`", call.name)),
                });
                continue;
            };
            let item = self
                .prepare_builtin_tool(
                    &call,
                    spec,
                    (with.can_ask, with.channels.approvals),
                    ask,
                    Some(with.cancel),
                )
                .await?;
            prepared_batch.push(match item {
                BuiltinPrepared::Run(prepared, options, root) => ParallelItem::Ready {
                    call,
                    prepared,
                    options,
                    root,
                },
                BuiltinPrepared::Finish(output) => ParallelItem::Immediate { call, output },
            });
        }
        Ok(prepared_batch)
    }

    /// The results of `calls`, which only read, with no more of them at once than the setting allows.
    async fn run_together(
        &self,
        calls: &[ToolCall],
        tools: &mcp::Snapshot,
        with: CallsWith<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
    ) -> Result<Vec<Block>, AgentError> {
        let prepared_batch = self.prepared_reads(calls, tools, with, ask).await?;
        let limit = self.max_parallel_tools.min(prepared_batch.len());
        let total = prepared_batch.len();
        let mut slots: Vec<Option<Block>> = vec![None; total];
        let mut completed: Vec<Option<(ToolCall, ToolOutput, Took)>> =
            (0..total).map(|_| None).collect();
        let clock = self.recorder.as_ref().map(crate::recorder::Recorder::clock);
        let mut items: Vec<Option<ParallelItem>> = prepared_batch.into_iter().map(Some).collect();
        let mut join_set: tokio::task::JoinSet<(usize, ToolCall, ToolOutput, Took)> =
            tokio::task::JoinSet::new();
        let mut next_launch = 0usize;
        let mut next_emit = 0usize;
        let mut in_flight = 0usize;

        while next_launch < total && in_flight < limit {
            if let Some(item) = items[next_launch].take() {
                launch_parallel_item(
                    next_launch,
                    item,
                    clock.clone(),
                    &mut join_set,
                    &mut *on_update,
                    &mut *on_observation,
                );
                in_flight += 1;
            }
            next_launch += 1;
        }

        while in_flight > 0 {
            let joined = tokio::select! {
                _ = with.cancel.cancelled() => {
                    join_set.abort_all();
                    return Err(interrupted());
                }
                joined = join_set.join_next() => joined,
            };
            in_flight -= 1;
            let (slot_idx, call, raw_output, took) = match joined {
                Some(Ok(tuple)) => tuple,
                Some(Err(_)) => {
                    join_set.abort_all();
                    return Err(unknown_tool_outcome("read_only_tool", None));
                }
                None => break,
            };
            let output = require_known_tool_outcome(raw_output, &call.name)?;
            completed[slot_idx] = Some((call, output, took));

            while next_emit < total
                && let Some((done_call, done_output, took)) = completed[next_emit].take()
            {
                let block = self
                    .finish_tool_call(
                        with.run,
                        tools,
                        done_call,
                        done_output,
                        took,
                        with.cancel,
                        &mut *on_update,
                        &mut *on_observation,
                    )
                    .await?;
                slots[next_emit] = Some(block);
                next_emit += 1;
            }

            if next_launch < total
                && in_flight < limit
                && let Some(item) = items[next_launch].take()
            {
                launch_parallel_item(
                    next_launch,
                    item,
                    clock.clone(),
                    &mut join_set,
                    &mut *on_update,
                    &mut *on_observation,
                );
                in_flight += 1;
                next_launch += 1;
            }
        }
        Ok(slots.into_iter().flatten().collect())
    }
}
