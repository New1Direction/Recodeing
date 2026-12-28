//! Makes and uses a history with a great many subagents, for `bench/subagents/bench.py`. No model is asked.
//!
//! ```text
//! subagents seed DB PROJECT N        one session with N subagents that are done
//! subagents write DB PARENT N JOBS   N more, through the store's own calls, JOBS at a time
//! subagents crash DB PARENT N        N at work, then waits to be killed
//! subagents strand DB N              N of them at work when their processes died
//! subagents recover DB               what a start after the crash does
//! ```
//!
//! A subagent is what Recodeing keeps of one: a take of its own under the session, with its prompt, its
//! reply, a run, two model calls and a tool call, and its report in the session.
//!
//! # Limits
//!
//! `seed` and `strand` write the rows of all in one transaction, because the store's own calls each wait for the disk.
//! `write` and `crash` use only those calls. The session was compacted once, at its end. The texts are short and alike.

use recode_core::{
    Block, Channel, Effect, Gain, Message, MessageKind, ModelRef, RunId, StopReason, TakeId, Usage,
};
use recode_store::{
    ModelCallDone, ModelCallStart, NewTake, RunOutcome, Store, TakeKind, ToolIntent, ToolResult,
};
use rusqlite::{Connection, params};
use serde_json::json;
use std::error::Error;
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

type Done<T> = Result<T, Box<dyn Error + Send + Sync>>;

const MODEL: &str = "mock/model";
/// Of the wall clock, so that the newest is not in the future.
const APART_MS: u64 = 2;
/// How many of the last messages of the session the model still reads after the compaction.
const KEPT: usize = 200;

fn main() -> Done<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let started = Instant::now();
    let mut said = match args.as_slice() {
        ["seed", db, project, n] => seed(Path::new(db), project, n.parse()?)?,
        ["write", db, parent, n, jobs] => write(Path::new(db), parent, n.parse()?, jobs.parse()?)?,
        ["crash", db, parent, n] => return crash(Path::new(db), parent, n.parse()?),
        ["strand", db, n] => strand(Path::new(db), n.parse()?)?,
        ["recover", db] => recover(Path::new(db))?,
        _ => return Err("usage: subagents seed|write|crash|strand|recover DB …".into()),
    };
    said["seconds"] = json!(started.elapsed().as_secs_f64());
    println!("{said}");
    Ok(())
}

fn model() -> ModelRef {
    ModelRef::new("mock", "model")
}

fn prompt(n: usize) -> String {
    format!(
        "Read source {n} and say whether it supports the claim. Quote the line that decides it."
    )
}

fn reply(n: usize) -> String {
    let line =
        "The source gives the figure for one region only, so it supports the claim in part. ";
    format!("Source {n}. {}", line.repeat(4))
}

fn report(n: usize) -> Message {
    let mut message = Message::user(format!("[Helper {n} finished]\n{}", reply(n)));
    message.meta.kind = MessageKind::HelperReport;
    message
}

