// The things that go wrong around the story: a second tab, a reload, a line that drops, an approval that waits, two
// chats that change one file, and the end of the program. Each case has a dashboard of its own.
import fs from 'node:fs';
import path from 'node:path';
import { sleep } from './chrome.mjs';
import { clock, startModel } from './model.mjs';
import { Person } from './person.mjs';
import { createScript, FIXED_WINDOW, LIMITER, longAnswer, questionFor, taskFor } from './script.mjs';
import { freshFolder, isAlive, processesBelow, startCuttableLine, startDashboard } from './setup.mjs';

const LONG = 5000;
const finished = `perl -MTime::HiRes=time -e 'printf "finished at %.3f\\n", time * 1000'`;
const shell = (command, more = {}) => ({ name: 'execute_command', input: { command: `${command} && ${finished}`, ...more } });
const edit = (from, to) => ({ name: 'patch', input: { dry_run: false, edits: [{ path: LIMITER, old_text: from, new_text: to }] } });
const readLimiter = { name: 'read_file', input: { path: LIMITER } };
/** The whole file again, as the model read it at first. It would take away what was changed since. */
const rewrite = (from, to) => ({ name: 'write_file', input: { path: LIMITER, content: FIXED_WINDOW.replace(from, to) } });
/** What the last tool call gave back, as the model reads it. */
const lastResult = (body) => {
  const block = body.messages.at(-1).content.findLast?.((one) => one.type === 'tool_result');
  const text = typeof block?.content === 'string' ? block.content : (block?.content ?? []).map((one) => one.text ?? '').join('\n');
  return { text, isError: Boolean(block?.is_error) };
};

/** What the model does in these cases, by how the message starts. */
const plans = {
  'Slow check': ({ steps }) => (steps === 0
    ? { say: 'I run the slow check.', call: [shell('sleep 3')] }
    : { say: longAnswer(9000) }),
  'Very slow check': ({ steps }) => (steps === 0
    ? { say: 'I run the very slow check.', call: [shell('sleep 300')] }
    : { say: 'It is over.' }),
  'Outside': ({ steps }) => (steps === 0
    ? { say: 'That needs your yes.', call: [shell('echo ran >> outside.txt', { outside_sandbox: true })] }
    : { say: 'Thank you, it ran.' }),
  'Rename the first line': ({ steps, body }) => [
    { say: 'I read the file.', call: [readLimiter] },
    { say: 'I check something first.', call: [shell('sleep 6')] },
    { say: 'Now I write it with another first line.', call: [rewrite('// Lets each visitor through', '// Lets every visitor through')] },
    lastResult(body).isError
      ? { say: 'The file has changed. I read it again.', call: [readLimiter] }
      : { say: 'The first line is changed, over the other change.' },
    { say: 'Now again.', call: [edit('// Lets each visitor through', '// Lets every visitor through')] },
    { say: 'The first line is changed.' },
  ][Math.min(steps, 5)],
  'Change the last part': ({ steps }) => [
    { say: 'I read it.', call: [readLimiter] },
    { say: 'I change it.', call: [edit('return seen.size;', 'return seen.size; // how many visitors are known')] },
    { say: 'The last part is changed.' },
  ][Math.min(steps, 2)],
};

/** Everything that a case needs, and its end: nothing that it started may be left. */
class Stage {
  constructor(options) {
    Object.assign(this, options);
    this.people = [];
  }

  async open({ line = false } = {}) {
    let script;
    this.model = await startModel((asked) => script(asked));
    this.dashboard = await startDashboard({ recode: this.recode, folder: freshFolder(this.work), model: this.model });
    const story = createScript({ project: this.dashboard.project });
    script = (asked) => {
      const known = Object.keys(plans).find((start) => asked.last.startsWith(start));
      return known ? { pace: { size: 16, gap: 25 }, ...plans[known](asked) } : story(asked);
    };
    this.line = line ? await startCuttableLine(this.dashboard.url) : null;
    this.person = await this.tab();
  }

  /** Another tab on the same dashboard. */
  async tab() {
    const person = await Person.at(this.chrome, this.line?.url ?? this.dashboard.url);
    this.people.push(person);
    return person;
  }

  step(what, run, person = this.person) {
    return this.notes.step(what, run, person?.tab);
  }

  /** Types and sends a message, and checks that the agent of this conversation got it once. */
  async say(text, first = text, person = this.person) {
    await person.focusBox();
    await person.type(text, 12);
    const seen = await person.send(text);
    await this.step('the message is in sight in its chat after Enter', () => seen, person);
    await this.gotOnce(text, first, person);
  }

