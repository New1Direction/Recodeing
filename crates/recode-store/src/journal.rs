//! The run journal: what the agent was about to do, written down before it does it.
//!
//! The rule is **intent before effect**.
//!
//! - A model call is recorded as `sent` before the request leaves, and becomes `completed` or
//!   `failed` when the answer is known. A call still `sent` whose process has died becomes
//!   `lost`: the provider may have done the work and billed for it, and nobody saw the reply.
//!   A lost call is never re-sent by this crate; that decision belongs to a person.
//! - A tool call is recorded as an intent (run, call id, tool, input hash, effect class) before
//!   it runs, and gets its result after. An intent with no result is a call that may or may not
//!   have happened. What to do about it depends on its effect class, which is why the class is
//!   stored: a read can simply run again; an effect has to be checked or asked about.
//!
//! [`Store::recover`] finds what dead processes left behind. It tells dead from busy with the
//! owner lock each open [`Store`] holds, so it is safe to call while other processes are working.
//!
//! # Limits
//!
//! - The journal records that a request was sent and what it cost, not the request or the reply.
//!   Replies live in the take's messages; full payloads belong on the tape.
//! - Hashes are opaque text chosen by the caller. The store compares them and never computes one.
//! - Recovery marks and reports. It does not retry anything, re-run any tool, or resume a run.
//! - Two [`Store`]s opened by one process count as two owners. Dropping the store that started a
//!   call while the call is still in flight makes that call look abandoned to other processes.

use crate::error::{StoreError, corrupt, shown};
use crate::messages::{IndexText, StoredMessage, append_in};
use crate::store::{Result, Store};
use crate::takes::{
    TakeState, add_to_totals, is_model_ref, parse_message_id, parse_take_id, require_take_exists,
    touch_state,
};
use recode_core::{
    Channel, Coded, Completion, Effect, LlmError, Message, MessageId, ModelRef, RunId, StopReason,
    TakeId, Usage,
};
use rusqlite::{Connection, OptionalExtension, Params, Row, Transaction, params};
use serde::{Deserialize, Serialize};

text_enum! {
    /// Where a run stands.
    RunState {
        /// The loop is working, as far as the journal knows.
        Running => "running",
        /// The turn ended and the loop said so.
        Finished => "finished",
        /// The turn could not continue.
        Failed => "failed",
        /// The process running it died. Set by [`Store::recover`].
        Interrupted => "interrupted",
    }
}

text_enum! {
    /// Where a model call stands.
    ModelCallState {
        /// Recorded, and the request may be on the wire. No outcome yet.
        Sent => "sent",
        /// The reply arrived whole.
        Completed => "completed",
        /// The request failed and the loop saw it fail.
        Failed => "failed",
        /// Nobody saw how it ended. It may have been billed.
        Lost => "lost",
    }
}

text_enum! {
    /// How a tool call ended.
    ToolOutcome {
        /// The tool ran and returned normally.
        Ok => "ok",
        /// The tool ran and reported an error.
        Error => "error",
        /// Interrupted; it is being run again under a new intent.
        Retry => "retry",
        /// Interrupted; a check or a person confirmed its effect did happen.
        Applied => "applied",
        /// Interrupted; it is treated as not having happened.
        Failed => "failed",
    }
}

/// What to do with a tool call that was interrupted before it had a result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Resolution {
    /// Run it again. Right for read-only calls.
    Retry,
    /// Its effect happened; carry on as if it had returned.
    Applied,
    /// Treat it as failed.
    Failed,
}

impl Resolution {
    fn outcome(self) -> ToolOutcome {
        match self {
            Resolution::Retry => ToolOutcome::Retry,
            Resolution::Applied => ToolOutcome::Applied,
            Resolution::Failed => ToolOutcome::Failed,
        }
    }
}

/// The journal's handle for one model call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelCallId(
    /// The row id of the call in the journal.
    pub i64,
);

impl std::fmt::Display for ModelCallId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    /// The turn ended. `stop` is the last model stop reason, or `Cancelled` after a cut.
    Finished {
        /// Why the turn stopped.
        stop: StopReason,
    },
    /// The turn could not continue.
    Failed {
        /// A stable error code, for example `context_overflow`.
        code: String,
        /// The error as shown to a person.
        message: String,
    },
}

/// One run, as journaled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    /// The run's id.
    pub id: RunId,
    /// The take it belongs to.
    pub take: TakeId,
    /// Which run of the take this is, from 1.
    pub seq: u64,
    /// The open store that started it.
    pub owner: String,
    /// Where the run stands.
    pub state: RunState,
    /// Set when the run finished.
    pub stop: Option<StopReason>,
    /// Set when the run failed.
    pub error_code: Option<String>,
    /// The error as shown to a person, when the run failed.
    pub error_message: Option<String>,
    /// When it started, in milliseconds since the Unix epoch.
    pub started_ms: u64,
    /// When it ended. `None` while it is running.
    pub ended_ms: Option<u64>,
}

/// What is known about a model request before it is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelCallStart {
    /// What the request is for.
    pub channel: Channel,
    /// The model asked for.
    pub model: ModelRef,
    /// A hash of the request, made by the caller after redaction. Lets a later run recognise the
    /// same request.
    pub request_hash: String,
}

