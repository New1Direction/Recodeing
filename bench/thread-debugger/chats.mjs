// How the page feels while agents write, with the debugger closed and with it open above the chat: the two-chats story, eight
// open chats, an answer that does not want to end, and twenty minutes of work.
import path from 'node:path';
import { sleep, startChrome } from '../two-chats/chrome.mjs';
import { clock, startModel } from '../two-chats/model.mjs';
import { Notes } from '../two-chats/notes.mjs';
import { Person } from '../two-chats/person.mjs';
import { playStory } from '../two-chats/play.mjs';
import { TARGETS, memoryVerdict } from '../two-chats/report.mjs';
import { createScript, questionFor, taskFor } from '../two-chats/script.mjs';
import { freshFolder, startDashboard } from '../two-chats/setup.mjs';
import { dice } from './figures.mjs';
import { Look } from './look.mjs';
import { NAVIGATION, footprint } from './server.mjs';
import { asker } from './stage.mjs';

const TWO_FRAMES = 1000 / 30;

/** The programs, and whether the debugger is open. They take turns, so that a slow moment falls on each of them. */
const waysOf = ({ recode, base }) => [
  ...(base ? [{ program: 'before', recode: base, isOpen: false }] : []),
  { program: 'closed', recode, isOpen: false },
  { program: 'open', recode, isOpen: true },
];

const openIt = (person) => person.openDebugger();

/** What did not hold in a story, as checks of `part`. */
function keep(figures, part, program, checks) {
  for (const { part: round, what, ok, why } of checks) figures.check(part, `${program}: ${what}`, ok, `${round}: ${why}`);
}

/** The two-chats story, each way in turn. All that a person can do there has to hold with the debugger open as well. */
export async function story({ figures, work, out, say, isQuick, ...programs }) {
  const part = 'Two chats at once';
  const all = new Map(waysOf(programs).map((way) => [way.program, Object.fromEntries(TARGETS.map(([key]) => [key, []]))]));
  const chrome = await startChrome({ folder: out });
  try {
    for (let turn = 0; turn < (isQuick ? 1 : 3); turn += 1) {
      for (const { program, recode, isOpen } of waysOf(programs)) {
        const notes = new Notes({ tell: say });
        const played = await playStory({ chrome, recode, work: path.join(work, 'story'), notes, rounds: isQuick ? 2 : 6, before: isOpen ? openIt : null });
        const samples = played.story.samples();
        for (const [key] of TARGETS) all.get(program)[key].push(...samples[key]);
        keep(figures, part, program, notes.checks);
        say(`  ${program}: ${notes.checks.filter((one) => one.ok).length} of ${notes.checks.length} held`);
      }
    }
  } finally {
    await chrome.stop();
  }
  for (const [key, what, most] of TARGETS) {
    for (const [program, samples] of all) figures.times({ part, what, program, samples: samples[key], most });
  }
}

/** The same story for twenty minutes with the debugger open. Its memory has to level off, and the end has to be as quick. */
export async function sustained({ figures, recode, work, out, say, isQuick }) {
  const part = 'Twenty minutes with the debugger open';
  const chrome = await startChrome({ folder: out });
  try {
    const notes = new Notes({ tell: say });
    const { story: played, readings } = await playStory({ chrome, recode, work: path.join(work, 'story'), notes, minutes: isQuick ? 2 : 20, before: openIt, say });
    keep(figures, part, 'open', notes.checks);
    const late = readings[Math.floor(readings.length * 0.75) - 1]?.at ?? 0;
    for (const [when, samples] of [['all of it', played.samples()], ['the last quarter', played.samples(late)]]) {
      for (const [key, what, most] of TARGETS) figures.times({ part, what, size: when, program: 'open', samples: samples[key], most });
    }
    figures.value({ part, what: 'Rounds of the story', program: 'open', value: readings.length });
    for (const line of memoryVerdict(readings, 2)) {
      figures.check(part, `${line.what}: it levels off`, line.level === true, line.level === null ? 'too few rounds to say so' : `${line.before} became ${line.after}`);
      figures.note(part, `${line.what}: ${line.first} after the first round, ${line.highest} at most, ${line.last} at the end.`);
    }
  } finally {
    await chrome.stop();
  }
}

/** Gives `work` a dashboard with a page and the two-chats model, whose long answers have `length` letters. */
async function withPage({ chrome, recode, folder, length, pace, isOpen, flags }, work) {
  let script;
  const model = await startModel((asked) => script(asked));
  const dashboard = await startDashboard({ recode, folder: freshFolder(folder), model, flags });
  try {
    script = createScript({ project: dashboard.project, ...(length && { lengths: { answer: length, second: length } }), ...(pace && { pace }) });
    const person = await Person.at(chrome, dashboard.url);
    if (isOpen) await person.openDebugger();
    await work({ person, model, dashboard });
    if (person.tab.problems.length) throw new Error(`the page: ${person.tab.problems[0]}`);
    await person.tab.close();
  } finally {
    await dashboard.stop();
    await model.stop();
  }
}

/** Types into the box and gives how long each letter took until it was there. A letter that was lost has failed. When new text was seen
 *  meanwhile is added to `noted`. */