fn seed(db: &Path, project: &str, count: usize) -> Done<serde_json::Value> {
    let store = Store::open(db)?;
    let main =
        NewTake::new(project, project, Gain::Hot, model()).with_title("Research with subagents");
    let parent = store.create_take(&main)?.id;
    store.append_message(&parent, &Message::user("Check every source."))?;
    let first = store.now_ms().saturating_sub(count as u64 * APART_MS);
    drop(store);

    let mut conn = Connection::open(db)?;
    let tx = conn.transaction()?;
    {
        let mut take = tx.prepare(
            "INSERT INTO takes (id, cwd, project_root, gain, model, kind, parent_id, created_ms,
                 updated_ms, message_count, input_tokens, output_tokens, unpriced_calls)
             VALUES (?1, ?2, ?2, 'hot', ?3, 'overdub', ?4, ?5, ?5, 2, 1800, 160, 2)",
        )?;
        let mut message = tx.prepare(
            "INSERT INTO messages (take_id, seq, id, role, kind, created_ms, body)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        let mut run = tx.prepare(
            "INSERT INTO runs (id, take_id, seq, owner, state, stop, started_ms, ended_ms)
             VALUES (?1, ?2, 1, 'own_gone', 'finished', json_quote('end_turn'), ?3, ?3)",
        )?;
        let mut call = tx.prepare(
            "INSERT INTO model_calls (run_id, take_id, step, owner, channel, model, request_hash,
                 state, sent_ms, ended_ms, input_tokens, output_tokens)
             VALUES (?1, ?2, ?3, 'own_gone', 'main', ?4, 'h', 'completed', ?5, ?5, 900, 80)",
        )?;
        let mut tool = tx.prepare(
            "INSERT INTO tool_calls (run_id, call_id, take_id, seq, tool, input_hash, effect,
                 intent_ms, outcome, duration_ms, ended_ms)
             VALUES (?1, 'c1', ?2, 1, 'read_file', 'h', 'read_only', ?3, 'ok', 3, ?3)",
        )?;
        for n in 0..count {
            let at = first + n as u64 * APART_MS;
            let (id, ran) = (TakeId::new(), RunId::new());
            take.execute(params![id.as_str(), project, MODEL, parent.as_str(), at])?;
            let mut say = |to: &TakeId, seq: usize, said: &Message| -> Done<()> {
                let (role, kind) = match (said.role, said.meta.kind) {
                    (_, MessageKind::HelperReport) => ("user", "helper_report"),
                    (recode_core::Role::Assistant, _) => ("assistant", "normal"),
                    _ => ("user", "normal"),
                };
                let body = serde_json::to_string(said)?;
                let at = i64::try_from(at)?;
                message.execute(params![
                    to.as_str(),
                    seq,
                    said.id.as_str(),
                    role,
                    kind,
                    at,
                    body
                ])?;
                Ok(())
            };
            say(&id, 1, &Message::user(prompt(n)))?;
            say(&id, 2, &Message::assistant(vec![Block::text(reply(n))]))?;
            say(&parent, n + 2, &report(n))?;
            run.execute(params![ran.as_str(), id.as_str(), at])?;
            for step in 1..=2 {
                call.execute(params![ran.as_str(), id.as_str(), step, MODEL, at])?;
            }
            tool.execute(params![ran.as_str(), id.as_str(), at])?;
        }
        tx.execute(
            "UPDATE takes SET message_count = ?2 WHERE id = ?1",
            params![parent.as_str(), count + 1],
        )?;
    }
    tx.commit()?;
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA optimize;")?;
    let store = Store::open(db)?;
    // A session as long as this was compacted on the way: no model reads that much at once.
    let mut summary = Message::user("A summary of what the earlier subagents found.");
    summary.meta.kind = MessageKind::BounceSummary;
    let kept = (count + 2).saturating_sub(KEPT).max(1) as u64;
    store.bounce(&parent, &summary, Some(kept), None, None)?;
    // What the rows say must be what the store reads.
    let children = store.children(&parent)?.len();
    if children != count || store.last_message(&parent)?.is_none() {
        return Err(format!("{children} subagents can be read, not {count}").into());
    }
    let bytes = std::fs::metadata(db)?.len();
    Ok(json!({ "parent": parent, "subagents": count, "bytes": bytes }))
}

/// The calls that the agent loop makes for a subagent, from its first to its last. Returns how many
/// writes that were.
fn live(store: &Store, parent: &TakeId, n: usize, finish: bool) -> Done<u32> {
    let project = store.take(parent)?.project_root;
    let child = NewTake::new(&project, &project, Gain::Hot, model());
    let child = child.child_of(TakeKind::Overdub, parent.clone(), None);
    let take = store.create_take(&child)?.id;
    let run = RunId::new();
    store.append_message(&take, &Message::user(prompt(n)))?;
    store.start_run(&take, &run)?;
    let start = ModelCallStart {
        channel: Channel::Main,
        model: model(),
        request_hash: format!("h{n}"),
    };
    let done = ModelCallDone {
        usage: Usage::default(),
        stop: StopReason::EndTurn,
        cost_micro_usd: None,
        served_by: None,
    };
    let call = store.model_call_sent(&run, &start)?;
    store.model_call_completed(call, &done, None)?;
    let intent = ToolIntent {
        call_id: "c1".into(),
        tool: "read_file".into(),
        input_hash: "h".into(),
        effect: Effect::ReadOnly,
    };
    store.tool_intent(&run, &intent)?;
    if !finish {
        store.model_call_sent(&run, &start)?;
        return Ok(7);
    }
    let result = ToolResult {
        is_error: false,
        output_hash: None,
        duration_ms: Some(3),
    };
    store.tool_result(&run, "c1", &result)?;
    let call = store.model_call_sent(&run, &start)?;
    let said = Message::assistant(vec![Block::text(reply(n))]);
    store.model_call_completed(call, &done, Some(&said))?;
    let stop = StopReason::EndTurn;
    store.end_run(&run, &RunOutcome::Finished { stop })?;
    store.append_message(parent, &report(n))?;
    Ok(11)
}