/// A model request that came back whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelCallDone {
    /// Token counts as the provider reported them. Unreported counts stay `None`.
    pub usage: Usage,
    /// Why the model stopped.
    pub stop: StopReason,
    /// What the request cost, in micro-dollars. `None` when the price is not known; the take's
    /// total cost then becomes unknown too. Never pass `Some(0)` to mean "don't know".
    pub cost_micro_usd: Option<u64>,
    /// The model that answered, when it was not the one asked for.
    pub served_by: Option<String>,
}

impl ModelCallDone {
    /// Take usage, stop reason and the answering model from a finished reply.
    pub fn from_completion(completion: &Completion, cost_micro_usd: Option<u64>) -> Self {
        Self {
            usage: completion.usage,
            stop: completion.stop.clone(),
            cost_micro_usd,
            served_by: completion.served_by.clone(),
        }
    }
}

/// A model request that failed where the loop could see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelCallFailure {
    /// A stable error code, for example `rate_limited`.
    pub code: String,
    /// The error as shown to a person.
    pub message: String,
    /// Whether sending the same request again could succeed unchanged.
    pub retryable: bool,
    /// What the failed request cost. `Some(0)` only when it is certain the provider did no work
    /// (connection refused, HTTP 429). `None` when it may have been billed.
    pub cost_micro_usd: Option<u64>,
}

impl ModelCallFailure {
    /// Describe an [`LlmError`]. The cost is `Some(0)` exactly when the error is one that
    /// provably happened before the provider did any work ([`Coded::retryable`]); otherwise it
    /// is unknown.
    pub fn from_error(error: &LlmError) -> Self {
        Self {
            code: error.code().to_string(),
            message: error.to_string(),
            retryable: error.retryable(),
            cost_micro_usd: error.failure_cost_micro_usd(),
        }
    }
}

/// Why a model call failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallError {
    /// A stable error code, for example `rate_limited`.
    pub code: String,
    /// The error as shown to a person.
    pub message: String,
    /// Whether sending the same request again could succeed unchanged.
    pub retryable: bool,
}

/// One model call, as journaled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCallRecord {
    /// The journal's handle for the call.
    pub id: ModelCallId,
    /// The run that made it.
    pub run: RunId,
    /// The take it belongs to.
    pub take: TakeId,
    /// Which request of the run this is, from 1.
    pub step: u64,
    /// The open store that sent it.
    pub owner: String,
    /// What the request was for.
    pub channel: Channel,
    /// The model asked for.
    pub model: ModelRef,
    /// The request hash the caller supplied.
    pub request_hash: String,
    /// Where the call stands.
    pub state: ModelCallState,
    /// When it was recorded as sent, in milliseconds since the Unix epoch.
    pub sent_ms: u64,
    /// When its outcome was recorded. `None` while it is `sent`.
    pub ended_ms: Option<u64>,
    /// Set when the call completed. Unreported counts inside stay `None`.
    pub usage: Option<Usage>,
    /// Why the model stopped, when the call completed.
    pub stop: Option<StopReason>,
    /// `None` means unknown, whatever the state.
    pub cost_micro_usd: Option<u64>,
    /// The model that answered, when it was not the one asked for.
    pub served_by: Option<String>,
    /// The assistant message the reply was stored as.
    pub message: Option<MessageId>,
    /// Set when the call failed.
    pub error: Option<CallError>,
}

/// A tool call that is about to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolIntent {
    /// The call id the model issued.
    pub call_id: String,
    /// The tool's name.
    pub tool: String,
    /// A hash of the input, made by the caller after redaction.
    pub input_hash: String,
    /// What running the tool can change. Decides what an interruption means.
    pub effect: Effect,
}

/// What a tool call returned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolResult {
    /// The tool reported an error.
    pub is_error: bool,
    /// A hash of the output, when the caller made one.
    pub output_hash: Option<String>,
    /// How long the tool ran, when the caller timed it.
    pub duration_ms: Option<u64>,
}

/// How and when a journaled tool call ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallEnd {
    /// How it ended.
    pub outcome: ToolOutcome,
    /// A hash of the output, when the caller made one.
    pub output_hash: Option<String>,
    /// How long the tool ran, when the caller timed it.
    pub duration_ms: Option<u64>,
    /// When the outcome was recorded, in milliseconds since the Unix epoch.
    pub ended_ms: u64,
}

/// One tool call, as journaled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    /// The run that made the call.
    pub run: RunId,
    /// The take it belongs to.
    pub take: TakeId,
    /// The call id the model issued.
    pub call_id: String,
    /// The order the run recorded its intents in, from 1.
    pub seq: u64,
    /// The tool's name.
    pub tool: String,
    /// The input hash the caller supplied.
    pub input_hash: String,
    /// What running the tool can change.
    pub effect: Effect,
    /// When the intent was recorded, in milliseconds since the Unix epoch.
    pub intent_ms: u64,
    /// `None` while the call has an intent and no result.
    pub end: Option<ToolCallEnd>,
}

