// Keeps every time and every size that was measured, and says which of them meet their target. An action that failed counts as
// slower than any other, and is never left out.
import fs from 'node:fs';
import path from 'node:path';
import { quantile } from '../two-chats/report.mjs';

const MB = 1024 * 1024;

function show(value, unit) {
  if (value === null) return 'not measured';
  if (value === Infinity) return 'failed';
  if (unit === 'bytes') return value >= MB ? `${(value / MB).toFixed(1)} MB` : `${(value / 1024).toFixed(1)} kB`;
  if (unit === 'ms') return value >= 10_000 ? `${(value / 1000).toFixed(1)} s` : `${value.toFixed(value < 10 ? 2 : 1)} ms`;
  if (unit === '%') return `${value.toFixed(2)} %`;
  return `${Number.isInteger(value) ? value.toLocaleString('en-US') : value.toFixed(2)}${unit ? ` ${unit}` : ''}`;
}

/** Numbers between 0 and 1 that are the same in every run. */
export function dice(seed = 1) {
  let state = seed;
  return () => {
    state = (state * 1_664_525 + 1_013_904_223) % 2 ** 32;
    return state / 2 ** 32;
  };
}

/** By how many percent the second of all pairs together is more than the first. */
const changeOf = (pairs) => {
  const [before, after] = [0, 1].map((at) => pairs.reduce((sum, pair) => sum + pair[at], 0));
  return (after / before - 1) * 100;
};
const percent = (value) => (value === null ? 'failed' : `${value < 0 ? '' : '+'}${value.toFixed(1)} %`);
const inWords = (value) => (value === Infinity ? 'failed' : value === null ? '' : value);
const cell = (value) => (/[",\n]/.test(String(value)) ? `"${String(value).replaceAll('"', '""')}"` : String(value));
const csv = (rows) => `${rows.map((row) => row.map(cell).join(',')).join('\n')}\n`;
const plain = (text) => String(text).replaceAll('|', '/').replaceAll('\n', ' ');

export class Figures {
  constructor() {
    this.rows = [];
    this.checks = [];
    this.notes = [];
    this.comparisons = [];
  }

  /** All samples of one kind. `size` says how much there was to work on, `program` whose they are, and `most` what 95 of 100
   *  may be at most. Without that they are only told. */
  times({ part, what, size = '', program = 'candidate', unit = 'ms', samples, most = null }) {
    this.rows.push({ part, what, size, program, unit, most, samples: [...samples] });
    return this.line(this.rows.at(-1));
  }

  /** Something that is read once, such as the size of a file. */
  value({ value, ...more }) {
    return this.times({ unit: '', ...more, samples: value === null ? [] : [value] });
  }

  /** What the second of two `programs` needs more than the first. `pairs` has what both needed for the same work, one right after
   *  the other, so that whatever else the computer did falls on both. It may be `most` percent. */
  compare({ part, what, size = '', programs, unit = 'ms', pairs, most = null }) {
    this.comparisons.push({ part, what, size, programs, unit, most, pairs: pairs.map((one) => [...one]) });
    return this.comparison(this.comparisons.at(-1));
  }

  /** The change, and between which values it is in 95 of 100 cases, from drawing the same pairs again and again. The limit is
   *  met or missed only when all of that is on one side of it. */
  comparison({ pairs, ...row }) {
    const isWhole = pairs.length > 0 && pairs.every((pair) => pair.every(Number.isFinite));
    if (!isWhole) return { ...row, pairs: pairs.length, change: null, from: null, until: null, met: row.most === null ? null : 'no' };
    const roll = dice();
    const drawn = Array.from({ length: 4000 }, () => changeOf(pairs.map(() => pairs[Math.floor(roll() * pairs.length)])));
    const [from, until] = [quantile(drawn, 0.025), quantile(drawn, 0.975)];
    const met = row.most === null ? null : until <= row.most ? 'yes' : from > row.most ? 'no' : 'unclear';
    return { ...row, pairs: pairs.length, change: changeOf(pairs), from, until, met };
  }

  /** Something that has to be true. */
  check(part, what, ok, why = null) {
    this.checks.push({ part, what, ok: Boolean(ok), why: ok ? null : why ?? 'no' });
    return Boolean(ok);
  }

  /** A sentence that belongs to the numbers of a part. */
  note(part, text) {
    this.notes.push({ part, text });
  }

  line({ samples, ...row }) {
    const p95 = quantile(samples, 0.95);
    return {
      ...row,
      samples: samples.length,
      failed: samples.filter((one) => one === Infinity).length,
      median: quantile(samples, 0.5), p95, p99: quantile(samples, 0.99), slowest: quantile(samples, 1),
      met: row.most === null ? null : p95 !== null && p95 <= row.most,
    };
  }

  lines() {
    return this.rows.map((row) => this.line(row));
  }

  isGood() {
    return this.lines().every((one) => one.met !== false) && this.checks.every((one) => one.ok)
      && this.comparisons.every((one) => this.comparison(one).met !== 'no');
  }

  /** The tables, a chapter for each part. */
  markdown() {
    const parts = [...new Set([...this.rows, ...this.comparisons, ...this.checks, ...this.notes].map((one) => one.part))];
    return parts.map((part) => {
      const lines = this.lines().filter((one) => one.part === part);
      const checks = new Map();
      for (const { what, ok, why } of this.checks.filter((one) => one.part === part)) {
        const one = checks.get(what) ?? { tried: 0, held: 0, why: null };
        checks.set(what, { tried: one.tried + 1, held: one.held + Number(ok), why: one.why ?? why });
      }
      const said = [`## ${part}`];
      for (const { text } of this.notes.filter((one) => one.part === part)) said.push(text);
      if (lines.length) {
        said.push([
          '| What | With | Program | Target (p95) | Median | p95 | p99 | Slowest | Samples | Failed | Met |',
          '|---|---|---|---|---|---|---|---|---|---|---|',
          ...lines.map((one) => `| ${[
            plain(one.what), plain(one.size), one.program, one.most === null ? '' : show(one.most, one.unit),
            ...[one.median, one.p95, one.p99, one.slowest].map((value) => show(value, one.unit)),
            one.samples, one.failed, one.met === null ? '' : one.met ? 'yes' : 'NO',
          ].join(' | ')} |`),
        ].join('\n'));
      }
      const compared = this.comparisons.filter((one) => one.part === part).map((one) => this.comparison(one));
      if (compared.length) {
        said.push([
          '| What it costs | With | Programs | Change | In 95 of 100 cases between | Limit | Pairs | Met |',
          '|---|---|---|---|---|---|---|---|',
          ...compared.map((one) => `| ${[
            plain(one.what), plain(one.size), one.programs.join(' to '), percent(one.change),
            one.change === null ? '' : `${percent(one.from)} and ${percent(one.until)}`, one.most === null ? '' : `${one.most} %`, one.pairs,
            one.met === 'no' ? 'NO' : one.met ?? '',
          ].join(' | ')} |`),
        ].join('\n'));
      }
      if (checks.size) {
        said.push([
          '| What has to be true | Held | For example |', '|---|---|---|',
          ...[...checks].map(([what, one]) => `| ${plain(what)} | ${one.held} of ${one.tried} | ${plain(one.why ?? '')} |`),
        ].join('\n'));
      }
      return said.join('\n\n');
    }).join('\n\n');
  }

  /** Writes all of it to `folder`: for people, for a spreadsheet and for programs. */
  save(folder, about) {
    fs.mkdirSync(folder, { recursive: true });
    const put = (name, text) => fs.writeFileSync(path.join(folder, name), text);
    const kept = { about, rows: this.rows, comparisons: this.comparisons, checks: this.checks, notes: this.notes };
    put('figures.json', `${JSON.stringify(kept, (key, value) => (value === Infinity ? 'failed' : value))}\n`);
    put('figures.csv', csv([
      ['part', 'what', 'size', 'program', 'unit', 'samples', 'failed', 'median', 'p95', 'p99', 'slowest', 'target', 'met'],
      ...this.lines().map((one) => [
        one.part, one.what, one.size, one.program, one.unit, one.samples, one.failed,
        ...[one.median, one.p95, one.p99, one.slowest, one.most].map(inWords), one.met === null ? '' : one.met ? 'yes' : 'no',
      ]),
    ]));
    put('samples.csv', csv([
      ['part', 'what', 'size', 'program', 'unit', 'nth', 'value'],
      ...this.rows.flatMap(({ part, what, size, program, unit, samples }) => samples.map((value, nth) => [part, what, size, program, unit, nth + 1, inWords(value)])),
    ]));
    if (this.comparisons.length) {
      put('comparisons.csv', csv([
        ['part', 'what', 'size', 'before', 'after', 'pairs', 'change', 'from', 'until', 'limit', 'met'],
        ...this.comparisons.map((row) => this.comparison(row)).map((one) => [
          one.part, one.what, one.size, ...one.programs, one.pairs, ...[one.change, one.from, one.until].map((value) => (value === null ? 'failed' : Number(value.toFixed(3)))),
          one.most ?? '', one.met ?? '',
        ]),
      ]));
    }
    put('report.md', `${this.markdown()}\n`);
  }
}
