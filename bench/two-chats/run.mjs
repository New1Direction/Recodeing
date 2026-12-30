#!/usr/bin/env node
// Plays the two-chats story on a real `recode dashboard` in a real browser, and says whether it was fast and right.
// Run it with --help for the options, and read README.md for what it does not show.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { playCases } from './cases.mjs';
import { startChrome } from './chrome.mjs';
import { Story } from './goal.mjs';
import { startModel } from './model.mjs';
import { Notes } from './notes.mjs';
import { Person } from './person.mjs';
import { browsersOwnClock, busyShare, checksTable, judge, memoryTable, memoryVerdict, tally, timesTable } from './report.mjs';
import { createScript } from './script.mjs';
import { freshFolder, kind, processesBelow, startDashboard } from './setup.mjs';

const HELP = `node bench/two-chats/run.mjs [options]

  --recode PATH   the program to test (target/release/recode, or RECODE_BIN)
  --rounds N      how often the story is played (6)
  --minutes N     play the story for this long instead
  --plain-folder  play in a folder without a Git repository
  --one-chat      leave the second chat out, to see what one agent on its own feels like
  --only WHAT     "story", "cases", or words from the name of a case; without it, the story and then all cases
  --pictures      save a picture of the page whenever a check fails
  --out DIR       where the results go (a new folder in the temporary folder)
  --work DIR      where the project and its home are made, always the same place (recode-two-chats in /tmp)
`;

const { values: asked } = parseArgs({
  options: {
    recode: { type: 'string' }, rounds: { type: 'string', default: '6' }, minutes: { type: 'string' },
    'one-chat': { type: 'boolean' }, 'plain-folder': { type: 'boolean' }, only: { type: 'string' }, pictures: { type: 'boolean' },
    out: { type: 'string' }, work: { type: 'string' }, help: { type: 'boolean' },
  },
});
if (asked.help) {
  process.stdout.write(HELP);
  process.exit(0);
}
kind.hasRepository = !asked['plain-folder'];
const recode = path.resolve(asked.recode ?? process.env.RECODE_BIN ?? 'target/release/recode');
const out = path.resolve(asked.out ?? fs.mkdtempSync(path.join(os.tmpdir(), 'recode-two-chats-result-')));
const work = path.resolve(asked.work ?? path.join(fs.realpathSync('/tmp'), 'recode-two-chats'));
fs.mkdirSync(out, { recursive: true });
const say = (text) => process.stdout.write(`${text}\n`);
const notes = new Notes({ tell: say, pictures: asked.pictures ? out : null });

/** How much memory the page and the programs hold. */
async function memory(chrome, tab, dashboard) {
  await tab.send('HeapProfiler.collectGarbage');
  const { metrics } = await tab.send('Performance.getMetrics');
  const of = (name) => metrics.find((one) => one.name === name)?.value ?? 0;
  const { processInfo } = await chrome.wire.send('SystemInfo.getProcessInfo');
  const pids = processInfo.filter((one) => one.type === 'renderer').map((one) => one.id);
  const kilobytes = (list) => {
    if (list.length === 0) return 0;
    const said = execFileSync('ps', ['-o', 'rss=', '-p', list.join(',')], { encoding: 'utf8' });
    return said.trim().split('\n').reduce((sum, one) => sum + Number(one), 0);
  };
  const agents = processesBelow(dashboard.pid);
  return {
    at: Date.now(), heap: of('JSHeapUsedSize'), nodes: of('Nodes'), busy: of('TaskDuration'),
    renderer: kilobytes(pids) * 1024, dashboard: kilobytes([dashboard.pid]) * 1024,
    agents: agents.reduce((sum, one) => sum + one.rss * 1024, 0), running: agents.length,
  };
}