  async gotOnce(text, first, person = this.person) {
    await this.step('the right agent gets the message, once', async () => {
      const got = () => this.model.requests.filter((one) => one.last === text && one.steps === 0);
      // A message to an agent at work arrives when its answer is written.
      await this.until(() => got().length > 0, 60_000);
      const all = got();
      if (all.length !== 1) return { ok: false, why: `it was asked ${all.length} times` };
      return all[0].first === first ? { ok: true } : { ok: false, why: `the agent of "${all[0].first.slice(0, 24)}" got it` };
    }, person);
  }

  async until(what, ms = 15_000) {
    for (const end = Date.now() + ms; Date.now() < end; await sleep(40)) if (what()) return true;
    return false;
  }

  /** The long answer in this conversation has this many characters. */
  writes(first, length = 800) {
    return this.until(() => this.model.requests.some((one) => one.first === first && one.whole.length > LONG && one.said.length >= length));
  }

  newest(first) {
    return this.model.newest(first, clock() - 80);
  }

  /** The page of `person` shows this chat with its newest text, within `ms`. */
  async shows(person, first, more = {}, ms = 3000) {
    let wrong;
    for (const end = Date.now() + ms; ;) {
      wrong = await person.tab.run((wanted) => window.__goal.wrong(wanted), { sees: this.newest(first), ...more });
      if (!wrong) return { ok: true };
      if (Date.now() > end) return { ok: false, why: wrong };
      await sleep(30);
    }
  }

  /** The agent of this conversation wrote its long answer once, to the end, and the page has every sentence once. */
  async endsOnce(first, person = this.person) {
    await this.step('the agent finishes exactly once', async () => {
      const long = () => this.model.requests.filter((one) => one.first === first && one.whole.length > LONG);
      await this.until(() => long().some((one) => one.done || one.cut), 60_000);
      const all = long();
      if (all.length !== 1) return { ok: false, why: `it answered ${all.length} times` };
      return all[0].done ? { ok: true } : { ok: false, why: `it was cut off after ${all[0].said.length} of ${all[0].whole.length} characters` };
    }, person);
    await sleep(300);
    await this.step('every sentence is on the page, once', async () => {
      const there = await person.tab.run(() => window.__goal.citations());
      const wanted = this.model.requests.filter((one) => one.first === first).flatMap((one) => this.model.numbers(one.said));
      const wrong = wanted.filter((number) => there.filter((one) => one === number).length !== 1);
      return wrong.length === 0 ? { ok: true } : { ok: false, why: `${wrong.length} of ${wanted.length} are missing or twice` };
    }, person);
  }

  async close() {
    await this.step('the page has no errors', () => {
      const problem = this.people.flatMap((one) => one.tab.problems)[0];
      return problem ? { ok: false, why: problem } : { ok: true };
    });
    await this.step('no request had a broken history', () => (this.model.refused.length === 0 ? { ok: true } : { ok: false, why: this.model.refused[0] }));
    for (const person of this.people) await person.tab.close();
    await this.line?.stop();
    const { left, late, ms } = await this.dashboard.stop();
    await this.step('Ctrl-C ends every program', () => (left.length === 0 && !late ? { ok: true, ms } : { ok: false, why: late ? 'it did not end' : `${left.length} programs were left` }));
    await this.model.stop();
  }
}

