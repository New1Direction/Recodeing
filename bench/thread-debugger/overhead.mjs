// What the recording costs an agent, and what somebody costs it who looks on. The model answers at once, so what is left between
// one of its answers and the next request is Recodeing's own time and that of the tools. The programs take turns after every
// message, so whatever else the computer does falls on all of them.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { sleep, startChrome } from '../two-chats/chrome.mjs';
import { startModel } from '../two-chats/model.mjs';
import { Person } from '../two-chats/person.mjs';
import { quantile } from '../two-chats/report.mjs';
import { freshFolder } from '../two-chats/setup.mjs';
import { DISCOUNT, TAX, change, discount, read, run } from './shop.mjs';
import { Stage, firstCommit } from './stage.mjs';
import { TASK, createStory, writeShop } from './story.mjs';

const QUICK = 'Quick work, please';
const AT_ONCE = { size: 4000, gap: 0 };
/** The most that the recording may cost, and somebody who looks on, in percent. */
const CLOSED = 1;
const OPEN = 3;

/** A read, a change and a command, again and again, as quick as they can be asked for. */
function quickWork(rounds) {
  const calls = (nth) => {
    if (nth === 0) return read(DISCOUNT);
    if (nth % 3 === 0) return read(TAX);
    if (nth % 3 === 2) return run('true');
    const [from, to] = Math.floor(nth / 3) % 2 ? ['floor', 'round'] : ['round', 'floor'];
    return change(DISCOUNT, discount(from), discount(to));
  };
  // It ends as it began, so every message finds the same files.
  const all = rounds - (rounds % 6);
  return ({ steps }) => (steps < all ? { pace: AT_ONCE, say: `Round ${steps + 1}.`, call: [calls(steps)] } : { pace: AT_ONCE, say: 'That was all.' });
}
const KINDS = ['reads a file', 'changes a file', 'runs a command'];

/** What the model does here: quick work, or the shop's story at the pace of a quick real model. */
const scriptOf = (rounds) => {
  const [quick, story] = [quickWork(rounds), createStory()];
  return (asked) => (asked.last.startsWith(QUICK) ? quick(asked) : story(asked));
};

/** The programs: the one from before, and this one without and with the debugger open. */
const waysOf = ({ recode, base }) => [
  ...(base ? [{ program: 'before', recode: base, isOpen: false }] : []),
  { program: 'closed', recode, isOpen: false },
  { program: 'open', recode, isOpen: true },
];

/** The order of the `nth` turn, in which each way is first, second and third equally often. */
const turned = (ways, nth) => ways.map((_, at) => ways[(at + nth) % ways.length]);

/** Has the agent of `one` do what `text` says in a new chat, and gives the requests of that. */
async function does(one, text, isFirst) {
  const { person, stage: { model } } = one;
  if (!isFirst) await person.newChat();
  const from = model.requests.length;
  await person.focusBox();
  await person.type(text, 0);
  await person.tab.press('Enter');
  const isOver = () => model.requests.length > from && model.requests.slice(from).every((request) => request.done) && model.requests.at(-1).calls === 0;
  for (const end = Date.now() + 120_000; !isOver(); await sleep(20)) if (Date.now() > end) throw new Error(`"${text}" did not end`);
  await sleep(300);
  return model.requests.slice(from);
}

/** The time between each answer and the request that came after it. */
const between = (requests) => requests.slice(1).map((request, at) => request.at - requests[at].endedAt);
const sum = (list) => list.reduce((all, one) => all + one, 0);

/** Work in the dashboard, in a project with `files` files that nobody needs. */
async function inTheDashboard({ figures, work, out, say, files, rounds, turns, programs }) {
  const part = 'What it costs an agent';
  const size = `${(files + 7).toLocaleString('en-US')} files`;
  const chrome = await startChrome({ folder: out });
  const ways = waysOf(programs);
  try {
    for (const [nth, way] of ways.entries()) {
      way.stage = await Stage.set({ recode: way.recode, folder: path.join(work, `cost-${nth}`), files, script: scriptOf(rounds) });
      way.person = await Person.at(chrome, way.stage.dashboard.url);
      if (way.isOpen) await way.person.openDebugger();
      Object.assign(way, { own: [], kinds: KINDS.map(() => []), first: [], whole: [] });
      // The first time everything is read from the disk.
      await does(way, QUICK, true);
    }
    for (let nth = 0; nth < turns; nth += 1) {
      for (const way of turned(ways, nth)) {
        const requests = await does(way, QUICK);
        const times = between(requests);
        way.own.push(sum(times));
        times.forEach((time, at) => way.kinds[at % 3].push(time));
      }
    }
    // The same at the pace of a quick real model, from the first request to the end of the last answer.
    if (files < 1000) {
      for (let nth = 0; nth < turns; nth += 1) {
        for (const way of turned(ways, nth)) {
          const requests = await does(way, TASK);
          way.whole.push(requests.at(-1).endedAt - requests[0].at);
        }
      }
    }
  } finally {
    for (const { stage } of ways) await stage?.stop();
    await chrome.stop();
  }
  for (const { program, kinds } of ways) {
    KINDS.forEach((kind, at) => figures.times({ part, what: `From an answer to the next request, when it ${kind}`, size, program, samples: kinds[at] }));
  }
  const compare = (from, to, key, what, most) => {
    const [before, after] = [from, to].map((name) => ways.find((way) => way.program === name));
    if (!before || !after[key].length) return;
    const told = figures.compare({ part, what, size, programs: [from, to], pairs: before[key].map((value, at) => [value, after[key][at]]), most });
    say(`  ${size}, ${from} to ${to}: ${what}: ${told.change?.toFixed(2)} % (${told.from?.toFixed(2)} to ${told.until?.toFixed(2)})`);
  };
  for (const [key, what] of [['own', "The agent's own time, with a model that answers at once"], ['whole', 'A whole turn, with a model that writes 900 letters a second']]) {
    compare('before', 'closed', key, what, CLOSED);
    compare('before', 'open', key, what, OPEN);
    compare('closed', 'open', key, what, null);
  }
}