/// What [`Store::recover`] found and marked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    /// Model calls that were `sent` by a process that is gone. They are `lost` now.
    pub lost_calls: Vec<ModelCallRecord>,
    /// Runs that were `running` in a process that is gone. They are `interrupted` now.
    pub interrupted_runs: Vec<RunRecord>,
    /// Tool calls of those runs that have an intent and no result. They are left open: resolve
    /// one with [`Store::resolve_tool_call`] only if you come to know how it ended.
    pub open_tool_calls: Vec<ToolCallRecord>,
    /// Spend claims of a process that is gone, for requests journaled nowhere else. They are
    /// settled at an unknown cost now, so their takes' spend is unknown.
    pub unsettled_claims: u64,
}

impl Recovery {
    /// Nothing was left behind.
    pub fn is_clean(&self) -> bool {
        self.lost_calls.is_empty()
            && self.interrupted_runs.is_empty()
            && self.open_tool_calls.is_empty()
            && self.unsettled_claims == 0
    }
}

// -------------------------------------------------------------------------------------------
// Text forms
// -------------------------------------------------------------------------------------------

/// `Effect` as the snake_case name serde gives it (`read_only`, ...).
fn effect_text(effect: Effect) -> Result<String> {
    match serde_json::to_value(effect) {
        Ok(serde_json::Value::String(name)) => Ok(name),
        _ => Err(StoreError::Corrupt(
            "an effect class has no text form".into(),
        )),
    }
}

fn parse_effect(text: &str) -> Result<Effect> {
    serde_json::from_value(serde_json::Value::String(text.to_string()))
        .map_err(|_| corrupt("effect class", text))
}

fn stop_text(stop: &StopReason) -> Result<String> {
    serde_json::to_string(stop).map_err(|error| {
        StoreError::Corrupt(format!("a stop reason could not be written: {error}"))
    })
}

fn parse_stop(text: Option<String>) -> Result<Option<StopReason>> {
    text.map(|text| serde_json::from_str(&text).map_err(|_| corrupt("stop reason", &text)))
        .transpose()
}

fn parse_run_id(text: &str) -> Result<RunId> {
    RunId::parse(text).map_err(|_| corrupt("run id", text))
}

// -------------------------------------------------------------------------------------------
// Rows
// -------------------------------------------------------------------------------------------

const RUN_COLUMNS: &str =
    "id, take_id, seq, owner, state, stop, error_code, error_message, started_ms, ended_ms";

struct RunRow {
    id: String,
    take: String,
    seq: u64,
    owner: String,
    state: String,
    stop: Option<String>,
    error_code: Option<String>,
    error_message: Option<String>,
    started_ms: u64,
    ended_ms: Option<u64>,
}

fn read_run_row(row: &Row<'_>) -> rusqlite::Result<RunRow> {
    Ok(RunRow {
        id: row.get(0)?,
        take: row.get(1)?,
        seq: row.get(2)?,
        owner: row.get(3)?,
        state: row.get(4)?,
        stop: row.get(5)?,
        error_code: row.get(6)?,
        error_message: row.get(7)?,
        started_ms: row.get(8)?,
        ended_ms: row.get(9)?,
    })
}

impl RunRow {
    fn into_record(self) -> Result<RunRecord> {
        Ok(RunRecord {
            id: parse_run_id(&self.id)?,
            take: parse_take_id(&self.take)?,
            seq: self.seq,
            owner: self.owner,
            state: RunState::parse(&self.state).ok_or_else(|| corrupt("run state", &self.state))?,
            stop: parse_stop(self.stop)?,
            error_code: self.error_code,
            error_message: self.error_message,
            started_ms: self.started_ms,
            ended_ms: self.ended_ms,
        })
    }
}

fn query_runs(conn: &Connection, sql: &str, params: impl Params) -> Result<Vec<RunRecord>> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement
        .query_map(params, read_run_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(RunRow::into_record).collect()
}

fn require_run(conn: &Connection, run: &RunId) -> Result<RunRecord> {
    query_runs(
        conn,
        &format!("SELECT {RUN_COLUMNS} FROM runs WHERE id = ?1"),
        [run.as_str()],
    )?
    .into_iter()
    .next()
    .ok_or_else(|| StoreError::NoSuchRun(run.to_string()))
}

/// The run, which must still be running.
fn require_running(conn: &Connection, run: &RunId) -> Result<RunRecord> {
    let record = require_run(conn, run)?;
    if record.state != RunState::Running {
        return Err(StoreError::RunNotRunning {
            run: run.to_string(),
            state: record.state.to_string(),
        });
    }
    Ok(record)
}

const CALL_COLUMNS: &str = "id, run_id, take_id, step, owner, channel, model, request_hash, \
     state, sent_ms, ended_ms, served_by, stop, input_tokens, output_tokens, cache_read_tokens, \
     cache_write_tokens, reasoning_tokens, cost_micro_usd, message_id, error_code, \
     error_message, retryable";

struct CallRow {
    id: i64,
    run: String,
    take: String,
    step: u64,
    owner: String,
    channel: String,
    model: String,
    request_hash: String,
    state: String,
    sent_ms: u64,
    ended_ms: Option<u64>,
    served_by: Option<String>,
    stop: Option<String>,
    usage: Usage,
    cost_micro_usd: Option<u64>,
    message: Option<String>,
    error_code: Option<String>,
    error_message: Option<String>,
    retryable: Option<bool>,
}