const CASES = {
  async 'two tabs on one chat'(stage) {
    const { person } = stage;
    const first = taskFor(1001);
    await stage.say(first);
    await stage.writes(first);
    const other = await stage.tab();
    await stage.step('the second tab shows the running chat with all its text', () => stage.shows(other, first), other);
    await other.focusBox();
    await other.type('only in this tab', 15);
    await stage.step('what is typed in one tab stays out of the other', async () => (await person.look()).box.value === '');
    await stage.step('both tabs show the newest text', async () => {
      const [one, two] = [await stage.shows(person, first, {}, 400), await stage.shows(other, first, {}, 400)];
      return one.ok ? two : one;
    });
    await other.emptyBox();
    await stage.say('Outside of the task: is the old window kept?', first, other).catch(() => {});
    await stage.endsOnce(first, person);
    await stage.endsOnce(first, other);
  },

  async 'two tabs, a chat each'(stage) {
    const { person, model } = stage;
    const first = taskFor(1002);
    const second = questionFor(1002);
    await stage.say(first);
    await stage.writes(first);
    const other = await stage.tab();
    await stage.step('a new chat is empty and ready', () => other.newChat(), other);
    await stage.say(second, second, other);
    await stage.writes(second);
    await stage.step('the first tab still shows its own chat', () => stage.shows(person, first));
    await stage.step('the second tab shows the other one', () => stage.shows(other, second), other);
    await stage.step('both agents work', () => model.writing(first) && model.writing(second));
    await stage.say('Slow check for the first chat', first, person);
    await stage.endsOnce(second, other);
    await stage.until(() => model.requests.filter((one) => one.first === first && one.whole.length > LONG && one.done).length === 2, 60_000);
    await stage.step('the first agent answers both messages, once each', () => {
      const all = model.requests.filter((one) => one.first === first && one.whole.length > LONG);
      return all.length === 2 && all.every((one) => one.done) ? { ok: true } : { ok: false, why: `${all.length} answers, ${all.filter((one) => one.done).length} whole` };
    });
  },

  async 'a reload while both agents write'(stage) {
    const { person, model } = stage;
    const first = taskFor(1003);
    const second = questionFor(1003);
    await stage.say(first);
    await stage.writes(first);
    await stage.step('a new chat is empty and ready', () => person.newChat());
    await stage.say(second);
    await stage.writes(second, 400);
    await stage.step('the first chat is there again', () => person.openChat(first.slice(0, 20), { sees: stage.newest(first) }, 3000));
    await person.focusBox();
    await person.type('half a thought', 15);
    await person.tab.reload();
    await person.waitForConnection();
    await stage.step('the same chat is on the screen, with all its text', () => stage.shows(person, first));
    await stage.step('what was typed is still in the box', async () => {
      const { box } = await person.look();
      return box?.value === 'half a thought' ? { ok: true } : { ok: false, why: `it holds "${box?.value}"` };
    });
    await stage.step('both agents work on', () => model.writing(first) && model.writing(second));
    await stage.endsOnce(first);
    await stage.step('the second chat is there too', () => person.openChat(second.slice(0, 20), { sees: stage.newest(second) }, 3000));
    await stage.endsOnce(second);
  },

  async 'the line drops while a tool runs'(stage) {
    const { person, model, line } = stage;
    const second = questionFor(1004);
    const first = 'Slow check, please';
    await stage.say(second);
    await stage.writes(second, 300);
    await stage.step('a new chat is empty and ready', () => person.newChat());
    await stage.say(first);
    await stage.until(() => model.asked(first).some((one) => one.done));
    await sleep(700);
    await person.focusBox();
    await person.type('typed before', 15);
    line.cut(1500);
    await stage.step('the page says that it is not connected', async () => {
      const said = await person.tab.until(() => !/^connected$/i.test(document.getElementById('connection-text')?.textContent.trim()), 1000);
      return said ? { ok: true } : { ok: false, why: 'it says that it is connected' };
    });
    await person.type(' and during it', 15);
    await stage.step('the page connects again by itself', async () => {
      const start = clock();
      const again = await person.tab.until(() => /^connected$/i.test(document.getElementById('connection-text')?.textContent.trim()) && !window.__goal.box()?.disabled, 8000);
      return again ? { ok: true, ms: clock() - start } : { ok: false, why: 'it did not' };
    });
    await stage.step('what was typed before and during it is in the box', async () => {
      const { box } = await person.look();
      return box?.value === 'typed before and during it' ? { ok: true } : { ok: false, why: `it holds "${box?.value}"` };
    });
    await stage.writes(first, 500);
    await stage.step("the tool's result came through, once", async () => {
      const all = await person.tab.run(() => [...new Set((window.__goal.thread()?.textContent ?? '').match(/finished at \d{13}\.\d+/g) ?? [])].length);
      return all === 1 ? { ok: true } : { ok: false, why: `${all} results are there` };
    });
    await stage.step('nothing was sent by itself', () => model.requests.every((one) => !one.last.startsWith('typed before')));
    await stage.endsOnce(first);
    await stage.step('the second chat is there too', () => person.openChat(second.slice(0, 20), { sees: stage.newest(second) }, 3000));
    await stage.endsOnce(second);
  },

  async 'the line drops just as a message is sent'(stage) {
    const { person, model, line } = stage;
    await stage.say('Hello');
    await stage.until(() => model.requests.every((one) => one.done));
    await sleep(300);
    const lost = 'This one is lost on the way';
    await person.focusBox();
    await person.type(lost, 15);
    line.lose('fromPage');
    await person.tab.press('Enter');
    await sleep(300);
    line.cut(600);
    await person.tab.until(() => /^connected$/i.test(document.getElementById('connection-text')?.textContent.trim()) && !window.__goal.box()?.disabled, 8000);
    await sleep(500);
    await stage.step('a message that never arrived is back in the box, and is not sent by itself', async () => {
      if (model.requests.some((one) => one.last === lost)) return { ok: false, why: 'it was sent again' };
      const { box } = await person.look();
      return box?.value === lost ? { ok: true } : { ok: false, why: `the box holds "${box?.value}"` };
    });
    const arrived = 'This one arrives, but the page does not hear of it';
    if ((await person.look()).box?.value) await person.emptyBox();
    await person.focusBox();
    await person.type(arrived, 15);
    line.lose('toPage');
    await person.tab.press('Enter');
    await sleep(400);
    line.cut(600);
    await person.tab.until(() => /^connected$/i.test(document.getElementById('connection-text')?.textContent.trim()) && !window.__goal.box()?.disabled, 8000);
    await sleep(500);
    await stage.step('a message that did arrive is in the chat once, and not in the box', async () => {
      const got = model.requests.filter((one) => one.last === arrived).length;
      if (got !== 1) return { ok: false, why: `the agent got it ${got} times` };
      const { box, text } = await person.look();
      const times = text.split(arrived).length - 1;
      if (box?.value) return { ok: false, why: `the box holds "${box.value}"` };
      // The scripted answer repeats it once.
      return times === 2 ? { ok: true } : { ok: false, why: `it is in the chat ${times - 1} times` };
    });
  },

  async 'an approval that waits'(stage) {
    const { person, model, line, dashboard } = stage;
    const first = 'Outside of the sandbox, please';
    const second = questionFor(1005);
    const waits = (who = person) => who.tab.until(() => window.__goal.button('Allow once'), 4000);
    const asks = (what, who) => stage.step(what, async () => ((await waits(who)) ? { ok: true } : { ok: false, why: 'there is no question' }), who);
    await stage.say(first);
    await asks('the agent asks before it runs the command');
    await stage.step('a new chat is empty and ready', () => person.newChat());
    await stage.step("the first chat's question is not in the second chat", () => person.tab.run(() => !window.__goal.button('Allow once')));
    await stage.say(second);
    await stage.writes(second, 300);
    await stage.step('the list says that the first chat waits for an answer', () => person.tab.run((name) => {
      const one = [...document.querySelectorAll('.rail-conv-item')].find((item) => item.textContent.includes(name));
      return /answer|approval|asks|waits/i.test(`${one?.textContent} ${one?.title} ${one?.getAttribute('aria-label')}`);
    }, first.slice(0, 15)));
    await stage.step('the first chat is there again', () => person.openChat(first.slice(0, 15), { shows: 'That needs your yes.' }, 3000));
    await asks('the question is still there after going back');
    await person.tab.reload();
    await person.waitForConnection();
    await asks('the question is still there after a reload');
    line.cut(700);
    await person.tab.until(() => !/^connected$/i.test(document.getElementById('connection-text')?.textContent.trim()), 1000);
    await person.waitForConnection().catch(() => {});
    await asks('the question is still there after the line dropped');
    await stage.step('nothing ran before the yes', () => !fs.existsSync(path.join(dashboard.project, 'outside.txt')));
    const yes = await person.tab.run(() => window.__goal.button('Allow once'));
    if (yes) await person.tab.clickAt(yes);
    await stage.step('the yes runs the command, once', async () => {
      await stage.until(() => model.asked(first).length === 2 && model.asked(first)[1].done, 8000);
      const file = path.join(dashboard.project, 'outside.txt');
      const ran = fs.existsSync(file) ? fs.readFileSync(file, 'utf8').split('\n').length - 1 : 0;
      return ran === 1 && model.asked(first).length === 2 ? { ok: true } : { ok: false, why: `it ran ${ran} times` };
    });
    await stage.step('the question is gone', () => person.tab.until(() => !window.__goal.button('Allow once'), 2000));
    await stage.step('the second chat is there too', () => person.openChat(second.slice(0, 20), { sees: stage.newest(second) }, 3000));
    await stage.endsOnce(second);
  },

  async 'two chats change one file'(stage) {
    const { person, model, dashboard } = stage;
    const first = 'Rename the first line, please';
    const second = 'Change the last part, please';
    await stage.say(first);
    await stage.until(() => model.asked(first).length === 2 && model.asked(first)[1].done);
    await stage.step('a new chat is empty and ready', () => person.newChat());
    await stage.say(second);
    await stage.step('the second agent changes the file', () => stage.until(() => model.asked(second).length === 3 && model.asked(second)[2].done));
    await stage.step('the first chat is there again', () => person.openChat(first.slice(0, 15), { shows: 'I check something first.' }, 3000));
    await stage.step("the first agent may not write over the file, because it changed since it was read", async () => {
      await stage.until(() => model.asked(first).length >= 4, 12_000);
      const result = model.asked(first)[3] && lastResult(JSON.parse(model.asked(first)[3].raw));
      return result?.isError && /chang/i.test(result.text) ? { ok: true } : { ok: false, why: result ? result.text.slice(0, 80) : 'it did not get that far' };
    });
    await stage.step('the first chat says that another chat changed the file', () => person.tab.until((file) => {
      const said = (window.__goal.thread()?.textContent ?? '');
      return new RegExp(`(another|other) chat[^.]*${file.replaceAll('.', '\\.')}|${file.replaceAll('.', '\\.')}[^.]*(another|other) chat`, 'i').test(said);
    }, 3000, LIMITER));
    await stage.step('both changes are in the file at the end', async () => {
      await stage.until(() => model.asked(first).length === 6 && model.asked(first)[5].done, 12_000);
      const text = fs.readFileSync(path.join(dashboard.project, LIMITER), 'utf8');
      return text.startsWith('// Lets every visitor') && text.includes('how many visitors are known') ? { ok: true } : { ok: false, why: 'one of them is lost' };
    });
  },

  async 'a stop while a tool runs'(stage) {
    const { person, model, dashboard } = stage;
    const first = 'Very slow check, please';
    await stage.say(first);
    await stage.until(() => processesBelow(dashboard.pid).some((one) => one.command.startsWith('sleep 300')));
    const running = processesBelow(dashboard.pid).filter((one) => one.command.startsWith('sleep 300'));
    await person.focusBox();
    await person.type('Slow check instead', 15);
    await stage.step('Stop: the page says at once that the agent is stopping', () => person.stop());
    await stage.step('the command is stopped too', () => stage.until(() => running.length > 0 && running.every((one) => !isAlive(one.pid)), 6000));
    await stage.step('the message box can be used, and holds the text', async () => {
      const usable = await person.tab.until(() => Boolean(window.__goal.box() && !window.__goal.box().disabled), 3000);
      const { box } = await person.look();
      return usable && box.value === 'Slow check instead' ? { ok: true } : { ok: false, why: usable ? `it holds "${box.value}"` : 'it is locked' };
    });
    await person.focusBox();
    await person.tab.press('Enter');
    await stage.gotOnce('Slow check instead', first);
    await stage.endsOnce(first);
  },

  async 'the end while both agents work'(stage) {
    const { person, model, dashboard } = stage;
    await stage.say('Very slow check, please');
    await stage.until(() => processesBelow(dashboard.pid).some((one) => one.command.startsWith('sleep 300')));
    await stage.step('a new chat is empty and ready', () => person.newChat());
    const second = questionFor(1006);
    await stage.say(second);
    await stage.writes(second, 300);
    await stage.step('both agents work', () => model.writing(second) && processesBelow(dashboard.pid).some((one) => one.command.startsWith('sleep 300')));
    // Closing the stage presses Ctrl-C and looks for what is left.
  },
};

/** Plays every case, or those whose name holds `only`. */
export async function playCases({ recode, chrome, work, notes, only = '' }) {
  for (const [name, play] of Object.entries(CASES).filter(([one]) => one.includes(only))) {
    notes.part = name;
    const stage = new Stage({ recode, chrome, work, notes });
    try {
      await stage.open({ line: name.startsWith('the line') || name.startsWith('an approval') });
      await play(stage);
    } catch (error) {
      await stage.step('the case can be played to its end', () => ({ ok: false, why: error.message.split('\n')[0] }));
    } finally {
      if (stage.dashboard) await stage.close();
    }
    const mine = notes.checks.filter((one) => one.part === name);
    notes.tell(`${name}: ${mine.filter((one) => one.ok).length} of ${mine.length} held`);
  }
}
