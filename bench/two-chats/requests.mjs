#!/usr/bin/env node
// Does the model get the same requests from two builds for the same work? A person does the same things on the page of
// each build, and what the model was sent is compared byte for byte: prompt, tools, results and order.
//
//   node bench/two-chats/requests.mjs --before OLD/recode --after NEW/recode
//
// The old build plays twice, to see what differs without any change. Stop is not part of the work: before this branch a
// stopped chat could not go on, so there is nothing to compare it with.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { sleep, startChrome } from './chrome.mjs';
import { startModel } from './model.mjs';
import { Person } from './person.mjs';
import { LIMITER, longAnswer } from './script.mjs';
import { freshFolder, startDashboard } from './setup.mjs';

const { values: asked } = parseArgs({
  options: { before: { type: 'string' }, after: { type: 'string' }, work: { type: 'string' }, out: { type: 'string' } },
});
if (!asked.before || !asked.after) {
  process.stderr.write('Usage: node bench/two-chats/requests.mjs --before OLD/recode --after NEW/recode [--work DIR] [--out DIR]\n');
  process.exit(2);
}
// Each build shows its own page.
delete process.env.RECODE_UI_DIR;
const work = path.resolve(asked.work ?? path.join(fs.realpathSync('/tmp'), 'recode-two-chats'));
const out = path.resolve(asked.out ?? fs.mkdtempSync(path.join(os.tmpdir(), 'recode-two-chats-requests-')));
fs.mkdirSync(out, { recursive: true });

const read = (name) => ({ name: 'read_file', input: { path: name } });
const run = (command) => ({ name: 'execute_command', input: { command } });
const patch = (from, to) => ({ name: 'patch', input: { dry_run: false, edits: [{ path: LIMITER, old_text: from, new_text: to }] } });
/** Long enough for the person to say something while it is written. */
const LONG_WAY = longAnswer(2600);

/** What the model answers, by how the last message starts. Nothing here depends on the time. */
const PLANS = {
  'Look at the project': [
    { think: 'First I have to know what is there.', say: 'I read it.', call: [read('package.json'), read(LIMITER)] },
    { say: 'One change.', call: [patch('// Lets each visitor through', '// Lets every visitor through')] },
    { say: 'And some commands.', call: [run('ls src/pages | wc -l'), run('git diff --stat'), run('cat no-such-file.txt'), run('seq 1 4000')] },
    { think: 'That was all of it.', say: 'The project is a small server.' },
  ],
  'Now the second step': [{ say: 'I look once more.', call: [run('git status --short')] }, { say: 'One file is changed.' }],
  'Take a long look': [{ say: LONG_WAY, call: [read('src/server.mjs')] }, { say: 'That was the long look.' }],
  'Keep the names': [{ say: `I keep them. ${LONG_WAY}`, call: [read('test/rate-limit.test.mjs')] }, { say: 'The names stay.' }],
  'Later, the documents': [{ say: 'I read them.', call: [read('README.md')] }, { say: 'They are right.' }],
  'What does the server': [{ think: 'The answer is in the code.', say: 'I look.', call: [read('src/server.mjs')] }, { say: 'It says 429.' }],
  'One more thing': [{ say: 'I check.', call: [run('git diff')] }, { say: 'It is as it should be.' }],
  'And one here': [{ say: 'I check that too.', call: [read('package.json')] }, { say: 'It is there.' }],
};

/** The person's work: two chats, a message in the middle of an answer, one for later, and back and forth. */
async function doTheWork(person, model) {
  const { tab } = person;
  const until = async (what, wanted, ms = 60_000) => {
    for (const end = Date.now() + ms; Date.now() < end; await sleep(25)) if (wanted()) return;
    throw new Error(`waited in vain until ${what}`);
  };
  const answers = (last) => model.requests.filter((one) => one.last.startsWith(last));
  /** The turn that `last` began, or that it came into, is over. */
  const over = async (last) => {
    await until(`"${last}" is answered`, () => answers(last).some((one) => one.done && one.calls === 0));
    await tab.until(() => ![...document.querySelectorAll('.typing-indicator')].some((one) => one.offsetParent), 10_000);
    await sleep(700);
  };
  const type = async (text) => {
    await person.focusBox();
    await person.type(text, 5);
    await sleep(80);
  };
  const say = async (text) => {
    await type(text);
    await tab.press('Enter');
  };
  const back = async (name) => {
    const { ok, why } = await person.openChat(name, {}, 5000);
    if (!ok && !why.startsWith('it is not in the list')) throw new Error(`${name}: ${why}`);
    // The old build starts an agent for the chat first.
    await sleep(1500);
    await person.waitForConnection();
  };

  await say('Look at the project, please.');
  await over('Look at the project');
  await say('Now the second step.');
  await over('Now the second step');
  await say('Take a long look at the server.');
  await until('the long look is being written', () => answers('Take a long look').some((one) => one.said.length > 400));
  await say('Keep the names as they are.');
  await until('the names are being written about', () => answers('Keep the names').some((one) => one.said.length > 400));
  await type('Later, the documents too.');
  await tab.clickAt(await tab.run(() => window.__goal.button('Later')));
  await over('Later, the documents');

  await person.newChat();
  await sleep(1500);
  await say('What does the server answer?');
  await over('What does the server');
  await back('Look at the project');
  await say('One more thing here.');
  await over('One more thing');
  await back('What does the server');
  await say('And one here.');
  await over('And one here');
}