fn read_call_row(row: &Row<'_>) -> rusqlite::Result<CallRow> {
    Ok(CallRow {
        id: row.get(0)?,
        run: row.get(1)?,
        take: row.get(2)?,
        step: row.get(3)?,
        owner: row.get(4)?,
        channel: row.get(5)?,
        model: row.get(6)?,
        request_hash: row.get(7)?,
        state: row.get(8)?,
        sent_ms: row.get(9)?,
        ended_ms: row.get(10)?,
        served_by: row.get(11)?,
        stop: row.get(12)?,
        usage: Usage {
            input: row.get(13)?,
            output: row.get(14)?,
            cache_read: row.get(15)?,
            cache_write: row.get(16)?,
            reasoning: row.get(17)?,
            // Not stored: the call's cost already holds what its searches cost.
            web_searches: None,
        },
        cost_micro_usd: row.get(18)?,
        message: row.get(19)?,
        error_code: row.get(20)?,
        error_message: row.get(21)?,
        retryable: row.get(22)?,
    })
}

impl CallRow {
    fn into_record(self) -> Result<ModelCallRecord> {
        let state = ModelCallState::parse(&self.state)
            .ok_or_else(|| corrupt("model call state", &self.state))?;
        Ok(ModelCallRecord {
            id: ModelCallId(self.id),
            run: parse_run_id(&self.run)?,
            take: parse_take_id(&self.take)?,
            step: self.step,
            owner: self.owner,
            channel: Channel::parse(&self.channel)
                .ok_or_else(|| corrupt("channel", &self.channel))?,
            model: ModelRef::parse(&self.model).map_err(|_| corrupt("model", &self.model))?,
            request_hash: self.request_hash,
            state,
            sent_ms: self.sent_ms,
            ended_ms: self.ended_ms,
            // Only a completed call has usage at all; its unreported counts stay `None` inside.
            usage: (state == ModelCallState::Completed).then_some(self.usage),
            stop: parse_stop(self.stop)?,
            cost_micro_usd: self.cost_micro_usd,
            served_by: self.served_by,
            message: self.message.as_deref().map(parse_message_id).transpose()?,
            error: match (self.error_code, self.error_message) {
                (Some(code), message) => Some(CallError {
                    code,
                    message: message.unwrap_or_default(),
                    retryable: self.retryable.unwrap_or(false),
                }),
                (None, _) => None,
            },
        })
    }
}

fn query_calls(conn: &Connection, sql: &str, params: impl Params) -> Result<Vec<ModelCallRecord>> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement
        .query_map(params, read_call_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(CallRow::into_record).collect()
}

fn require_call(conn: &Connection, call: ModelCallId) -> Result<ModelCallRecord> {
    query_calls(
        conn,
        &format!("SELECT {CALL_COLUMNS} FROM model_calls WHERE id = ?1"),
        [call.0],
    )?
    .into_iter()
    .next()
    .ok_or_else(|| StoreError::NoSuchCall(format!("model call {call}")))
}

/// The call, which must still be `sent`.
fn require_sent(conn: &Connection, call: ModelCallId) -> Result<ModelCallRecord> {
    let record = require_call(conn, call)?;
    if record.state != ModelCallState::Sent {
        return Err(StoreError::CallNotOpen {
            call: format!("model call {call}"),
            state: record.state.to_string(),
        });
    }
    Ok(record)
}

const TOOL_COLUMNS: &str = "run_id, take_id, call_id, seq, tool, input_hash, effect, intent_ms, \
     outcome, output_hash, duration_ms, ended_ms";

struct ToolRow {
    run: String,
    take: String,
    call_id: String,
    seq: u64,
    tool: String,
    input_hash: String,
    effect: String,
    intent_ms: u64,
    outcome: Option<String>,
    output_hash: Option<String>,
    duration_ms: Option<u64>,
    ended_ms: Option<u64>,
}

fn read_tool_row(row: &Row<'_>) -> rusqlite::Result<ToolRow> {
    Ok(ToolRow {
        run: row.get(0)?,
        take: row.get(1)?,
        call_id: row.get(2)?,
        seq: row.get(3)?,
        tool: row.get(4)?,
        input_hash: row.get(5)?,
        effect: row.get(6)?,
        intent_ms: row.get(7)?,
        outcome: row.get(8)?,
        output_hash: row.get(9)?,
        duration_ms: row.get(10)?,
        ended_ms: row.get(11)?,
    })
}

impl ToolRow {
    fn into_record(self) -> Result<ToolCallRecord> {
        let end = match (self.outcome, self.ended_ms) {
            (Some(outcome), Some(ended_ms)) => Some(ToolCallEnd {
                outcome: ToolOutcome::parse(&outcome)
                    .ok_or_else(|| corrupt("tool outcome", &outcome))?,
                output_hash: self.output_hash,
                duration_ms: self.duration_ms,
                ended_ms,
            }),
            _ => None,
        };
        Ok(ToolCallRecord {
            run: parse_run_id(&self.run)?,
            take: parse_take_id(&self.take)?,
            call_id: self.call_id,
            seq: self.seq,
            tool: self.tool,
            input_hash: self.input_hash,
            effect: parse_effect(&self.effect)?,
            intent_ms: self.intent_ms,
            end,
        })
    }
}

