//! From the lines of a recording to events.

use super::write::{Actor, New, Writer, mark};
use super::{Changed, IndexError, LINES_AT_ONCE, Reading, Result};
use crate::event::{Kind, Lane, State};
use crate::trace::{self, Added, Cause, Change, End, Line, Rest, TraceError, What};
use recode_core::Usage;
use rusqlite::{OptionalExtension as _, params};
use std::path::Path;

/// The key of what goes on as a pause.
const PAUSE: &str = "pause";

fn state_of(end: End) -> State {
    match end {
        End::Done => State::Done,
        End::Failed => State::Failed,
        End::Refused => State::Refused,
        End::Stopped => State::Stopped,
        End::Unknown => State::Unknown,
    }
}

/// The run and the call in `<run>/<call>`, or in `<run>/<call>@<helper>`.
fn call_in(id: &str, by: u32) -> (&str, &str) {
    let (run, call) = id.split_once('/').unwrap_or(("", id));
    let of_helper = (by != 0).then(|| format!("@{by}"));
    let call = of_helper
        .and_then(|end| call.strip_suffix(&end))
        .unwrap_or(call);
    (run, call)
}

impl Writer<'_> {
    /// Take in what is new in the recording at `path` and in the journal.
    pub fn read_on(&mut self, path: &Path) -> Result<Changed> {
        let was_recorded = trace::is_being_written(path);
        let mut reading = Reading::default();
        let mut count = 0;
        let mut failed = None;
        let mut last = self.live.progress.last;
        let read = trace::read_each(path, self.live.offset(), &mut reading, |_, line| {
            last = line.0;
            count += 1;
            failed = self.take_line(line).err();
            self.live.progress.last = last;
            failed.is_none() && count < LINES_AT_ONCE
        });
        if let Some(error) = failed {
            return Err(error);
        }
        match read {
            Err(TraceError::Files(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
            read => read?,
        }
        let is_behind = count == LINES_AT_ONCE;
        if !is_behind {
            // Whoever began to record in between has not been read, so both answers have to be no.
            let is_recorded = was_recorded || trace::is_being_written(path);
            if !is_recorded {
                self.end_all(last, State::Unknown)?;
            }
            self.ask_journal(is_recorded)?;
        }
        let changed = self.live.take_changed();
        self.save(&reading)?;
        Ok(Changed {
            is_behind,
            events: changed.0,
            too_many: changed.1,
        })
    }

    fn take_line(&mut self, Line(at, by, what): Line) -> Result<()> {
        match what {
            What::Open { app, .. } => self.opened(at, &app)?,
            What::Turn {
                run,
                message,
                label,
            } => self.turn_begins(at, &run, message.as_deref(), &label)?,
            What::TurnEnd { run, state, .. } => {
                let turn = self.end(&turn_key(&run), at, state_of(state))?;
                self.end_all_of(turn, at)?;
                self.live.progress.turn = None;
                self.live.progress.is_in_turn = false;
                self.live.actors.retain(|by, _| *by == 0);
                if let Some(turn) = turn {
                    self.settle_recorded(turn)?;
                }
            }
            What::Message { id, kind, label } => {
                let turn = self.turn();
                let lane = match &*kind {
                    "normal" | "punch_in" | "line_up" => Lane::You,
                    "helper_report" => Lane::Helpers,
                    _ => Lane::Agent,
                };
                let new = New {
                    lane,
                    by,
                    turn,
                    parent: turn,
                    name: &kind,
                    label: &label,
                    of: Some(&id),
                    ..New::at(Kind::Message, at)
                };
                self.add(new, Some(at), State::Done)?;
            }
            What::Request {
                id,
                run,
                step,
                model,
                hash,
                rest,
                same,
                added,
                window,
            } => {
                let turn = self.turn_of(&run, at)?;
                let actor = self.actor(by);
                let new = New {
                    by,
                    turn: Some(turn),
                    parent: actor.event.or(Some(turn)),
                    name: &model,
                    ..New::at(Kind::Request, at)
                };
                let is_new = !self.live.open.contains_key(&*id);
                let event = self.begin(&id, new)?;
                if is_new {
                    let rest = self.rest(&rest)?;
                    let tip = self.carried(&actor, same, &added)?;
                    self.db
                        .prepare_cached(
                            "INSERT INTO requests (event, step, start, hash, context, rest, tip) \
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        )?
                        .execute(params![event, step, at, hash, window, rest, tip])?;
                    let now = Actor {
                        request: Some(event),
                        tip,
                        rest: Some(rest),
                        ..actor
                    };
                    self.live.actors.insert(by, now);
                }
            }
            What::FirstToken { id } => {
                if let Some(open) = self.live.open.get(&*id) {
                    self.db
                        .prepare_cached("UPDATE requests SET first = ?2 WHERE event = ?1")?
                        .execute(params![open.id, at])?;
                }
            }
            What::Reply {
                id,
                usage,
                cost,
                stop,
                message,
            } => {
                if let Some(event) = self.end(&id, at, State::Done)? {
                    self.replied(event, &usage, cost, Some(&stop), message.as_deref())?;
                }
            }
            What::RequestFailed { id, code, cost } => {
                if let Some(event) = self.end(&id, at, State::Failed)? {
                    self.request_failed(event, &code, None, cost)?;
                }
            }
            What::Tool {
                id,
                name,
                label,
                effect,
                input,
                ..
            } => {
                let (run, call) = call_in(&id, by);
                let turn = self.turn_of(run, at)?;
                let actor = self.actor(by);
                let new = New {
                    by,
                    turn: Some(turn),
                    parent: actor.request.or(actor.event).or(Some(turn)),
                    name: &name,
                    label: &label,
                    of: Some(call),
                    ..New::at(Kind::Tool, at)
                };
                let is_new = !self.live.open.contains_key(&*id);
                let event = self.begin(&id, new)?;
                if is_new {
                    self.about_call(event, &effect, &input)?;
                }
            }
            What::Asked { id, about } => {
                let (turn, parent) = self.of_call(&id);
                let new = New {
                    by,
                    turn,
                    parent,
                    label: &about,
                    ..New::at(Kind::Ask, at)
                };
                self.begin(&format!("ask {id}"), new)?;
            }
            What::Answered { id, yes, by: cause } => {
                let state = match (yes, cause) {
                    (true, _) => State::Done,
                    (false, Cause::Person) => State::Refused,
                    (false, Cause::NoAnswer) => State::Stopped,
                };
                self.end(&format!("ask {id}"), at, state)?;
            }
            What::Command {
                id,
                place,
                since,
                exit,
                cpu_us,
                peak,
            } => {
                let (turn, parent) = self.of_call(&id);
                let state = match exit {
                    Some(0) => State::Done,
                    Some(_) => State::Failed,
                    None => State::Stopped,
                };
                let new = New {
                    by,
                    turn,
                    parent,
                    name: &place,
                    ..New::at(Kind::Command, since.min(at))
                };
                let event = self.add(new, Some(at), state)?;
                self.db
                    .prepare_cached(
                        "INSERT INTO commands (event, start, exit, cpu, peak) VALUES (?1, ?2, ?3, ?4, ?5)",
                    )?
                    .execute(params![event, since.min(at), exit, cpu_us, peak])?;
            }
            What::ToolEnd {
                id,
                state,
                code,
                bytes,
                since,
                at: before,
            } => {
                let at = before.map_or(at, |before| before.min(at));
                if let Some(event) = self.end(&id, at, state_of(state))? {
                    self.db
                        .prepare_cached(
                            "UPDATE calls SET bytes = ?2, since = ?3, code = ?4 WHERE event = ?1",
                        )?
                        .execute(params![event, bytes, since, code])?;
                }
            }
            What::Helper {
                call,
                kind,
                model,
                label,
            } => {
                let (turn, parent) = self.of_call(&call);
                let new = New {
                    by,
                    turn,
                    parent,
                    name: &kind,
                    label: &label,
                    of: Some(&model),
                    ..New::at(Kind::Helper, at)
                };
                let event = self.begin(&helper_key(by), new)?;
                self.live.actors.entry(by).or_default().event = Some(event);
            }
            What::HelperEnd { state, .. } => {
                self.end(&helper_key(by), at, state_of(state))?;
                self.live.actors.remove(&by);
            }
            What::Start { .. } => self.project_began(at, &what)?,
            What::Files {
                after,
                changed,
                without,
                ..
            } => self.files_changed(at, by, after.as_deref(), &changed, &without)?,
            What::Cut { how, before, after } => {
                let label = match (before, after) {
                    (Some(before), Some(after)) => format!("{before} to {after} tokens"),
                    _ => String::new(),
                };
                let turn = self.turn();
                let new = New {
                    by,
                    turn,
                    parent: turn,
                    name: &how,
                    label: &label,
                    ..New::at(Kind::Cut, at)
                };
                self.add(new, Some(at), State::Done)?;
            }
            What::Paused => {
                let turn = self.turn();
                let new = New {
                    turn,
                    parent: turn,
                    ..New::at(Kind::Pause, at)
                };
                self.begin(PAUSE, new)?;
            }
            What::Resumed => {
                self.end(PAUSE, at, State::Done)?;
            }
            What::Lost { count } => {
                self.live.progress.lost += count;
                self.gap(at, "lost", &format!("{count} events could not be recorded"))?;
            }
            What::Full => {
                self.live.progress.is_full = true;
                self.gap(
                    at,
                    "full",
                    "The recording is full, so nothing more is recorded",
                )?;
            }
        }
        Ok(())
    }

    fn opened(&mut self, at: u64, app: &str) -> Result<()> {
        let progress = &mut self.live.progress;
        let has_begun = std::mem::replace(&mut progress.has_begun, true);
        let was_cut_off = std::mem::replace(&mut progress.is_in_turn, false);
        if !has_begun {
            return Ok(());
        }
        // The last line before this one is the last that is known of the process that was killed.
        let before = self.live.progress.last;
        self.end_all(before, State::Unknown)?;
        let (state, label) = if was_cut_off {
            let label = "Recodeing was started again after it was cut off";
            (State::Unknown, label)
        } else {
            (State::Done, "Recodeing was started again")
        };
        let new = New {
            name: app,
            label,
            ..New::at(Kind::Begin, at)
        };
        self.add(new, Some(at), state)?;
        Ok(())
    }

    fn gap(&mut self, at: u64, name: &str, label: &str) -> Result<()> {
        let turn = self.turn();
        let new = New {
            turn,
            parent: turn,
            name,
            label,
            ..New::at(Kind::Gap, at)
        };
        self.add(new, Some(at), State::Unknown)?;
        Ok(())
    }

    fn turn_begins(
        &mut self,
        at: u64,
        run: &str,
        message: Option<&str>,
        label: &str,
    ) -> Result<()> {
        self.live.progress.is_in_turn = true;
        if self.live.open.contains_key(&turn_key(run)) {
            return Ok(());
        }
        self.before_recorded(run)?;
        let known = self
            .db
            .prepare_cached("SELECT event FROM turns WHERE run = ?1")?
            .query_row([run], |row| row.get::<_, i64>(0))
            .optional()?;
        if let Some(event) = known {
            // The journal was asked about it before this line was read.
            self.live.progress.turn = Some((event, run.to_owned()));
            return Ok(());
        }
        let parent = match message {
            None => None,
            Some(message) => {
                let new = New {
                    turn: Some(self.next_id() + 1),
                    name: "normal",
                    label,
                    of: Some(message),
                    ..New::at(Kind::Message, at)
                };
                Some(self.add(new, Some(at), State::Done)?)
            }
        };
        let new = New {
            turn: Some(self.next_id()),
            parent,
            label,
            of: Some(run),
            ..New::at(Kind::Turn, at)
        };
        let turn = self.begin(&turn_key(run), new)?;
        self.note_turn(turn, at, run, true)?;
        self.live.progress.turn = Some((turn, run.to_owned()));
        Ok(())
    }

    pub fn note_turn(&mut self, turn: i64, at: u64, run: &str, is_recorded: bool) -> Result<()> {
        self.db
            .prepare_cached(
                "INSERT INTO turns (event, run, is_recorded, start) VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![turn, run, is_recorded, at])?;
        Ok(())
    }

    fn turn(&self) -> Option<i64> {
        self.live.progress.turn.as_ref().map(|(turn, _)| *turn)
    }

    /// The turn of `run`, which begins now when its own line is missing.
    fn turn_of(&mut self, run: &str, at: u64) -> Result<i64> {
        if let Some((turn, known)) = &self.live.progress.turn
            && known == run
        {
            return Ok(*turn);
        }
        self.turn_begins(at, run, None, "")?;
        Ok(self.turn().unwrap_or_default())
    }

    fn actor(&self, by: u32) -> Actor {
        self.live.actors.get(&by).copied().unwrap_or_default()
    }

    /// The turn and the event of a call that goes on or has just ended.
    fn of_call(&self, id: &str) -> (Option<i64>, Option<i64>) {
        match self.live.open.get(id) {
            Some(open) => (open.turn, Some(open.id)),
            None => (self.turn(), self.turn()),
        }
    }

    pub fn about_call(&mut self, event: i64, effect: &str, input: &str) -> Result<()> {
        let effect = match effect {
            "read_only" => 0,
            "idempotent_effect" => 1,
            _ => 2,
        };
        self.db
            .prepare_cached("INSERT INTO calls (event, effect, input) VALUES (?1, ?2, ?3)")?
            .execute(params![event, effect, mark(input)])?;
        Ok(())
    }

    /// Write down what a reply said about itself, and by which message it is known.
    pub fn replied(
        &mut self,
        event: i64,
        usage: &Usage,
        cost: Option<u64>,
        stop: Option<&str>,
        message: Option<&str>,
    ) -> Result<()> {
        self.db
            .prepare_cached(
                "UPDATE requests SET input = ?2, output = ?3, cache_read = ?4, cache_write = ?5, \
                   reasoning = ?6, searches = ?7, cost = ?8, stop = coalesce(?9, stop) WHERE event = ?1",
            )?
            .execute(params![
                event,
                usage.input,
                usage.output,
                usage.cache_read,
                usage.cache_write,
                usage.reasoning,
                usage.web_searches,
                cost,
                stop
            ])?;
        if let Some(message) = message {
            self.db
                .prepare_cached("UPDATE events SET of = ?2, mark = ?3 WHERE id = ?1")?
                .execute(params![event, message, mark(message)])?;
        }
        Ok(())
    }

    pub fn request_failed(
        &mut self,
        event: i64,
        code: &str,
        said: Option<&str>,
        cost: Option<u64>,
    ) -> Result<()> {
        self.db
            .prepare_cached("UPDATE requests SET code = ?2, cost = ?3 WHERE event = ?1")?
            .execute(params![event, code, cost])?;
        self.db
            .prepare_cached("UPDATE events SET label = ?2 WHERE id = ?1")?
            .execute(params![event, said.unwrap_or(code)])?;
        Ok(())
    }

    fn rest(&mut self, rest: &Rest<'_>) -> Result<i64> {
        let known = self
            .db
            .prepare_cached("SELECT id FROM rests WHERE digest = ?1")?
            .query_row([&rest.digest], |row| row.get(0))
            .optional()?;
        if let Some(id) = known {
            return Ok(id);
        }
        let settings = rest.settings.as_ref().map(ToString::to_string);
        let (system, tools) = (rest.system.as_ref(), rest.tools.as_ref());
        self.db
            .prepare_cached(
                "INSERT INTO rests (digest, system, system_bytes, system_at, tools, tools_bytes, tools_at, settings) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?
            .execute(params![
                rest.digest,
                system.map(|kept| &kept.0),
                system.map(|kept| kept.1),
                system.and_then(|kept| kept.2),
                tools.map(|kept| &kept.0),
                tools.map(|kept| kept.1),
                tools.and_then(|kept| kept.2),
                settings
            ])?;
        Ok(self.db.last_insert_rowid())
    }

    /// The last message of a request that has its first `same` in common with the actor's last one, and `added` after
    /// those. `None` when it is not known which those are.
    fn carried(&mut self, actor: &Actor, same: u32, added: &[Added<'_>]) -> Result<Option<i64>> {
        let (mut tip, mut added) = (None, added);
        if same > 0 {
            let Some(shared) = self.link_at(actor.tip, u64::from(same))? else {
                return Ok(None);
            };
            tip = Some(shared);
        } else if let Some(before) = actor.tip {
            // A process that begins sends the whole conversation, most of which was sent before.
            let before = self.links_to(before)?;
            let pairs = before.iter().zip(added);
            let shared = pairs
                .take_while(|((_, digest), now)| *digest == now.0)
                .count();
            tip = shared.checked_sub(1).map(|last| before[last].0);
            added = &added[shared..];
        }
        let mut depth = match tip {
            None => 0,
            Some(tip) => self.depth(tip)?,
        };
        for Added(digest, message, bytes, at) in added {
            depth += 1;
            self.db
                .prepare_cached(
                    "INSERT INTO links (up, depth, digest, message, bytes, at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?
                .execute(params![tip, depth, digest, message, bytes, at])?;
            tip = Some(self.db.last_insert_rowid());
        }
        Ok(tip)
    }

    fn depth(&self, link: i64) -> Result<i64> {
        let mut read = self
            .db
            .prepare_cached("SELECT depth FROM links WHERE id = ?1")?;
        Ok(read.query_row([link], |row| row.get(0))?)
    }

    /// The link that is `depth` messages from the start, going up from `tip`.
    fn link_at(&self, tip: Option<i64>, depth: u64) -> Result<Option<i64>> {
        let mut read = self
            .db
            .prepare_cached("SELECT depth, up FROM links WHERE id = ?1")?;
        let mut at = tip;
        while let Some(link) = at {
            let (is, up): (u64, Option<i64>) =
                read.query_row([link], |row| Ok((row.get(0)?, row.get(1)?)))?;
            if is <= depth {
                return Ok((is == depth).then_some(link));
            }
            at = up;
        }
        Ok(None)
    }

    /// Every link up to `tip`, the first message first, with its digest.
    fn links_to(&self, tip: i64) -> Result<Vec<(i64, String)>> {
        let mut read = self
            .db
            .prepare_cached("SELECT digest, up FROM links WHERE id = ?1")?;
        let (mut links, mut at) = (Vec::new(), Some(tip));
        while let Some(link) = at {
            let (digest, up) = read.query_row([link], |row| Ok((row.get(0)?, row.get(1)?)))?;
            links.push((link, digest));
            at = up;
        }
        links.reverse();
        Ok(links)
    }

    fn project_began(&mut self, at: u64, what: &What<'_>) -> Result<()> {
        let What::Start { run, .. } = what else {
            return Ok(());
        };
        let turn = self.turn_of(run, at)?;
        let said = serde_json::to_string(what).map_err(|error| IndexError::Files(error.into()))?;
        self.db
            .prepare_cached(
                "INSERT OR IGNORE INTO beginnings (turn, event, said) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![turn, self.next_id() - 1, said])?;
        Ok(())
    }

    fn files_changed(
        &mut self,
        at: u64,
        by: u32,
        after: Option<&str>,
        changed: &[Change<'_>],
        without: &[trace::Text<'_>],
    ) -> Result<()> {
        if changed.is_empty() && without.is_empty() {
            return Ok(());
        }
        let turn = self.turn();
        let parent = match after {
            None => turn,
            Some(id) => self.call_of_turn(turn, by, call_in(id, by).1)?.or(turn),
        };
        let mut names = changed.iter().map(|change| &change.0).chain(without);
        let first = names.next().map(|name| name.to_string());
        let label = match (first, names.count()) {
            (Some(first), 0) => first,
            (Some(first), more) => format!("{first} and {more} more"),
            (None, _) => String::new(),
        };
        let new = New {
            by,
            turn,
            parent,
            label: &label,
            ..New::at(Kind::Files, at)
        };
        let event = self.add(new, Some(at), State::Done)?;
        let mut put = self.db.prepare_cached(
            "INSERT OR IGNORE INTO changes (event, path, before, after, mode, kept) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for Change(path, before, now, mode) in changed {
            put.execute(params![event, path, before, now, mode, true])?;
        }
        for path in without {
            let nothing = None::<String>;
            put.execute(params![event, path, nothing, nothing, None::<u32>, false])?;
        }
        Ok(())
    }

    /// The call of a turn by its id, also when it has ended.
    fn call_of_turn(&self, turn: Option<i64>, by: u32, call: &str) -> Result<Option<i64>> {
        let mut read = self.db.prepare_cached(
            "SELECT id FROM events WHERE mark = ?1 AND of = ?2 AND turn IS ?3 AND by = ?4 AND kind = 3 \
             ORDER BY id DESC LIMIT 1",
        )?;
        let found = read.query_row(params![mark(call), call, turn, by], |row| row.get(0));
        Ok(found.optional()?)
    }
}

fn turn_key(run: &str) -> String {
    format!("turn {run}")
}

fn helper_key(by: u32) -> String {
    format!("helper {by}")
}