async function play(chrome, recode) {
  const model = await startModel(({ last, steps }) => {
    const plan = PLANS[Object.keys(PLANS).find((start) => last.startsWith(start))];
    return { pace: { size: 16, gap: 25 }, ...(plan?.[Math.min(steps, plan.length - 1)] ?? { say: 'I do not know that.' }) };
  });
  const dashboard = await startDashboard({ recode, folder: freshFolder(work), model });
  try {
    const person = await Person.at(chrome, dashboard.url);
    await doTheWork(person, model);
    await person.tab.close();
  } finally {
    await dashboard.stop();
    await model.stop();
  }
  // Where the request goes is another port each time, and the names of conversations and of kept outputs are made up:
  // they are numbered here in the order in which they come.
  const said = ({ host, 'content-length': length, ...headers }) => headers;
  const names = new Map();
  const numbered = (name) => names.get(name) ?? names.set(name, `<name ${names.size + 1}>`).get(name);
  return model.requests.map(({ raw, headers, first, last, steps }) => ({
    first, last, steps, raw: raw.replace(/tk_[0-9a-z]{26}|cmd-\d{13}-[0-9a-f]{8}/g, numbered), headers: JSON.stringify(said(headers)),
  }));
}

/** The first place where two values differ, or null. */
function difference(one, two, where = '') {
  if (Object.is(one, two)) return null;
  if (typeof one !== 'object' || typeof two !== 'object' || !one || !two) {
    if (typeof one !== 'string' || typeof two !== 'string') return `${where}: ${JSON.stringify(one)} and ${JSON.stringify(two)}`.slice(0, 400);
    let at = 0;
    while (one[at] === two[at]) at += 1;
    const near = (text) => JSON.stringify(text.slice(Math.max(0, at - 40), at + 80));
    return `${where}, letter ${at}: ${near(one)} and ${near(two)}`;
  }
  for (const key of new Set([...Object.keys(one), ...Object.keys(two)])) {
    const found = difference(one[key], two[key], where ? `${where}.${key}` : key);
    if (found) return found;
  }
  return null;
}
const firstDifference = (one, two) => difference(JSON.parse(one), JSON.parse(two)) ?? 'the order of the fields';

/** What differs between two lists of requests, in words. */
function compare(one, two) {
  const wrong = [];
  if (one.length !== two.length) wrong.push(`${one.length} requests and ${two.length}`);
  for (let at = 0; at < Math.min(one.length, two.length); at += 1) {
    const name = `request ${at + 1} ("${one[at].last.slice(0, 24)}", step ${one[at].steps})`;
    if (one[at].raw !== two[at].raw) wrong.push(`${name}: ${firstDifference(one[at].raw, two[at].raw)}`);
    if (one[at].headers !== two[at].headers) wrong.push(`${name}, headers: ${firstDifference(one[at].headers, two[at].headers)}`);
  }
  return wrong;
}

const chrome = await startChrome({ folder: out });
const played = {};
try {
  for (const [name, recode] of [['before', asked.before], ['before-again', asked.before], ['after', asked.after]]) {
    played[name] = await play(chrome, path.resolve(recode));
    fs.writeFileSync(path.join(out, `${name}.json`), JSON.stringify(played[name].map((one) => ({ ...one, raw: JSON.parse(one.raw) })), null, 1));
    process.stdout.write(`${name}: ${played[name].length} requests, ${played[name].reduce((sum, one) => sum + one.raw.length, 0)} characters\n`);
  }
} finally {
  await chrome.stop();
}
const noise = compare(played.before, played['before-again']);
const changed = compare(played.before, played.after);
const list = (wrong) => (wrong.length === 0 ? 'the same, byte for byte' : `${wrong.length} differences\n${wrong.slice(0, 12).map((one) => `  ${one}`).join('\n')}`);
process.stdout.write(`\nThe old build twice: ${list(noise)}\nThe old build and the new one: ${list(changed)}\n\nWritten to ${out}\n`);
process.exit(changed.length === 0 ? 0 : 1);