fn query_tools(conn: &Connection, sql: &str, params: impl Params) -> Result<Vec<ToolCallRecord>> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement
        .query_map(params, read_tool_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(ToolRow::into_record).collect()
}

/// Turn every `sent` call matched by `filter` into `lost`, count each against its take's totals
/// as a request of unknown cost, and return them as they now are.
fn lose_sent_calls(
    tx: &Transaction<'_>,
    filter: &str,
    value: &str,
    now_ms: u64,
) -> Result<Vec<ModelCallRecord>> {
    let sent = query_calls(
        tx,
        &format!(
            "SELECT {CALL_COLUMNS} FROM model_calls WHERE state = 'sent' AND {filter} = ?1 \
             ORDER BY id"
        ),
        [value],
    )?;
    let mut lost = Vec::with_capacity(sent.len());
    for mut call in sent {
        tx.execute(
            "UPDATE model_calls SET state = 'lost', ended_ms = ?2 WHERE id = ?1 AND state = 'sent'",
            params![call.id.0, now_ms],
        )?;
        add_to_totals(tx, call.take.as_str(), &Usage::default(), None, true)?;
        call.state = ModelCallState::Lost;
        call.ended_ms = Some(now_ms);
        lost.push(call);
    }
    Ok(lost)
}

fn end_tool_call(
    tx: &Transaction<'_>,
    run: &RunId,
    call_id: &str,
    outcome: ToolOutcome,
    output_hash: Option<&str>,
    duration_ms: Option<u64>,
    now_ms: u64,
) -> Result<()> {
    let changed = tx.execute(
        "UPDATE tool_calls SET outcome = ?3, output_hash = ?4, duration_ms = ?5, ended_ms = ?6 \
         WHERE run_id = ?1 AND call_id = ?2 AND outcome IS NULL",
        params![
            run.as_str(),
            call_id,
            outcome.as_str(),
            output_hash,
            duration_ms,
            now_ms
        ],
    )?;
    if changed == 1 {
        return Ok(());
    }
    let existing: Option<Option<String>> = tx
        .query_row(
            "SELECT outcome FROM tool_calls WHERE run_id = ?1 AND call_id = ?2",
            params![run.as_str(), call_id],
            |row| row.get(0),
        )
        .optional()?;
    let name = format!("tool call `{call_id}` of run `{run}`");
    match existing {
        None => Err(StoreError::NoSuchCall(name)),
        Some(outcome) => Err(StoreError::CallNotOpen {
            call: name,
            state: outcome.unwrap_or_else(|| "open".to_string()),
        }),
    }
}

// -------------------------------------------------------------------------------------------
// Store methods
// -------------------------------------------------------------------------------------------

