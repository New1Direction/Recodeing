// Turns what was noted into the numbers that are judged. A failed action counts as slower than anything.

/** Two frames of a screen that draws 60 of them a second. */
const TWO_FRAMES = 1000 / 30;

/** What the times are held against: the name of the samples, what they are, and the most that 95 of 100 may take. */
export const TARGETS = [
  ['typing', 'A typed letter is on the screen, while both agents write', TWO_FRAMES],
  ['switch', 'An open chat is back and can be used, after a click on it', 50],
  ['text', 'New text is on the screen, while a second agent writes', 50],
  ['result', "A tool's result is on the screen, while a second agent writes", 50],
  ['stop', 'The page says "stopping", after the yes to Stop', TWO_FRAMES],
];
const ALONE = [
  ['typingAlone', 'A typed letter, while only the agent on the screen writes', TWO_FRAMES],
  ['textAlone', 'New text, while only one agent works', 50],
  ['resultAlone', "A tool's result, while only one agent works", 50],
];

export function quantile(times, share) {
  if (times.length === 0) return null;
  const sorted = [...times].sort((a, b) => a - b);
  return sorted[Math.max(0, Math.ceil(share * sorted.length) - 1)];
}

const show = (ms) => (ms === null ? 'not measured' : ms === Infinity ? 'failed' : `${ms.toFixed(1)} ms`);

/** One line for each kind of sample, with whether it meets its target. */
export function judge(samples) {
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
  return [...lines(TARGETS, true), ...lines(ALONE, false)];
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

const MB = 1024 * 1024;
/** Memory levels off when its highest value in the last quarter is at most a tenth above that in the second quarter. */
export function memoryVerdict(readings) {
  const quarter = Math.floor(readings.length / 4);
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
    if (quarter < 2) return { ...line, level: null };
    const before = highest(readings.slice(quarter, quarter * 2), key);
    const after = highest(readings.slice(-quarter), key);
    return { ...line, before: asked(before), after: asked(after), level: after <= before * 1.1 };
  });
}

export function memoryTable(lines) {
  return [
    '| Memory | First round | Second quarter | Last quarter | Highest | Levels off |',
    '|---|---|---|---|---|---|',
    ...lines.map((one) => `| ${one.what} | ${one.first} | ${one.before ?? ''} | ${one.after ?? one.last} | ${one.highest} | ${one.level === null ? 'too few rounds' : one.level ? 'yes' : 'NO'} |`),
  ].join('\n');
}
