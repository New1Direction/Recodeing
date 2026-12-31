// Makes a very long chat out of one that a real agent had: its turns follow each other again and again, with names and times
// of their own, in the recording and in the database. Nothing about a turn is made up, there are only more of them.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

const sha = (text) => createHash('sha256').update(text).digest('hex');
const NAME = /\b(?:run|msg)_[0-9a-z]{26}/g;
/** The id of a call of the conversation's own agent. What a helper sent is kept as it was, so its calls keep theirs. */
const CALL = /\btoolu_\w+(?![\w@])/g;
const SIGNS = '0123456789abcdefghjkmnpqrstvwxyz';
/** How long the person thinks before the next turn, in microseconds. */
const BETWEEN = 20_000_000;

/** The same name with a number at its end. The part before it has 40 bits that differ from every other name. */
function numbered(name, number) {
  let end = '';
  for (let rest = number, at = 0; at < 8; at += 1, rest = Math.floor(rest / 32)) end = SIGNS[rest % 32] + end;
  return name.slice(0, -8) + end;
}

/** A message as it is sent: the conversation gives it its time only afterwards. */
const asSent = (body) => body.replace(/"created_ms":\d+/, '"created_ms":0');

/** How many steps the debugger makes of a line. What began and what ended is one, and a turn has the message of the person. */
function stepsIn(line) {
  const what = JSON.parse(line)[2];
  if (what.turn) return 2;
  if (what.files) return what.files.changed?.length ? 1 : 0;
  return what === 'paused' || ['message', 'request', 'tool', 'asked', 'command', 'helper', 'cut'].some((kind) => what[kind]) ? 1 : 0;
}

/** The turns of a recorded chat, each with its lines and its rows. */
function turnsOf({ database, folder, take }) {
  const [head, ...lines] = fs.readFileSync(path.join(folder, 'trace.jsonl'), 'utf8').trim().split('\n');
  const rows = (sql) => database.prepare(sql).all(take);
  const messages = rows('SELECT * FROM messages WHERE take_id = ? ORDER BY seq');
  const runs = rows('SELECT * FROM runs WHERE take_id = ? ORDER BY seq');
  const turns = runs.map((run) => ({ run, lines: [], messages: [], calls: [], tools: [] }));
  const of = (id) => turns.find((turn) => turn.run.id === id);
  for (const row of rows('SELECT * FROM model_calls WHERE take_id = ? ORDER BY id')) of(row.run_id).calls.push(row);
  for (const row of rows('SELECT * FROM tool_calls WHERE take_id = ? ORDER BY seq')) of(row.run_id).tools.push(row);
  // A message belongs to the turn that was the last to begin before it.
  for (const row of messages) turns.findLast((turn) => turn.run.started_ms <= row.created_ms).messages.push(row);
  const open = lines.find((line) => JSON.parse(line)[2].open);
  let turn = null;
  for (const line of lines) {
    const what = JSON.parse(line)[2];
    if (what.open) continue;
    if (what.turn) turn = of(what.turn.run);
    if (turn) turn.lines.push(line);
  }
  for (const one of turns) {
    one.from = JSON.parse(one.lines[0])[0];
    one.length = JSON.parse(one.lines.at(-1))[0] - one.from;
    one.helpers = Math.max(0, ...one.lines.map((line) => JSON.parse(line)[1]));
    // Each helper has a number that no other one in the file has. Here they are counted from the turn's first.
    one.first = Math.min(...one.lines.map((line) => JSON.parse(line)[1]).filter(Boolean), one.helpers + 1) - 1;
    one.helpers -= one.first;
    one.steps = one.lines.reduce((sum, line) => sum + stepsIn(line), 0);
  }
  return { head: JSON.parse(head), open, turns: turns.filter((one) => one.lines.length > 0) };
}

/**
 * Writes a chat with at least `steps` steps into the same data folder. `order` says which of the recorded turns follow each
 * other, by their place, and begins again at its end. Gives its id, and how much was written.
 */
