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
import { Notes } from './notes.mjs';
import { playStory } from './play.mjs';
import { browsersOwnClock, busyShare, checksTable, judge, memoryTable, memoryVerdict, tally, timesTable } from './report.mjs';
import { kind } from './setup.mjs';

const HELP = `node bench/two-chats/run.mjs [options]

  --recode PATH   the program to test (target/release/recode, or RECODE_BIN)
  --rounds N      how often the story is played (6)
  --minutes N     play the story for this long instead
  --plain-folder  play in a folder without a Git repository
  --one-chat      leave the second chat out, to see what one agent on its own feels like
  --debugger      play the story with the debugger open above the chat. One check fails then: the chat has so little room
                  that the notice of a file that another chat changed hides the newest text, which is right above it
  --only WHAT     "story", "cases", or words from the name of a case; without it, the story and then all cases
  --pictures      save a picture of the page whenever a check fails
  --out DIR       where the results go (a new folder in the temporary folder)
  --work DIR      where the project and its home are made, always the same place (recode-two-chats in /tmp)
`;

const { values: asked } = parseArgs({
  options: {
    recode: { type: 'string' }, rounds: { type: 'string', default: '6' }, minutes: { type: 'string' },
    'one-chat': { type: 'boolean' }, 'plain-folder': { type: 'boolean' }, debugger: { type: 'boolean' }, only: { type: 'string' }, pictures: { type: 'boolean' },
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
    const { story, readings } = await playStory({
      chrome, recode, work, notes, say, alone: asked['one-chat'], rounds: Number(asked.rounds), minutes: Number(asked.minutes ?? 0),
      before: asked.debugger ? (person) => person.openDebugger() : null,
    });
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
