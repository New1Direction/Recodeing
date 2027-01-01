//! What the journal adds to a recording, and all of what came before there was one.

use super::Result;
use super::write::{CALL_OF_TURN, New, Writer};
use crate::event::{Kind, State};
use crate::label;
use recode_core::{Block, Message, MessageId, Role, RunId, StopReason};
use recode_store::{
    MessageMark, ModelCallRecord, ModelCallState, RunRecord, RunState, StoreError, ToolCallRecord,
    ToolOutcome,
};
use rusqlite::{OptionalExtension as _, params};
use std::collections::HashMap;

/// How many rows are asked for at once.
const AT_ONCE: u32 = 200;

fn us(ms: u64) -> u64 {
    ms.saturating_mul(1_000)
}

/// What a row of the journal says about something in a run.
enum Row {
    Message(MessageMark),
    Request(Box<ModelCallRecord>),
    Tool(ToolCallRecord),
}

impl Row {
    fn start(&self) -> u64 {
        us(match self {
            Self::Message(mark) => mark.created_ms,
            Self::Request(call) => call.sent_ms,
            Self::Tool(call) => call.intent_ms,
        })
    }
}

/// The request that the next calls of a run come from.
#[derive(Default)]
struct Asked {
    by: i64,
    /// Its reply, which is only read when one of its calls is not known yet.
    reply: Option<MessageId>,
    labels: Option<HashMap<String, String>>,
}

/// An event of a run that is in the index already.
struct Known {
    id: i64,
    start: u64,
    until: Option<u64>,
    state: State,
}

impl Known {
    /// Whether the journal can still say how it ended.
    fn is_uncertain(&self) -> bool {
        matches!(self.state, State::Open | State::Unknown)
    }
}