/** Runs one turn from the command line and gives what the system says that it took. */
async function fromTheTerminal({ recode, folder, model, rounds }) {
  const inside = (name) => path.join(folder, name);
  const env = {
    PATH: process.env.PATH, LANG: 'en_US.UTF-8', USER: 'someone', HOME: inside('home'), RECODE_HOME: inside('recode-home'), TMPDIR: inside('tmp'),
    ANTHROPIC_BASE_URL: model.url, ANTHROPIC_API_KEY: 'not-a-real-key',
  };
  const isMac = process.platform === 'darwin';
  const words = [recode, '-p', `${QUICK}, ${rounds} rounds`, '--provider', 'anthropic', '--model', 'claude-sonnet-5-5'];
  const begun = performance.now();
  const child = spawn(...(isMac ? ['/usr/bin/time', ['-l', ...words]] : [words[0], words.slice(1)]), { cwd: inside('project'), env, stdio: ['ignore', 'ignore', 'pipe'] });
  let said = '';
  child.stderr.on('data', (piece) => { said += piece; });
  const code = await new Promise((resolve) => child.once('close', resolve));
  if (code !== 0) throw new Error(`recode ended with ${code}: ${said.slice(0, 400)}`);
  const of = (name) => Number(said.match(new RegExp(`(\\d+)\\s+${name}`))?.[1] ?? NaN);
  return { ms: performance.now() - begun, instructions: of('instructions retired') / 1e6, peak: of('peak memory footprint') };
}

/** A program that starts, does its work and ends: also what the recording costs only once. */
async function terminal({ figures, work, say, turns, programs }) {
  const part = 'What it costs from the command line';
  const ways = waysOf(programs).filter((way) => !way.isOpen);
  for (const rounds of [6, 36]) {
    const model = await startModel(quickWork(rounds));
    try {
      for (const [nth, way] of ways.entries()) {
        way.folder = freshFolder(path.join(work, `terminal-${nth}`));
        for (const name of ['project', 'home', 'recode-home', 'tmp']) fs.mkdirSync(path.join(way.folder, name));
        writeShop(path.join(way.folder, 'project'), 40);
        firstCommit(path.join(way.folder, 'project'));
        way.said = [];
        await fromTheTerminal({ ...way, model, rounds });
      }
      for (let nth = 0; nth < turns; nth += 1) for (const way of turned(ways, nth)) way.said.push(await fromTheTerminal({ ...way, model, rounds }));
    } finally {
      await model.stop();
    }
    const size = `${rounds} rounds of tools`;
    for (const { program, said } of ways) {
      figures.times({ part, what: 'From its start to its end', size, program, samples: said.map((one) => one.ms) });
      figures.times({ part, what: 'Instructions, in millions', size, program, unit: '', samples: said.map((one) => one.instructions).filter(Number.isFinite) });
      figures.times({ part, what: 'The most memory it held', size, program, unit: 'bytes', samples: said.map((one) => one.peak).filter(Number.isFinite) });
    }
    const [before, closed] = ways;
    if (!closed) continue;
    for (const [key, what] of [['ms', 'From its start to its end'], ['instructions', 'Instructions'], ['peak', 'The most memory it held']]) {
      if (!before.said.every((one) => Number.isFinite(one[key]))) continue;
      const told = figures.compare({ part, what, size, programs: ['before', 'closed'], pairs: before.said.map((one, at) => [one[key], closed.said[at][key]]), most: key === 'peak' ? null : CLOSED });
      say(`  ${size}: ${what}: ${told.change.toFixed(2)} % (${told.from.toFixed(2)} to ${told.until.toFixed(2)}), median ${quantile(closed.said.map((one) => one[key]), 0.5).toFixed(1)}`);
    }
  }
}

export async function overhead({ figures, work, out, say, isQuick, ...programs }) {
  if (!programs.base) figures.note('What it costs an agent', 'Without `--base` there is nothing to compare with.');
  for (const files of isQuick ? [40] : [40, 1_000, 10_000]) {
    await inTheDashboard({ figures, work, out, say, files, programs, rounds: isQuick ? 12 : 36, turns: isQuick ? 3 : files > 5_000 ? 9 : 18 });
  }
  await terminal({ figures, work, say, programs, turns: isQuick ? 4 : 30 });
}