async function typing(person, noted = []) {
  await person.focusBox();
  await person.type('and more of it', 60);
  await sleep(120);
  const { keys, lost, texts } = await person.tab.run(() => window.__goal.take());
  noted.push(...texts);
  await person.emptyBox();
  return [...keys.map((one) => (one.shown ? one.ms : Infinity)), ...Array(lost).fill(Infinity)];
}

/** Eight open chats, as many of them at work as may work at once: going from one to the other, and typing meanwhile. */
export async function eight({ figures, work, out, isQuick, ...programs }) {
  const part = 'Eight open chats';
  const chrome = await startChrome({ folder: out });
  try {
    for (const { program, recode, isOpen } of waysOf(programs)) {
      await withPage({ chrome, recode, isOpen, folder: path.join(work, 'eight'), length: isQuick ? 12_000 : 60_000 }, async ({ person, model, dashboard }) => {
        const { tab } = person;
        const look = new Look(asker(dashboard.url), tab);
        await tab.run(() => window.__goal.watch(true));
        const chats = Array.from({ length: 8 }, (_, nth) => (nth % 2 ? questionFor : taskFor)(200 + nth));
        for (const [nth, text] of chats.entries()) {
          if (nth) await person.newChat();
          await person.focusBox();
          await person.type(text, 4);
          await person.send(text);
        }
        const roll = dice(5);
        const [back, letters] = [[], []];
        let at = chats.length - 1;
        const wasWriting = [];
        for (let nth = 0; nth < (isQuick ? 8 : 60); nth += 1) {
          at = (at + 1 + Math.floor(roll() * (chats.length - 1))) % chats.length;
          const first = chats[at];
          const seen = await person.openChat(first.slice(0, 20), { draft: '', ...(model.newest(first, clock() - 60) && { sees: model.newest(first, clock() - 60) }) }, 3000);
          back.push(seen.ok ? seen.ms : Infinity);
          figures.check(part, `${program}: the chat that was chosen is there, with all its text`, seen.ok, seen.why);
          wasWriting.push(chats.filter((one) => model.writing(one)).length);
          if (nth % 4 === 0) letters.push(...await typing(person));
          if (isOpen) {
            const its = await look.isAbout(await tab.until(() => stateOf(shown).takeId, 2000));
            figures.check(part, 'open: the debugger shows the steps of the chat on the screen', its.ok, its.why);
          }
        }
        figures.times({ part, what: 'An open chat is back and can be used, after a click on it', program, samples: back, most: NAVIGATION });
        figures.times({ part, what: 'A typed letter is on the screen', program, samples: letters, most: TWO_FRAMES });
        figures.times({ part, what: 'Agents that wrote at that moment', program, unit: '', samples: wasWriting });
        figures.value({ part, what: 'The memory of the dashboard', program, unit: 'bytes', value: footprint(dashboard.pid) });
      });
    }
  } finally {
    await chrome.stop();
  }
}

/** One answer of 400,000 letters: whether new text and typed letters are as quick at its end as at its beginning. */
export async function longAnswers({ figures, work, out, isQuick, ...programs }) {
  const part = 'A very long answer';
  const length = isQuick ? 60_000 : 400_000;
  const chrome = await startChrome({ folder: out });
  try {
    for (const { program, recode, isOpen } of waysOf(programs)) {
      await withPage({ chrome, recode, isOpen, folder: path.join(work, 'long-answer'), length, pace: { size: 60, gap: 16 } }, async ({ person, model }) => {
        const text = taskFor(300);
        await person.focusBox();
        await person.type(text, 4);
        await person.tab.run(() => window.__goal.watch(true));
        await person.send(text);
        const answer = () => model.requests.find((one) => one.first === text && one.whole.length > 5000);
        for (let wait = 0; wait < 400 && !answer(); wait += 1) await sleep(50);
        const parts = { 'its first third': [[], []], 'its last third': [[], []] };
        const noted = [];
        while (answer() && !answer().done) {
          const share = answer().said.length / answer().whole.length;
          const letters = await typing(person, noted);
          if (share < 1 / 3) parts['its first third'][0].push(...letters);
          if (share > 2 / 3) parts['its last third'][0].push(...letters);
        }
        await sleep(400);
        noted.push(...(await person.tab.run(() => window.__goal.take())).texts);
        const seen = noted.map(({ number, at }) => ({ number, at: at - person.ahead })).sort((one, other) => one.at - other.at);
        const mine = [...model.written].filter(([, { entry }]) => entry === answer());
        for (const [nth, [number, { at }]] of mine.entries()) {
          const place = nth / mine.length;
          const name = place < 1 / 3 ? 'its first third' : place > 2 / 3 ? 'its last third' : null;
          const first = seen.find((one) => one.at >= at && one.number >= number);
          if (name) parts[name][1].push(first ? first.at - at : Infinity);
        }
        for (const [size, [letters, texts]] of Object.entries(parts)) {
          figures.times({ part, what: 'A typed letter is on the screen', size, program, samples: letters, most: TWO_FRAMES });
          figures.times({ part, what: 'New text is on the screen', size, program, samples: texts, most: NAVIGATION });
        }
        const there = await person.tab.run(() => window.__goal.citations().length);
        figures.check(part, `${program}: all of the answer is in the chat`, there === model.numbers(answer().whole).length, `${there} of ${model.numbers(answer().whole).length} sentences`);
      });
    }
  } finally {
    await chrome.stop();
  }
}