export function makeMany({ data, take, steps: wanted, name, order = [0] }) {
  const database = new DatabaseSync(path.join(data, 'recode.db'));
  database.exec('PRAGMA busy_timeout = 10000; PRAGMA foreign_keys = ON;');
  const { head, open, turns } = turnsOf({ database, folder: path.join(data, 'takes', take), take });
  const row = database.prepare('SELECT * FROM takes WHERE id = ?').get(take);
  // Several such chats can be in one database, and no name may be there twice.
  const nth = database.prepare('SELECT count(*) AS count FROM takes').get().count * 2 ** 24;
  const id = numbered(take, nth);
  const folder = path.join(data, 'takes', id);
  fs.mkdirSync(folder, { mode: 0o700 });
  for (const file of ['bodies.jsonl', 'contents']) {
    const from = path.join(data, 'takes', take, file);
    if (fs.existsSync(from)) fs.copyFileSync(from, path.join(folder, file));
  }
  const insert = (table, one) => {
    const keys = Object.keys(one);
    return database.prepare(`INSERT INTO ${table} (${keys.join(', ')}) VALUES (${keys.map(() => '?').join(', ')})`);
  };
  const [first] = turns;
  const into = {
    messages: insert('messages', first.messages[0]),
    runs: insert('runs', first.run),
    calls: insert('model_calls', without(first.calls[0], 'id')),
    tools: insert('tool_calls', turns.find((one) => one.tools.length).tools[0]),
  };

  const file = fs.openSync(path.join(folder, 'trace.jsonl'), 'wx', 0o600);
  let text = '';
  let bytes = 0;
  const flush = () => {
    fs.writeSync(file, text);
    bytes += Buffer.byteLength(text);
    text = '';
  };
  // The newest turn ended just now, as in a chat that somebody is in.
  const rounds = [];
  let steps = 0;
  for (let at = 0; steps < wanted; at += 1) {
    const turn = turns[order[at % order.length]];
    rounds.push(turn);
    steps += turn.steps;
  }
  const lasts = rounds.reduce((sum, turn) => sum + turn.length + BETWEEN, 0);
  let begins = Date.now() * 1000 - lasts;
  text += `${JSON.stringify({ ...head, take: id, made: begins - 2000 })}\n`;
  text += `${open.replace(/^\[\d+/, `[${begins - 1000}`)}\n`;
  database.exec('BEGIN');
  database.prepare(`INSERT INTO takes (${Object.keys(row).join(', ')}) VALUES (${Object.keys(row).map(() => '?').join(', ')})`)
    .run(...Object.values({ ...row, id, title: name, state: 'idle', created_ms: Math.floor(begins / 1000), updated_ms: Date.now(), message_count: 0 }));

  /** What the requests of the chat carry: each message with its digest, as the recording has it. */
  const known = [];
  let [sent, helpers] = [0, 0];
  const sums = { input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0, known_cost_micro_usd: 0 };
  for (const [at, turn] of rounds.entries()) {
    const later = begins - turn.from;
    const laterMs = Math.round(later / 1000);
    const renamed = (from) => from.replace(NAME, (found) => numbered(found, nth + at + 1)).replace(CALL, (found) => `${found}_${at}`);
    const time = (ms) => (ms === null ? null : ms + laterMs);
    const { run } = turn;
    into.runs.run(...Object.values({ ...run, id: renamed(run.id), take_id: id, seq: at + 1, started_ms: time(run.started_ms), ended_ms: time(run.ended_ms) }));
    const before = known.length;
    const places = new Map();
    for (const message of turn.messages) {
      const body = renamed(message.body).replace(/"created_ms":(\d+)/, (_, ms) => `"created_ms":${time(Number(ms))}`);
      const plain = asSent(body);
      places.set(message.id, known.length);
      known.push([sha(plain), renamed(message.id), Buffer.byteLength(plain)]);
      into.messages.run(...Object.values({ ...message, take_id: id, seq: known.length, id: renamed(message.id), created_ms: time(message.created_ms), body }));
    }
    for (const call of turn.calls) {
      into.calls.run(...Object.values(without({ ...call, run_id: renamed(call.run_id), take_id: id, request_hash: sha(`${at}${call.request_hash}`), sent_ms: time(call.sent_ms), ended_ms: time(call.ended_ms), message_id: call.message_id && renamed(call.message_id) }, 'id')));
      for (const [sum, key] of [['input_tokens', 'input_tokens'], ['output_tokens', 'output_tokens'], ['cache_read_tokens', 'cache_read_tokens'], ['cache_write_tokens', 'cache_write_tokens'], ['known_cost_micro_usd', 'cost_micro_usd']]) sums[sum] += call[key] ?? 0;
    }
    for (const call of turn.tools) into.tools.run(...Object.values({ ...call, run_id: renamed(call.run_id), call_id: renamed(call.call_id), take_id: id, intent_ms: time(call.intent_ms), ended_ms: time(call.ended_ms) }));

    for (const line of turn.lines) {
      let now = renamed(line)
        .replace(/^\[(\d+),(\d+)/, (_, when, by) => `[${Number(when) + later},${by === '0' ? 0 : Number(by) - turn.first + helpers}`)
        .replace(/"(since|at)":(\d{16})/g, (_, key, when) => `"${key}":${Number(when) + later}`)
        .replace(/@(\d+)"/g, (_, by) => `@${Number(by) - turn.first + helpers}"`);
      if (now.includes('{"request":{') && !now.includes(`@`)) {
        const event = JSON.parse(now);
        const { request } = event[2];
        const carries = Math.max(...JSON.parse(line)[2].request.added.map(([, message]) => places.get(message) ?? -1)) + 1;
        if (carries <= before) throw new Error('a request without a message of its turn');
        request.hash = sha(`${at}${request.hash}`);
        const sorts = new Map(request.added.map(([, message, , sort]) => [message, sort]));
        request.same = sent;
        request.added = known.slice(sent, carries).map((one) => {
          one[3] ??= sorts.get(one[1]) ?? 'reply';
          return one;
        });
        // The instructions and the tools are only told when they are others than before.
        if (at > 0) request.rest = { digest: request.rest.digest };
        sent = carries;
        now = JSON.stringify(event);
      }
      text += `${now}\n`;
    }
    helpers += turn.helpers;
    begins += turn.length + BETWEEN;
    if (text.length > 4_000_000) flush();
  }
  flush();
  fs.closeSync(file);
  database.prepare(`UPDATE takes SET message_count = ?, ${Object.keys(sums).map((key) => `${key} = ?`).join(', ')} WHERE id = ?`).run(known.length, ...Object.values(sums), id);
  database.exec('COMMIT');
  database.close();
  return { take: id, turns: rounds.length, steps, messages: known.length, helpers, bytes };
}

function without(row, key) {
  const { [key]: _, ...rest } = row;
  return rest;
}