fn write(db: &Path, parent: &str, count: usize, jobs: usize) -> Done<serde_json::Value> {
    let parent = Store::open(db)?.resolve_take(parent)?.id;
    let started = Instant::now();
    // Each has a store of its own, as the processes of several agents do.
    let work = |job: usize| -> Done<(u32, Vec<Duration>)> {
        let store = Store::open(db)?;
        let (mut events, mut took) = (0, Vec::new());
        for n in (job..count).step_by(jobs.max(1)) {
            let began = Instant::now();
            events += live(&store, &parent, n, true)?;
            took.push(began.elapsed());
        }
        Ok((events, took))
    };
    let all: Done<Vec<_>> = std::thread::scope(|scope| {
        let running: Vec<_> = (0..jobs)
            .map(|job| scope.spawn(move || work(job)))
            .collect();
        let ended = running.into_iter().map(|one| one.join());
        ended
            .map(|one| one.map_err(|_| "a writer stopped")?)
            .collect()
    });
    let seconds = started.elapsed().as_secs_f64();
    let (mut events, mut took) = (0, Vec::new());
    for (some, times) in all? {
        events += some;
        took.extend(times);
    }
    took.sort();
    let at = |share: f64| {
        took.get(((took.len() as f64 * share) as usize).min(took.len().saturating_sub(1)))
    };
    let ms = |share: f64| at(share).map(|time| time.as_secs_f64() * 1e3);
    Ok(json!({
        "events": events,
        "events_per_second": f64::from(events) / seconds,
        "subagent_ms_median": ms(0.5),
        "subagent_ms_p99": ms(0.99),
    }))
}

fn crash(db: &Path, parent: &str, count: usize) -> Done<()> {
    let store = Store::open(db)?;
    let parent = store.resolve_take(parent)?.id;
    for n in 0..count {
        live(&store, &parent, n, false)?;
    }
    println!("{}", json!({ "at_work": count }));
    std::io::stdout().flush()?;
    // It goes on writing, so that the kill comes in the middle of something.
    for n in count.. {
        live(&store, &parent, n, true)?;
    }
    Ok(())
}

/// What `count` agents leave that each had a process and all died at once: a run, a request that was sent
/// and a tool call without a result.
fn strand(db: &Path, count: usize) -> Done<serde_json::Value> {
    let mut conn = Connection::open(db)?;
    let tx = conn.transaction()?;
    let takes: Vec<(String, i64)> = {
        let mut statement = tx.prepare(
            "SELECT id, updated_ms FROM takes WHERE kind = 'overdub' ORDER BY rowid LIMIT ?1",
        )?;
        let rows = statement.query_map([count], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    {
        let mut run = tx.prepare(
            "INSERT INTO runs (id, take_id, seq, owner, state, started_ms)
             VALUES (?1, ?2, 2, ?3, 'running', ?4)",
        )?;
        let mut call = tx.prepare(
            "INSERT INTO model_calls (run_id, take_id, step, owner, channel, model, request_hash,
                 state, sent_ms)
             VALUES (?1, ?2, 1, ?3, 'main', 'mock/model', 'h', 'sent', ?4)",
        )?;
        let mut tool = tx.prepare(
            "INSERT INTO tool_calls (run_id, call_id, take_id, seq, tool, input_hash, effect, intent_ms)
             VALUES (?1, 'c1', ?2, 1, 'write_file', 'h', 'non_idempotent_effect', ?3)",
        )?;
        for (n, (take, at)) in takes.iter().enumerate() {
            let (ran, owner) = (RunId::new(), format!("own_left_{n}"));
            run.execute(params![ran.as_str(), take, owner, at])?;
            call.execute(params![ran.as_str(), take, owner, at])?;
            tool.execute(params![ran.as_str(), take, at])?;
        }
    }
    tx.commit()?;
    Ok(json!({ "stranded": count }))
}

fn recover(db: &Path) -> Done<serde_json::Value> {
    let began = Instant::now();
    let store = Store::open(db)?;
    let opened = began.elapsed();
    let found = store.recover()?;
    let recovered = began.elapsed().saturating_sub(opened);
    let again = store.recover()?;
    drop(store);
    let conn = Connection::open(db)?;
    let sound: String = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    let count = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, i64>(0));
    Ok(json!({
        "open_ms": opened.as_secs_f64() * 1e3,
        "recover_ms": recovered.as_secs_f64() * 1e3,
        "interrupted": found.interrupted_runs.len(),
        "lost_calls": found.lost_calls.len(),
        "open_tools": found.open_tool_calls.len(),
        "found_again": again.interrupted_runs.len(),
        "still_running": count("SELECT COUNT(*) FROM runs WHERE state = 'running'")?,
        "subagents": count("SELECT COUNT(*) FROM takes WHERE kind = 'overdub'")?,
        "sound": sound == "ok",
    }))
}
