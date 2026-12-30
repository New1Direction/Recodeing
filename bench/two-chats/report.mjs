// Turns what was noted into the numbers that are judged. A failed action counts as slower than anything.
import { ROUNDS_PER_PAIR } from './goal.mjs';

/** Two frames of a screen that draws 60 of them a second. */
const TWO_FRAMES = 1000 / 30;

/** What the times are held against: the name of the samples, what they are, and the most that 95 of 100 may take. */
export const TARGETS = [
  ['typing', 'A typed letter is on the screen, while both agents write', TWO_FRAMES],
  ['switch', 'An open chat is back and can be used, after a click on it', 50],
  ['text', 'New text is on the screen, while a second agent writes', 50],
  ['result', "A command's output can be read, while a second agent writes", 50],
  ['stop', 'The page says "stopping", after the yes to Stop', TWO_FRAMES],
];
const ALSO = [
  ['sent', 'A sent message is in its chat, after Enter', 50],
  ['typingAlone', 'A typed letter, while only the agent on the screen writes', TWO_FRAMES],
  ['textAlone', 'New text, while only one agent works', 50],
  ['resultAlone', "A command's output, while only one agent works", 50],
];

export function quantile(times, share) {
  if (times.length === 0) return null;
  const sorted = [...times].sort((a, b) => a - b);
  return sorted[Math.max(0, Math.ceil(share * sorted.length) - 1)];
}

const show = (ms) => (ms === null ? 'not measured' : ms === Infinity ? 'failed' : `${ms.toFixed(1)} ms`);

/** One line for each kind of sample, with whether it meets its target. With one agent `alone` there are only its own
 *  times, and all of them count. */
export function judge(samples, alone = false) {
  const lines = (list, counts) => list.map(([key, what, target]) => {
    const times = samples[key];
    const p95 = quantile(times, 0.95);
    return {
      key, what, target, counts,
      samples: times.length,
      failed: times.filter((one) => one === Infinity).length,
      median: quantile(times, 0.5), p95, slowest: quantile(times, 1),
      met: p95 !== null && p95 <= target,
    };
  });
  return [...lines(alone ? TARGETS.filter(([key]) => key === 'stop') : TARGETS, true), ...lines(ALSO, alone)];
}

export function timesTable(lines) {
  return [
    '| What a person waits for | Target (p95) | Median | p95 | Slowest | Samples | Failed | Met |',
    '|---|---|---|---|---|---|---|---|',
    ...lines.map((one) => `| ${one.what} | ${one.target.toFixed(1)} ms | ${show(one.median)} | ${show(one.p95)} | ${show(one.slowest)} | ${one.samples} | ${one.failed} | ${one.counts ? (one.met ? 'yes' : 'NO') : one.samples === 0 ? '' : one.met ? 'yes' : 'no'} |`),
  ].join('\n');
}

/** How often each check held, with an example of what went wrong. */
export function tally(checks) {
  const all = new Map();
  for (const { what, ok, why } of checks) {
    const one = all.get(what) ?? { what, tried: 0, held: 0, why: null };
    one.tried += 1;
    if (ok) one.held += 1;
    else one.why ??= why ?? 'no';
    all.set(what, one);
  }
  return [...all.values()];
}

export function checksTable(list) {
  return [
    '| What has to be true | Held | For example |',
    '|---|---|---|',
    ...list.map((one) => `| ${one.what} | ${one.held} of ${one.tried} | ${(one.why ?? '').replaceAll('|', '/')} |`),
  ].join('\n');
}

/** What the browser itself noted about the same keys. It gives only those that took 16 ms or more, in steps of 8 ms,
 *  and counts until the picture is on the screen. */
export function browsersOwnClock(noted) {
  const keys = noted.reduce((sum, one) => sum + one.keys.length, 0);
  const slow = noted.flatMap((one) => one.slowKeys).sort((a, b) => a - b);
  if (keys === 0) return '';
  const place = Math.ceil(keys * 0.95) - (keys - slow.length) - 1;
  const p95 = place < 0 ? 'less than 16 ms' : `${slow[place]} ms`;
  return `The browser's own clock for all ${keys} letters (Event Timing, in steps of 8 ms): 95 of 100 within ${p95}, the slowest ${slow.at(-1) ?? 'less than 16'} ms.`;
}

/** How much of the time the page's main thread was at work. */
export function busyShare(readings) {
  if (readings.length < 2) return '';
  const [first, last] = [readings[0], readings[readings.length - 1]];
  const share = ((last.busy - first.busy) * 1000) / (last.at - first.at);
  return `The page was at work ${(share * 100).toFixed(1)} % of the time.`;
}

const MB = 1024 * 1024;
/** How many chats a page keeps open. Until the story has opened as many, each round needs more memory. */
const KEPT_CHATS = 8;
/** Memory levels off when its highest value in the last five rounds is at most a tenth above that in the first five with a
 *  full page. Every five rounds the story goes on in new chats, `atOnce` of them, and as many old ones are closed. */
export function memoryVerdict(readings, atOnce) {
  const full = readings.slice((KEPT_CHATS / atOnce) * ROUNDS_PER_PAIR - 1);
  const highest = (list, key) => Math.max(...list.map((one) => one[key]));
  return [
    ['heap', "The page's own memory (JavaScript heap)"],
    ['nodes', 'Elements in the page'],
    ['renderer', "The page's process"],
    ['dashboard', 'The dashboard'],
    ['agents', 'All agents together'],
  ].map(([key, what]) => {
    const asked = (value) => (key === 'nodes' ? String(Math.round(value)) : `${(value / MB).toFixed(1)} MB`);
    const last = readings[readings.length - 1];
    const line = { key, what, first: asked(readings[0][key]), last: asked(last[key]), highest: asked(highest(readings, key)) };
    if (full.length < 2 * ROUNDS_PER_PAIR) return { ...line, level: null };
    const before = highest(full.slice(0, ROUNDS_PER_PAIR), key);
    const after = highest(full.slice(-ROUNDS_PER_PAIR), key);
    return { ...line, before: asked(before), after: asked(after), level: after <= before * 1.1 };
  });
}

export function memoryTable(lines) {
  return [
    '| Memory | First round | First five with a full page | Last five rounds | Highest | Levels off |',
    '|---|---|---|---|---|---|',
    ...lines.map((one) => `| ${one.what} | ${one.first} | ${one.before ?? ''} | ${one.after ?? one.last} | ${one.highest} | ${one.level === null ? 'too few rounds' : one.level ? 'yes' : 'NO'} |`),
  ].join('\n');
}