impl Writer<'_> {
    /// The run with this id, when the journal has it. A recording can come from somewhere else.
    fn run(&self, run: &str) -> Result<Option<RunRecord>> {
        let Ok(run) = RunId::parse(run) else {
            return Ok(None);
        };
        match self.journal.run(&run) {
            Ok(record) => Ok((record.take == *self.take).then_some(record)),
            Err(StoreError::NoSuchRun(_)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Put in the runs before `run`, which is recorded, that were not.
    pub fn before_recorded(&mut self, run: &str) -> Result<()> {
        self.settle(false)?;
        let Some(record) = self.run(run)? else {
            return Ok(());
        };
        while self.live.progress.run + 1 < record.seq {
            let next = self
                .journal
                .runs_after(self.take, self.live.progress.run, 1)?;
            match next.into_iter().next() {
                Some(next) if next.seq < record.seq => self.unrecorded(&next)?,
                _ => break,
            }
        }
        self.messages_before(us(record.started_ms))?;
        let progress = &mut self.live.progress;
        progress.run = progress.run.max(record.seq);
        progress.was_recorded = true;
        Ok(())
    }

    /// Put in what the journal has beyond the recording. `is_recorded` is whether a process records at this moment.
    pub fn ask_journal(&mut self, is_recorded: bool) -> Result<()> {
        self.settle(true)?;
        // What is stored from now on belongs to a run that is not known yet.
        let now = us(self.journal.now_ms());
        loop {
            let after = self.live.progress.run;
            let next = self.journal.runs_after(self.take, after, AT_ONCE)?;
            if next.is_empty() {
                break;
            }
            for run in next {
                // Its first line is on the way, or its words are. Without those it would never have a title.
                let is_running = run.state == RunState::Running;
                if is_running && (is_recorded || !self.is_under_way(&run)?) {
                    return Ok(());
                }
                self.unrecorded(&run)?;
            }
        }
        // Messages without a run are the history that a fork began with.
        if self.live.progress.run == 0 {
            self.messages_before(now)?;
        }
        Ok(())
    }

    /// Whether the journal has more of a run than its beginning. The first message comes a moment later.
    fn is_under_way(&self, run: &RunRecord) -> Result<bool> {
        let after = self.live.progress.message;
        let marks = self.journal.marks_after(self.take, after, AT_ONCE)?;
        let has_words = marks.iter().any(|mark| mark.created_ms >= run.started_ms);
        Ok(has_words
            || !self.journal.model_calls_of(&run.id)?.is_empty()
            || !self.journal.tool_calls(&run.id)?.is_empty())
    }

    /// Messages that no run has, stored before `until`.
    fn messages_before(&mut self, until: u64) -> Result<()> {
        loop {
            let after = self.live.progress.message;
            let marks = self.journal.marks_after(self.take, after, AT_ONCE)?;
            let count = marks.len();
            for mark in marks {
                if us(mark.created_ms) >= until {
                    return Ok(());
                }
                self.live.progress.message = mark.seq;
                // A recording has the messages of its runs.
                if !self.live.progress.was_recorded {
                    self.message(&mark, None, None)?;
                }
            }
            if count < AT_ONCE as usize {
                return Ok(());
            }
        }
    }

    /// Put in a message, when it is one to be seen. The one that begins a turn has no `parent`.
    fn message(
        &mut self,
        mark: &MessageMark,
        turn: Option<i64>,
        parent: Option<i64>,
    ) -> Result<Option<i64>> {
        let kind = match &*mark.kind {
            "normal" if !mark.is_user => return Ok(None),
            "normal" | "punch_in" | "line_up" | "helper_report" => Kind::Message,
            "bounce_summary" => Kind::Cut,
            _ => return Ok(None),
        };
        let label = label::of_text(&words(&self.stored(&mark.id)?));
        let mut new = New {
            turn,
            parent,
            name: &mark.kind,
            label: &label,
            of: Some(mark.id.as_str()),
            ..New::at(kind, us(mark.created_ms))
        };
        if mark.kind == "helper_report" {
            new.lane = Kind::Helper.lane();
        }
        self.add(new, Some(new.start), State::Done).map(Some)
    }

    /// Whether the agent said the saved message `id`.
    pub fn is_of_the_agent(&self, id: &str) -> Result<bool> {
        let Ok(id) = MessageId::parse(id) else {
            return Ok(false);
        };
        let message = self.stored(&id)?;
        Ok(message.is_some_and(|message| message.role == Role::Assistant))
    }

    fn stored(&self, id: &MessageId) -> Result<Option<Message>> {
        match self.journal.message(self.take, id) {
            Ok(stored) => Ok(Some(stored.message)),
            Err(StoreError::NoSuchMessage { .. }) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Put in a run that nobody recorded.
    fn unrecorded(&mut self, run: &RunRecord) -> Result<()> {
        self.settle(false)?;
        self.messages_before(us(run.started_ms))?;
        let after = self.live.progress.message;
        let first = self.journal.marks_after(self.take, after, 1)?;
        let ends = run.ended_ms.unwrap_or(u64::MAX);
        let mut parent = None;
        let mut words = String::new();
        if let Some(mark) = first.first()
            && mark.created_ms <= ends
        {
            let message = self.message(mark, Some(self.next_id() + 1), None)?;
            if let Some(message) = message {
                self.live.progress.message = mark.seq;
                let label = "SELECT label FROM events WHERE id = ?1";
                words = self.db.query_row(label, [message], |row| row.get(0))?;
                parent = Some(message);
            }
        }
        let new = New {
            turn: Some(self.next_id()),
            parent,
            label: &words,
            of: Some(run.id.as_str()),
            ..New::at(Kind::Turn, us(run.started_ms))
        };
        let turn = self.add(new, None, State::Open)?;
        self.note_turn(turn, us(run.started_ms), run.id.as_str(), false)?;
        let progress = &mut self.live.progress;
        (progress.run, progress.was_recorded) = (run.seq, false);
        self.settle_run(turn, run, false)
    }

    /// Ask the journal how a recorded turn ended that has just done so.
    pub fn settle_recorded(&mut self, turn: i64) -> Result<()> {
        let run: String = self
            .db
            .prepare_cached("SELECT run FROM turns WHERE event = ?1")?
            .query_row([turn], |row| row.get(0))?;
        if let Some(run) = self.run(&run)?
            && run.state != RunState::Running
        {
            self.settle_run(turn, &run, true)?;
        }
        Ok(())
    }

    /// Ask the journal about every turn that it had not finished yet. `is_last` is whether nothing is known to follow.
    fn settle(&mut self, is_last: bool) -> Result<()> {
        let mut read = self
            .db
            .prepare_cached("SELECT event, run, is_recorded FROM turns WHERE is_settled = 0")?;
        let open = read.query_map((), |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        let open: Vec<(i64, String, bool)> = open.collect::<rusqlite::Result<_>>()?;
        for (turn, run, is_recorded) in open {
            match self.run(&run)? {
                Some(run) => self.settle_run(turn, &run, is_recorded)?,
                None if !is_last => self.is_settled(turn)?,
                None => {}
            }
        }
        Ok(())
    }

    fn is_settled(&self, turn: i64) -> Result<()> {
        self.db
            .prepare_cached("UPDATE turns SET is_settled = 1 WHERE event = ?1")?
            .execute([turn])?;
        Ok(())
    }

    /// Bring a turn's events into line with what the journal has of its run.
    fn settle_run(&mut self, turn: i64, run: &RunRecord, is_recorded: bool) -> Result<()> {
        let requests = self.journal.model_calls_of(&run.id)?;
        let tools = self.journal.tool_calls(&run.id)?;
        let mut rows: Vec<Row> = requests
            .into_iter()
            .map(|call| Row::Request(Box::new(call)))
            .collect();
        rows.extend(tools.into_iter().map(Row::Tool));
        if !is_recorded {
            let ends = run.ended_ms.unwrap_or(u64::MAX);
            let marks = self.marks_until(ends)?;
            rows.extend(marks.into_iter().map(Row::Message));
        }
        rows.sort_by_key(Row::start);
        let mut asked = Asked {
            by: turn,
            ..Asked::default()
        };
        let mut last = us(run.started_ms);
        for row in rows {
            match row {
                Row::Message(mark) => {
                    self.message(&mark, Some(turn), Some(turn))?;
                }
                Row::Request(call) => {
                    asked = self.settle_request(turn, &call)?;
                    last = last.max(us(call.ended_ms.unwrap_or(call.sent_ms)));
                }
                Row::Tool(call) => {
                    self.settle_tool(turn, &mut asked, &call)?;
                    last = last.max(us(call
                        .end
                        .as_ref()
                        .map_or(call.intent_ms, |end| end.ended_ms)));
                }
            }
        }
        self.settle_turn(turn, run, last)
    }

    /// The messages after the last one that was looked at, stored until `ends`.
    fn marks_until(&mut self, ends: u64) -> Result<Vec<MessageMark>> {
        let mut found = Vec::new();
        loop {
            let after = self.live.progress.message;
            let marks = self.journal.marks_after(self.take, after, AT_ONCE)?;
            let is_all = marks.len() < AT_ONCE as usize;
            for mark in marks {
                if mark.created_ms > ends {
                    return Ok(found);
                }
                self.live.progress.message = mark.seq;
                found.push(mark);
            }
            if is_all {
                return Ok(found);
            }
        }
    }

    fn settle_turn(&mut self, turn: i64, run: &RunRecord, last: u64) -> Result<()> {
        let known = self.known("id = ?1", params![turn])?;
        let state = match run.state {
            RunState::Running => return Ok(()),
            RunState::Finished if run.stop == Some(StopReason::Cancelled) => State::Stopped,
            RunState::Finished => State::Done,
            RunState::Failed => State::Failed,
            RunState::Interrupted => State::Unknown,
        };
        if let Some(known) = known
            && known.is_uncertain()
        {
            // An interrupted run was marked when Recodeing was started again, which can be days later.
            let ended = run.ended_ms.filter(|_| state != State::Unknown).map(us);
            let at = ended.or(known.until).unwrap_or(last).max(known.start);
            self.change_end(turn, at, state)?;
        }
        self.reason(Some(turn), run.error_code.as_deref())?;
        // The next start can still find out how the calls of an interrupted run ended.
        if state != State::Unknown || run.seq < self.live.progress.run {
            self.is_settled(turn)?;
        }
        Ok(())
    }

    fn known(&self, which: &str, params: impl rusqlite::Params) -> Result<Option<Known>> {
        let sql = format!("SELECT id, start, until, state FROM events WHERE {which}");
        let mut read = self.db.prepare_cached(&sql)?;
        let known = read.query_row(params, |row| {
            Ok(Known {
                id: row.get(0)?,
                start: row.get(1)?,
                until: row.get(2)?,
                state: State::from_number(row.get(3)?).unwrap_or(State::Unknown),
            })
        });
        Ok(known.optional()?)
    }

    fn settle_request(&mut self, turn: i64, call: &ModelCallRecord) -> Result<Asked> {
        let known = self.known(
            "id = (SELECT event FROM requests JOIN events ON id = event \
                   WHERE event > ?1 AND step = ?2 AND turn = ?1 AND by = 0)",
            params![turn, call.step],
        )?;
        let state = match call.state {
            ModelCallState::Sent => State::Open,
            ModelCallState::Completed => State::Done,
            ModelCallState::Failed => {
                let code = call.error.as_ref().map_or("", |error| &error.code);
                super::lines::state_of_failed(code)
            }
            ModelCallState::Lost => State::Unknown,
        };
        // When a request was lost was only seen at the next start.
        let ended = call.ended_ms.filter(|_| state != State::Unknown).map(us);
        let asked = match known {
            Some(known) => {
                if known.is_uncertain()
                    && let Some(ended) = ended
                {
                    self.change_end(known.id, ended, state)?;
                } else if known.state != state && state != State::Open {
                    self.change_end(known.id, known.until.unwrap_or(known.start), state)?;
                }
                Asked {
                    by: known.id,
                    reply: call.message.clone(),
                    labels: None,
                }
            }
            None => {
                let model = call.model.to_string();
                let reply = match &call.message {
                    Some(message) => self.stored(message)?,
                    None => None,
                };
                let label = label::of_text(&words(&reply));
                let new = New {
                    turn: Some(turn),
                    parent: Some(turn),
                    name: &model,
                    label: &label,
                    ..New::at(Kind::Request, us(call.sent_ms))
                };
                let until = ended.or((state == State::Unknown).then_some(new.start));
                let event = self.add(new, until, state)?;
                self.db
                    .prepare_cached(
                        "INSERT INTO requests (event, step, start, hash) VALUES (?1, ?2, ?3, ?4)",
                    )?
                    .execute(params![event, call.step, new.start, call.request_hash])?;
                Asked {
                    by: event,
                    reply: None,
                    labels: Some(calls_in(reply)),
                }
            }
        };
        let event = asked.by;
        if let Some(usage) = &call.usage {
            // In a word, as the recording has it.
            let stop = call.stop.as_ref().and_then(|stop| {
                let stop = serde_json::to_value(stop).ok()?;
                stop["reason"].as_str().map(String::from)
            });
            let message = call.message.as_ref().map(MessageId::as_str);
            self.replied(event, usage, call.cost_micro_usd, stop.as_deref(), message)?;
        }
        if let Some(error) = &call.error {
            let said = Some(error.message.as_str());
            self.request_failed(event, &error.code, said, call.cost_micro_usd)?;
        }
        Ok(asked)
    }

    fn settle_tool(&mut self, turn: i64, asked: &mut Asked, call: &ToolCallRecord) -> Result<()> {
        let mark = super::write::mark(&call.call_id);
        let known = self.known(CALL_OF_TURN, params![mark, call.call_id, turn, 0])?;
        let end = call.end.as_ref().map(|end| {
            let state = match end.outcome {
                ToolOutcome::Ok | ToolOutcome::Applied => State::Done,
                ToolOutcome::Error | ToolOutcome::Failed => State::Failed,
                ToolOutcome::Retry => State::Unknown,
            };
            (us(end.ended_ms), state)
        });
        let output = call.end.as_ref().and_then(|end| end.output_hash.as_deref());
        match (known, end) {
            (Some(known), end) => {
                self.answered(known.id, output)?;
                match end {
                    Some((at, state)) if known.is_uncertain() => {
                        self.change_end(known.id, at, state)
                    }
                    _ => Ok(()),
                }
            }
            (None, end) => {
                if let Some(reply) = asked.reply.take() {
                    asked.labels = Some(calls_in(self.stored(&reply)?));
                }
                let labels = asked.labels.as_ref();
                let label = labels.and_then(|labels| labels.get(&call.call_id));
                let new = New {
                    turn: Some(turn),
                    parent: Some(asked.by),
                    name: &call.tool,
                    label: label.map_or("", String::as_str),
                    of: Some(&call.call_id),
                    ..New::at(Kind::Tool, us(call.intent_ms))
                };
                let state = end.map_or(State::Open, |(_, state)| state);
                let event = self.add(new, end.map(|(at, _)| at), state)?;
                let effect = serde_json::to_value(call.effect).unwrap_or_default();
                self.about_call(event, effect.as_str().unwrap_or_default(), &call.input_hash)?;
                self.answered(event, output)
            }
        }
    }

    /// Note by which number the answer of a call is known.
    fn answered(&self, event: i64, output: Option<&str>) -> Result<()> {
        if let Some(output) = output {
            self.db
                .prepare_cached("UPDATE calls SET output = ?2 WHERE event = ?1")?
                .execute(params![event, super::write::mark(output)])?;
        }
        Ok(())
    }
}

/// What each call in a reply is about, by its id.
fn calls_in(reply: Option<Message>) -> HashMap<String, String> {
    let blocks = reply.into_iter().flat_map(|message| message.blocks);
    let calls = blocks.filter_map(|block| match block {
        Block::ToolCall { id, input, .. } => Some((id, label::of_call(&input))),
        _ => None,
    });
    calls.collect()
}

/// The words of a message.
fn words(message: &Option<Message>) -> String {
    let blocks = message.iter().flat_map(|message| &message.blocks);
    let texts = blocks.filter_map(|block| match block {
        Block::Text { text } => Some(text.as_str()),
        _ => None,
    });
    texts.collect::<Vec<_>>().join(" ")
}
