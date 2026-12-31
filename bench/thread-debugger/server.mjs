// What the server needs for a very long chat: until its steps can be looked at, for each kind of question, and on the disk.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { sleep } from '../two-chats/chrome.mjs';
import { dice } from './figures.mjs';

const WRONG = { states: ['failed', 'unknown'] };
const S = 1_000_000;
/** The most that 95 of 100 questions may take which stand between a press and what is seen. */
export const NAVIGATION = 50;

/** The memory that a program holds and that is its own, in bytes. */
export function footprint(pid) {
  try {
    const said = execFileSync('/usr/bin/footprint', [String(pid)], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] });
    const [, size, unit] = said.match(/phys_footprint: ([\d.]+) (KB|MB|GB)/);
    return Number(size) * { KB: 2 ** 10, MB: 2 ** 20, GB: 2 ** 30 }[unit];
  } catch {
    return Number(execFileSync('ps', ['-o', 'rss=', '-p', String(pid)], { encoding: 'utf8' })) * 1024;
  }
}

/** Reads the steps of a chat for the first time, as the page does it: it asks for the chat and then follows the news. Gives how
 *  long the first answer took, and how long it was until everything had been read. */
async function readItAll(stage, take) {
  const begun = performance.now();
  await stage.get(`/api/debugger/threads/${take}/window?most=600`);
  const first = performance.now() - begun;
  const ended = new AbortController();
  const line = await fetch(`${stage.base}/api/debugger/threads/${take}/live`, { headers: { authorization: `Bearer ${stage.token}` }, signal: ended.signal });
  let rest = '';
  try {
    for await (const part of line.body.pipeThrough(new TextDecoderStream())) {
      rest += part;
      const said = rest.split('\n\n');
      rest = said.pop();
      const news = said.flatMap((one) => one.split('\n').filter((text) => text.startsWith('data:')).map((text) => JSON.parse(text.slice(5))));
      if (news.at(-1)?.is_behind === false) break;
    }
  } finally {
    ended.abort();
  }
  return { first, whole: performance.now() - begun };
}

/** The questions that the page asks, each at a place that `roll` chooses in a chat with `count` steps between two times. */
function questions({ count, from, until, requests, failures }, roll) {
  const step = () => 1 + Math.floor(roll() * count);
  const time = () => Math.round(from + roll() * (until - from));
  const part = (share) => {
    const room = Math.round((until - from) * share);
    const begin = Math.round(from + roll() * (until - from - room));
    return `from=${begin}&until=${begin + room}`;
  };
  const of = (list) => list[Math.floor(roll() * list.length)];
  const filter = (one) => encodeURIComponent(JSON.stringify(one));
  return [
    ['The chat as a whole', () => '', NAVIGATION],
    ['Its timeline', () => '/window?most=150', NAVIGATION],
    ['A tenth of the timeline', () => `/window?most=600&${part(0.1)}`, NAVIGATION],
    ['A hundredth of it', () => `/window?most=600&${part(0.01)}`, NAVIGATION],
    ['A thousandth of it', () => `/window?most=600&${part(0.001)}`, NAVIGATION],
    ['A page of the list', () => `/events?after=${step()}&limit=200`, NAVIGATION],
    ['One step with its details', () => `/events/${step()}`, NAVIGATION],
    ['The step at a time', () => `/jump?time=${time()}&to=here`, NAVIGATION],
    ['The next failure', () => `/jump?from=${step()}&to=next_failure`, NAVIGATION],
    ['What a request carried', () => `/requests/${of(requests)}`, NAVIGATION],
    ['Its messages, a page', () => `/requests/${of(requests)}/messages?limit=50`, NAVIGATION],
    ['Where a failure came from', () => `/trail/${of(failures)}`, NAVIGATION],
    ['The failures, a page', () => `/events?after=${step()}&limit=200&filter=${filter(WRONG)}`, null],
    ['A word in all steps', () => `/events?limit=200&filter=${filter({ text: 'coupon' })}`, null],
    ['A word that is nowhere', () => `/events?limit=200&filter=${filter({ text: 'not a word in it' })}`, null],
    ['The problems, a page', () => '/findings', null],
    ['The sums of a hundredth', () => `/profile?${part(0.01)}`, null],
    ['The sums of a tenth', () => `/profile?${part(0.1)}`, null],
    ['The sums of all of it', () => '/profile', null],
  ];
}

/** Times every question about the chat `made`, `asks` times each. */
export async function askTheServer({ figures, stage, made, asks }) {
  const part = 'Long chats: what the server needs';
  const size = `${made.steps.toLocaleString('en-US')} steps`;
  const put = (what, samples, most = null) => figures.times({ part, what, size, samples, most });
  const { take } = made;
  const { first, whole } = await readItAll(stage, take);
  put('The first look ever, until something is there', [first]);
  put('The first look ever, until all of it is read', [whole]);
  const at = `/api/debugger/threads/${take}`;
  const { summary } = await stage.get(at);
  figures.check(part, 'it has every step that was written', summary.events === made.steps, `${summary.events} of ${made.steps}`);
  const some = async (filter) => (await stage.get(`${at}/events?limit=500&filter=${encodeURIComponent(JSON.stringify(filter))}`)).events.map((one) => one.id);
  const last = await stage.get(`${at}/events/${summary.events}`);
  const about = {
    count: summary.events, from: summary.busy[0][0], until: last.event.end ?? last.event.start,
    requests: await some({ kinds: ['request'] }), failures: await some(WRONG),
  };
  // The problems are looked for in steps too, once everything has been read.
  const begun = performance.now();
  while ((await stage.get(`${at}/findings`)).is_behind) await sleep(5);
  put('The first look for problems, until all of it is looked through', [performance.now() - begun]);
  const roll = dice();
  for (const [what, address, most] of questions(about, roll)) {
    const samples = [];
    // What is about all of a very long chat takes longer, and always the same.
    const times = most === null && made.steps > 50_000 ? Math.ceil(asks / 10) : asks;
    for (let nth = 0; nth < times; nth += 1) {
      const { code, ms, said } = await stage.call(at + address());
      // After the last failure there is none, and the answer is nothing.
      samples.push(code === 200 && said?.is_behind !== true ? ms : Infinity);
    }
    put(what, samples, most);
  }
  const sizeOf = (name) => {
    const file = path.join(stage.data, 'takes', take, name);
    return fs.existsSync(file) ? fs.statSync(file).size : 0;
  };
  for (const [what, name] of [['The recording on the disk', 'trace.jsonl'], ['The index beside it, which can be made again', 'index.db']]) {
    figures.value({ part, what, size, unit: 'bytes', value: sizeOf(name) });
  }
  figures.value({ part, what: 'The memory of the dashboard after that', size, unit: 'bytes', value: footprint(stage.dashboard.pid) });
  return { ...about, ms: whole, span: (about.until - about.from) / S };
}