impl Store {
    /// Journal the start of a run and mark the take `running`.
    ///
    /// A take has one running run at a time. If it already has one this fails with
    /// [`StoreError::TakeBusy`], whichever process started the other; that is what stops two
    /// processes from driving the same take. If the other run's process is dead, call
    /// [`Store::recover`] first.
    pub fn start_run(&self, take: &TakeId, run: &RunId) -> Result<RunRecord> {
        let now = self.now_ms();
        self.write(|tx| {
            require_take_exists(tx, take)?;
            let exists = tx
                .query_row("SELECT 1 FROM runs WHERE id = ?1", [run.as_str()], |_| {
                    Ok(())
                })
                .optional()?
                .is_some();
            if exists {
                return Err(StoreError::RunExists(run.to_string()));
            }
            let running: Option<String> = tx
                .query_row(
                    "SELECT id FROM runs WHERE take_id = ?1 AND state = 'running' LIMIT 1",
                    [take.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(other) = running {
                return Err(StoreError::TakeBusy {
                    take: take.to_string(),
                    run: other,
                });
            }
            tx.execute(
                "INSERT INTO runs (id, take_id, seq, owner, state, started_ms) \
                 SELECT ?1, ?2, COALESCE(MAX(seq), 0) + 1, ?3, 'running', ?4 \
                 FROM runs WHERE take_id = ?2",
                params![run.as_str(), take.as_str(), self.owner(), now],
            )?;
            touch_state(tx, take.as_str(), TakeState::Running, now)?;
            require_run(tx, run)
        })
    }

    /// Journal the end of a run and set the take to `idle` (finished) or `error` (failed).
    ///
    /// A run that has ended cannot have a request in flight, so any model call of it that is
    /// still `sent` is marked `lost` here and counted as a request of unknown cost. Tool calls
    /// without a result stay open and keep showing up in [`Store::open_tool_calls`].
    pub fn end_run(&self, run: &RunId, outcome: &RunOutcome) -> Result<RunRecord> {
        let now = self.now_ms();
        self.write(|tx| {
            let record = require_running(tx, run)?;
            lose_sent_calls(tx, "run_id", run.as_str(), now)?;
            let take_state = match outcome {
                RunOutcome::Finished { stop } => {
                    tx.execute(
                        "UPDATE runs SET state = 'finished', stop = ?2, ended_ms = ?3 \
                         WHERE id = ?1",
                        params![run.as_str(), stop_text(stop)?, now],
                    )?;
                    TakeState::Idle
                }
                RunOutcome::Failed { code, message } => {
                    tx.execute(
                        "UPDATE runs SET state = 'failed', error_code = ?2, error_message = ?3, \
                           ended_ms = ?4 WHERE id = ?1",
                        params![run.as_str(), code, message, now],
                    )?;
                    TakeState::Error
                }
            };
            touch_state(tx, record.take.as_str(), take_state, now)?;
            require_run(tx, run)
        })
    }

    /// One run by id.
    pub fn run(&self, run: &RunId) -> Result<RunRecord> {
        self.read(|conn| require_run(conn, run))
    }

    /// Every run of a take, oldest first.
    pub fn runs(&self, take: &TakeId) -> Result<Vec<RunRecord>> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            query_runs(
                conn,
                &format!("SELECT {RUN_COLUMNS} FROM runs WHERE take_id = ?1 ORDER BY seq"),
                [take.as_str()],
            )
        })
    }

    /// Journal a model request as `sent`. **Call this before the request leaves**, and send the
    /// request only after it returns: once this has returned, the row is on disk.
    ///
    /// The run must be running. A model that is not `connection/model` with both parts present
    /// fails with [`StoreError::BadCall`]: the row could not be read back, and one unreadable
    /// row would hide every call of the take.
    pub fn model_call_sent(&self, run: &RunId, start: &ModelCallStart) -> Result<ModelCallId> {
        if !is_model_ref(&start.model) {
            return Err(StoreError::BadCall(format!(
                "the model `{}` is not written `connection/model`",
                shown(&start.model.to_string())
            )));
        }
        let now = self.now_ms();
        self.write(|tx| {
            let record = require_running(tx, run)?;
            let id: i64 = tx.query_row(
                "INSERT INTO model_calls (run_id, take_id, step, owner, channel, model, \
                   request_hash, state, sent_ms) \
                 SELECT ?1, ?2, COALESCE(MAX(step), 0) + 1, ?3, ?4, ?5, ?6, 'sent', ?7 \
                 FROM model_calls WHERE run_id = ?1 \
                 RETURNING id",
                params![
                    run.as_str(),
                    record.take.as_str(),
                    self.owner(),
                    start.channel.as_str(),
                    start.model.to_string(),
                    start.request_hash,
                    now
                ],
                |row| row.get(0),
            )?;
            Ok(ModelCallId(id))
        })
    }

    /// Journal that a `sent` request came back whole, and add its usage and cost to the take's
    /// totals. With `reply`, the assistant message is appended to the take in the same
    /// transaction, so a crash cannot leave a stored reply next to a call that still looks open.
    ///
    /// Fails with [`StoreError::CallNotOpen`] if the call already has an outcome, including when
    /// recovery has marked it `lost`.
    pub fn model_call_completed(
        &self,
        call: ModelCallId,
        done: &ModelCallDone,
        reply: Option<&Message>,
    ) -> Result<Option<StoredMessage>> {
        let now = self.now_ms();
        self.write(|tx| {
            let record = require_sent(tx, call)?;
            let stored = reply
                .map(|message| {
                    append_in(tx, record.take.as_str(), message, &IndexText::Default, now)
                })
                .transpose()?;
            tx.execute(
                "UPDATE model_calls SET state = 'completed', ended_ms = ?2, served_by = ?3, \
                   stop = ?4, input_tokens = ?5, output_tokens = ?6, cache_read_tokens = ?7, \
                   cache_write_tokens = ?8, reasoning_tokens = ?9, cost_micro_usd = ?10, \
                   message_id = ?11 \
                 WHERE id = ?1",
                params![
                    call.0,
                    now,
                    done.served_by,
                    stop_text(&done.stop)?,
                    done.usage.input,
                    done.usage.output,
                    done.usage.cache_read,
                    done.usage.cache_write,
                    done.usage.reasoning,
                    done.cost_micro_usd,
                    stored.as_ref().map(|stored| stored.message.id.as_str()),
                ],
            )?;
            add_to_totals(
                tx,
                record.take.as_str(),
                &done.usage,
                done.cost_micro_usd,
                done.cost_micro_usd.is_none(),
            )?;
            Ok(stored)
        })
    }

    /// Journal that a `sent` request failed where the loop could see it. A known cost is added
    /// to the take's totals; an unknown one makes the take's total cost unknown.
    pub fn model_call_failed(&self, call: ModelCallId, failure: &ModelCallFailure) -> Result<()> {
        let now = self.now_ms();
        self.write(|tx| {
            let record = require_sent(tx, call)?;
            tx.execute(
                "UPDATE model_calls SET state = 'failed', ended_ms = ?2, error_code = ?3, \
                   error_message = ?4, retryable = ?5, cost_micro_usd = ?6 \
                 WHERE id = ?1",
                params![
                    call.0,
                    now,
                    failure.code,
                    failure.message,
                    failure.retryable,
                    failure.cost_micro_usd
                ],
            )?;
            add_to_totals(
                tx,
                record.take.as_str(),
                &Usage::default(),
                failure.cost_micro_usd,
                failure.cost_micro_usd.is_none(),
            )
        })
    }

    /// One model call by id.
    pub fn model_call(&self, call: ModelCallId) -> Result<ModelCallRecord> {
        self.read(|conn| require_call(conn, call))
    }

    /// Every model call of a take, oldest first.
    pub fn model_calls(&self, take: &TakeId) -> Result<Vec<ModelCallRecord>> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            query_calls(
                conn,
                &format!("SELECT {CALL_COLUMNS} FROM model_calls WHERE take_id = ?1 ORDER BY id"),
                [take.as_str()],
            )
        })
    }

    /// The model calls of a take that carried this request hash, oldest first. Lets a resumed
    /// run find the reply to a request it has already made instead of asking again.
    pub fn model_calls_with_hash(
        &self,
        take: &TakeId,
        request_hash: &str,
    ) -> Result<Vec<ModelCallRecord>> {
        self.read(|conn| {
            query_calls(
                conn,
                &format!(
                    "SELECT {CALL_COLUMNS} FROM model_calls \
                     WHERE take_id = ?1 AND request_hash = ?2 ORDER BY id"
                ),
                params![take.as_str(), request_hash],
            )
        })
    }

    /// Journal a tool call's intent. **Call this before the tool runs.** The run must be running,
    /// and a call id can be recorded once per run ([`StoreError::DuplicateToolCall`]).
    pub fn tool_intent(&self, run: &RunId, intent: &ToolIntent) -> Result<ToolCallRecord> {
        let now = self.now_ms();
        let effect = effect_text(intent.effect)?;
        self.write(|tx| {
            let record = require_running(tx, run)?;
            let exists = tx
                .query_row(
                    "SELECT 1 FROM tool_calls WHERE run_id = ?1 AND call_id = ?2",
                    params![run.as_str(), intent.call_id],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            if exists {
                return Err(StoreError::DuplicateToolCall {
                    run: run.to_string(),
                    call_id: intent.call_id.clone(),
                });
            }
            let seq: u64 = tx.query_row(
                "INSERT INTO tool_calls (run_id, call_id, take_id, seq, tool, input_hash, \
                   effect, intent_ms) \
                 SELECT ?1, ?2, ?3, COALESCE(MAX(seq), 0) + 1, ?4, ?5, ?6, ?7 \
                 FROM tool_calls WHERE run_id = ?1 \
                 RETURNING seq",
                params![
                    run.as_str(),
                    intent.call_id,
                    record.take.as_str(),
                    intent.tool,
                    intent.input_hash,
                    effect,
                    now
                ],
                |row| row.get(0),
            )?;
            Ok(ToolCallRecord {
                run: run.clone(),
                take: record.take,
                call_id: intent.call_id.clone(),
                seq,
                tool: intent.tool.clone(),
                input_hash: intent.input_hash.clone(),
                effect: intent.effect,
                intent_ms: now,
                end: None,
            })
        })
    }

    /// Journal what a tool call returned. Fails with [`StoreError::CallNotOpen`] if the call
    /// already has a result or a resolution.
    pub fn tool_result(&self, run: &RunId, call_id: &str, result: &ToolResult) -> Result<()> {
        let now = self.now_ms();
        let outcome = if result.is_error {
            ToolOutcome::Error
        } else {
            ToolOutcome::Ok
        };
        self.write(|tx| {
            end_tool_call(
                tx,
                run,
                call_id,
                outcome,
                result.output_hash.as_deref(),
                result.duration_ms,
                now,
            )
        })
    }

    /// Close a tool call that was interrupted before it had a result, saying what was decided.
    pub fn resolve_tool_call(
        &self,
        run: &RunId,
        call_id: &str,
        resolution: Resolution,
    ) -> Result<()> {
        let now = self.now_ms();
        self.write(|tx| end_tool_call(tx, run, call_id, resolution.outcome(), None, None, now))
    }

    /// Every tool call of a run, in the order the intents were recorded.
    pub fn tool_calls(&self, run: &RunId) -> Result<Vec<ToolCallRecord>> {
        self.read(|conn| {
            require_run(conn, run)?;
            query_tools(
                conn,
                &format!("SELECT {TOOL_COLUMNS} FROM tool_calls WHERE run_id = ?1 ORDER BY seq"),
                [run.as_str()],
            )
        })
    }

    /// Tool calls that have an intent and no result: of one take, or with `None` of every take.
    /// Oldest first.
    ///
    /// This includes calls that are running right now in a live process. To see only what dead
    /// processes left, use [`Store::recover`]; to tell the two apart yourself, look at the
    /// state of each call's run.
    pub fn open_tool_calls(&self, take: Option<&TakeId>) -> Result<Vec<ToolCallRecord>> {
        self.read(|conn| match take {
            Some(take) => {
                require_take_exists(conn, take)?;
                query_tools(
                    conn,
                    &format!(
                        "SELECT {TOOL_COLUMNS} FROM tool_calls \
                         WHERE take_id = ?1 AND outcome IS NULL ORDER BY intent_ms, run_id, seq"
                    ),
                    [take.as_str()],
                )
            }
            None => query_tools(
                conn,
                &format!(
                    "SELECT {TOOL_COLUMNS} FROM tool_calls \
                     WHERE outcome IS NULL ORDER BY intent_ms, run_id, seq"
                ),
                (),
            ),
        })
    }

    /// Find what crashed processes left behind, mark it, and report it.
    ///
    /// For every open store that started work and is no longer alive:
    ///
    /// - its `sent` model calls become `lost`, and each counts against its take's totals as a
    ///   request of unknown cost;
    /// - its `running` runs become `interrupted`, and their takes are set to `error` (unless
    ///   another run of the take is running);
    /// - the tool calls of those runs that have an intent and no result are reported, and left
    ///   open for the caller to resolve;
    /// - its open spend claims end: a journaled request's claim is released, as its call is
    ///   counted as lost, and any other is settled at an unknown cost.
    ///
    /// Work belonging to a store that is still open, in this process or another, is not touched.
    /// Calling this again reports nothing new. It is cheap when there is nothing to do, so call
    /// it at startup and before resuming a take.
    pub fn recover(&self) -> Result<Recovery> {
        let owners: Vec<String> = self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT owner FROM runs WHERE state = 'running' \
                 UNION SELECT owner FROM model_calls WHERE state = 'sent' \
                 UNION SELECT owner FROM spend_claims WHERE state = 'open'",
            )?;
            let owners = statement
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            Ok(owners)
        })?;
        // The liveness check touches lock files, so it is done outside any transaction. An owner
        // name is never reused, so an owner found dead here cannot come back before the write.
        let dead: Vec<String> = owners
            .into_iter()
            .filter(|owner| !self.owner_is_alive(owner))
            .collect();
        if dead.is_empty() {
            return Ok(Recovery::default());
        }

        let now = self.now_ms();
        self.write(|tx| {
            let mut recovery = Recovery::default();
            for owner in &dead {
                recovery
                    .lost_calls
                    .extend(lose_sent_calls(tx, "owner", owner, now)?);
                recovery.unsettled_claims = recovery
                    .unsettled_claims
                    .saturating_add(crate::claims::recover_claims(tx, owner, now)?);

                let runs = query_runs(
                    tx,
                    &format!(
                        "SELECT {RUN_COLUMNS} FROM runs WHERE state = 'running' AND owner = ?1 \
                         ORDER BY started_ms, id"
                    ),
                    [owner],
                )?;
                for mut run in runs {
                    tx.execute(
                        "UPDATE runs SET state = 'interrupted', ended_ms = ?2 \
                         WHERE id = ?1 AND state = 'running'",
                        params![run.id.as_str(), now],
                    )?;
                    run.state = RunState::Interrupted;
                    run.ended_ms = Some(now);
                    recovery.open_tool_calls.extend(query_tools(
                        tx,
                        &format!(
                            "SELECT {TOOL_COLUMNS} FROM tool_calls \
                             WHERE run_id = ?1 AND outcome IS NULL ORDER BY seq"
                        ),
                        [run.id.as_str()],
                    )?);
                    let still_running = tx
                        .query_row(
                            "SELECT 1 FROM runs WHERE take_id = ?1 AND state = 'running' LIMIT 1",
                            [run.take.as_str()],
                            |_| Ok(()),
                        )
                        .optional()?
                        .is_some();
                    if !still_running {
                        touch_state(tx, run.take.as_str(), TakeState::Error, now)?;
                    }
                    recovery.interrupted_runs.push(run);
                }
            }
            Ok(recovery)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_use_the_core_wire_names() {
        for effect in [
            Effect::ReadOnly,
            Effect::IdempotentEffect,
            Effect::NonIdempotentEffect,
        ] {
            let text = effect_text(effect).unwrap();
            assert_eq!(parse_effect(&text).unwrap(), effect);
        }
        assert_eq!(effect_text(Effect::ReadOnly).unwrap(), "read_only");
        assert!(parse_effect("sometimes").is_err());
    }

    #[test]
    fn stop_reasons_round_trip_as_json() {
        let stop = StopReason::Refusal {
            category: Some("cyber".into()),
            explanation: None,
        };
        let text = stop_text(&stop).unwrap();
        assert_eq!(parse_stop(Some(text)).unwrap(), Some(stop));
        assert_eq!(parse_stop(None).unwrap(), None);
        assert!(parse_stop(Some("not json".into())).is_err());
    }

    #[test]
    fn a_failure_costs_nothing_only_when_the_provider_did_no_work() {
        let limited = ModelCallFailure::from_error(&LlmError::RateLimited {
            connection: "a".into(),
            retry_after_ms: None,
        });
        assert_eq!(limited.code, "rate_limited");
        assert!(limited.retryable);
        assert_eq!(limited.cost_micro_usd, Some(0));

        let cut_short = ModelCallFailure::from_error(&LlmError::Incomplete);
        assert_eq!(cut_short.code, "outcome_unknown");
        assert_eq!(cut_short.cost_micro_usd, None);
    }
}
