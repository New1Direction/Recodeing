#!/usr/bin/env node
// Measures the Thread Debugger on a real `recode dashboard` in a real browser, and says whether it is fast and right. Run it with
// --help for the options, and read README.md for what it does not show.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { startChrome } from '../two-chats/chrome.mjs';
import { Figures } from './figures.mjs';
import { isQuiet, machine, pressure, program } from './machine.mjs';
import { makeMany } from './many.mjs';
import { useThePage } from './page.mjs';
import { askTheServer } from './server.mjs';
import { Stage } from './stage.mjs';

const HELP = `node bench/thread-debugger/run.mjs [options]

  --recode PATH   the program to test (target/release/recode, or RECODE_BIN)
  --only PARTS    some of the parts, with commas: PARTS_
  --quick         less of everything, to see whether it works. Such numbers are good for nothing else
  --steps LIST    how many steps the long chats have, with commas (1000,10000,100000,1000000)
  --out DIR       where the results go (a new folder in the temporary folder)
  --work DIR      where the projects are made, always the same place (recode-thread-debugger in /tmp)
`;

const { values: asked } = parseArgs({
  options: {
    recode: { type: 'string' }, only: { type: 'string' }, quick: { type: 'boolean' }, steps: { type: 'string' },
    out: { type: 'string' }, work: { type: 'string' }, help: { type: 'boolean' },
  },
});

/** Gives `work` a stage and a browser, and ends both whatever happens. */
async function onStage({ out, ...more }, work) {
  const chrome = await startChrome({ folder: out });
  try {
    const stage = await Stage.set(more);
    try {
      return await work(stage, chrome);
    } finally {
      await stage.stop();
    }
  } finally {
    await chrome.stop();
  }
}

/** Very long chats, made of the turns of one that was really had. */
function long({ figures, recode, work, out, isQuick }) {
  return onStage({ recode, folder: path.join(work, 'long'), out }, async (stage, chrome) => {
    const first = await chrome.open(stage.dashboard.url);
    await stage.isReady(first);
    const take = await stage.playAll(first);
    await first.close();
    const { left } = await stage.dashboard.stop();
    figures.check('Long chats: what the server needs', 'Ctrl-C ends every program', left.length === 0, `${left.length} were left`);
    const steps = asked.steps?.split(',').map(Number) ?? (isQuick ? [1_000, 10_000] : [1_000, 10_000, 100_000, 1_000_000]);
    // The turn in which a helper fails has many more names than the others, so the longest chat has it less often.
    const orderOf = (count) => (count > 500_000 ? [...Array(29).fill(0), 1] : [0, 0, 0, 1]);
    const all = steps.map((count) => makeMany({ data: stage.data, take, steps: count, name: `${count} steps`, order: orderOf(count) }));
    await stage.start();
    for (const made of all) {
      say(`  ${made.steps.toLocaleString('en-US')} steps in ${made.turns.toLocaleString('en-US')} turns`);
      await askTheServer({ figures, stage, made, asks: isQuick ? 20 : 200 });
      const tab = await chrome.open(stage.dashboard.url);
      await stage.isReady(tab);
      await useThePage({ figures, stage, tab, take: made.take, size: `${made.steps.toLocaleString('en-US')} steps`, rounds: isQuick ? 10 : 60 });
      figures.check('Long chats: what a person waits for', 'the page has no errors', tab.problems.length === 0, tab.problems[0]);
      await tab.close();
    }
  });
}

const PARTS = { long };

if (asked.help) {
  process.stdout.write(HELP.replace('PARTS_', Object.keys(PARTS).join(', ')));
  process.exit(0);
}
const say = (text) => process.stdout.write(`${text}\n`);
const recode = path.resolve(asked.recode ?? process.env.RECODE_BIN ?? 'target/release/recode');
const out = path.resolve(asked.out ?? fs.mkdtempSync(path.join(os.tmpdir(), 'recode-thread-debugger-result-')));
fs.mkdirSync(out, { recursive: true });
const work = path.resolve(asked.work ?? path.join(fs.realpathSync('/tmp'), 'recode-thread-debugger'));
const only = asked.only?.split(',') ?? Object.keys(PARTS);
const unknown = only.filter((name) => !PARTS[name]);
if (unknown.length) throw new Error(`there is no part ${unknown.join(', ')}`);

const about = { started: new Date().toISOString(), arguments: process.argv.slice(2), quick: Boolean(asked.quick), program: program(recode), machine: machine(), parts: {} };
say(`${about.program.version} on ${about.machine.chip}, ${about.machine.memory}, ${about.machine.system}`);
const figures = new Figures();
for (const name of only) {
  const before = pressure();
  const quiet = isQuiet(before);
  say(`${name}${quiet.ok ? '' : `: not quiet, ${quiet.why}`}`);
  const begun = performance.now();
  try {
    await PARTS[name]({ figures, recode, work, out, isQuick: Boolean(asked.quick) });
  } catch (error) {
    figures.check(name, 'this part could be measured to its end', false, error.stack);
    say(`  ${error.stack}`);
  }
  about.parts[name] = { seconds: Math.round((performance.now() - begun) / 1000), before, after: pressure(), was_quiet: quiet.ok };
  // What was measured so far is kept, whatever comes next.
  figures.save(out, about);
}
say(`\n${figures.markdown()}\n\nWritten to ${out}`);
say(figures.isGood() ? 'Everything held.' : 'NOT everything held.');
process.exit(figures.isGood() ? 0 : 1);