/** Plays the story round after round on one dashboard. */
async function playStory(chrome) {
  let script;
  const model = await startModel((one) => script(one));
  const dashboard = await startDashboard({ recode, folder: freshFolder(work), model });
  script = createScript({ project: dashboard.project });
  const readings = [];
  let story;
  try {
    const person = await Person.at(chrome, dashboard.url);
    story = new Story({ person, model, notes, alone: asked['one-chat'] });
    const begun = Date.now();
    const goesOn = (round) => (asked.minutes ? Date.now() - begun < Number(asked.minutes) * 60_000 : round <= Number(asked.rounds));
    for (let round = 1; goesOn(round); round += 1) {
      await story.play(round);
      readings.push(await memory(chrome, person.tab, dashboard));
      const now = readings[readings.length - 1];
      const mine = notes.checks.filter((one) => one.part === `round ${round}`);
      say(`round ${round}: ${mine.filter((one) => one.ok).length} of ${mine.length} held; page ${(now.heap / 1048576).toFixed(1)} MB, ${now.running} programs`);
    }
    notes.part = 'the end of the story';
    await story.step('the page has no errors', () => (person.tab.problems.length === 0 ? { ok: true } : { ok: false, why: person.tab.problems[0] }));
    await story.step('no request had a broken history', () => (model.refused.length === 0 ? { ok: true } : { ok: false, why: model.refused[0] }));
    await person.tab.close();
  } finally {
    const { left, late, ms } = await dashboard.stop();
    await notes.step('Ctrl-C ends every program', () => (left.length === 0 && !late ? { ok: true, ms } : { ok: false, why: `${left.length} programs were left` }));
    await model.stop();
  }
  return { story, readings };
}

const about = {
  program: recode,
  version: execFileSync(recode, ['--version'], { encoding: 'utf8' }).trim(),
  machine: `${os.cpus()[0].model}, ${os.cpus().length} cores, ${Math.round(os.totalmem() / 1024 ** 3)} GB, ${os.type()} ${os.release()}`,
  started: new Date().toISOString(),
  load: os.loadavg().map((one) => one.toFixed(1)).join(' '),
};
say(`${about.version} on ${about.machine}, load ${about.load}`);

const withStory = !asked.only || asked.only === 'story';
const withCases = asked.only !== 'story' && !asked['one-chat'];
const page = process.env.RECODE_UI_DIR ? `The page came from ${process.env.RECODE_UI_DIR}, not from the program.` : '';
const parts = [
  `# Two chats at once: ${about.version}`,
  ...(page ? [page] : []),
  `Browser timing in headless Chrome, on ${about.machine}. Started ${about.started}, load ${about.load}.`,
];
const kept = { about };
let good = true;
const chrome = await startChrome({ folder: out });
try {
  if (withStory) {
    const { story, readings } = await playStory(chrome);
    const lines = judge(story.samples(), asked['one-chat']);
    const verdict = memoryVerdict(readings, asked['one-chat'] ? 1 : 2);
    const also = [browsersOwnClock(story.noted), busyShare(readings)].filter(Boolean).join(' ');
    parts.push(`## The story, ${readings.length} rounds`, timesTable(lines), also, checksTable(tally(notes.checks)), memoryTable(verdict));
    // Whether it is still as fast at the end of a long run.
    const last = readings[Math.floor(readings.length * 0.75) - 1]?.at;
    if (asked.minutes && last) {
      const late = judge(story.samples(last), asked['one-chat']);
      parts.push('### Only the last quarter of the time', timesTable(late));
      good &&= late.every((one) => !one.counts || one.met);
    }
    good &&= lines.every((one) => !one.counts || one.met) && verdict.every((one) => one.level !== false);
    Object.assign(kept, { samples: story.samples(), readings, noted: story.noted, screen: story.screen });
  }
  if (withCases) {
    const before = notes.checks.length;
    await playCases({ recode, chrome, work, notes, only: asked.only && asked.only !== 'cases' ? asked.only : '' });
    const checks = notes.checks.slice(before).map((one) => ({ ...one, what: `${one.part}: ${one.what}` }));
    parts.push('## Around the story', checksTable(tally(checks)));
  }
} finally {
  await chrome.stop();
}
good &&= notes.checks.every((one) => one.ok);
const report = `${parts.join('\n\n')}\n`;
fs.writeFileSync(path.join(out, 'report.md'), report);
fs.writeFileSync(path.join(out, 'result.json'), JSON.stringify({ ...kept, checks: notes.checks }, (key, value) => (value === Infinity ? 'failed' : value)));
say(`\n${report}\nWritten to ${out}`);
say(good ? 'Everything held.' : 'NOT everything held.');
process.exit(good ? 0 : 1);
