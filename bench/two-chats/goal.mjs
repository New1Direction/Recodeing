// The person's story, round after round: read a change while a long answer streams, scroll back, mark a line, type half
// a correction, ask something in a second chat, come back, stop the first agent and send it the correction.
//
// In every second round the first agent is not stopped: it finishes while the person is in the second chat, and the
// second agent is stopped instead. A step that fails is written down, and the story goes on where it can.
import { sleep } from './chrome.mjs';
import { clock } from './model.mjs';
import { CORRECTED, correctionFor, questionFor, taskFor } from './script.mjs';

/** Text needs a moment from the model to the page. What left later than this before a click may still be on its way. */
const ON_ITS_WAY = 60;
const REPLY = '.entry.assistant .entry-body';
/** Nobody types a letter, presses a key and clicks somewhere else in the same instant. */
const HAND = 80;
/** A new pair of chats after this many rounds. */
export const ROUNDS_PER_PAIR = 5;

export class Story {
  /** With `alone` there is no second chat: what one agent on its own feels like. `tell` hears what the person does. */
  constructor({ person, model, notes, alone = false, tell = () => {} }) {
    Object.assign(this, { person, model, notes, alone, tell, tab: person.tab });
    /** Which chat was on the screen from when to when, and whether its end was in sight. */
    this.screen = [];
    this.noted = [];
    /** When the person opened a running command to see what it prints. */
    this.opened = [];
  }

  // ---- notes --------------------------------------------------------------------------------------------------------

  step(what, run) {
    return this.notes.step(what, run, this.tab);
  }

  /** From `at` on this chat is on the screen. `end` says whether its newest text is in sight. */
  now(chat, end, at = clock()) {
    const last = this.screen[this.screen.length - 1];
    if (last) last.to = at;
    this.screen.push({ from: at, to: Infinity, first: chat.first, end });
    this.onScreen = chat;
  }

  other(chat) {
    return chat === this.pair.a ? this.pair.b : this.pair.a;
  }

  async collect() {
    this.noted.push(await this.tab.run(() => window.__goal.take()));
  }

  // ---- parts of a round ---------------------------------------------------------------------------------------------

  /** Sends what is in the box, and checks which agent got it, and that it got it once. */
  async sendTo(chat, text) {
    // The first message of a chat is what gives it its name.
    if (chat.isNamed) await this.namesIt(chat);
    Object.assign(chat, { first: chat.first ?? text, isNamed: true });
    const seen = await this.person.send(text);
    await this.step('the message is in sight in its chat after Enter', () => seen);
    await this.step('the agent on the screen gets the message, once', async () => {
      const got = () => this.model.requests.filter((one) => one.last === text && one.steps === 0);
      for (let wait = 0; wait < 100 && got().length === 0; wait += 1) await sleep(50);
      const all = got();
      if (all.length === 0) return { ok: false, why: 'no agent got it' };
      if (all.length > 1) return { ok: false, why: `it was asked ${all.length} times` };
      return all[0].first === chat.first ? { ok: true } : { ok: false, why: 'another agent got it' };
    });
  }

  /** Before they press Enter, the person can read which chat gets what they typed. */
  async namesIt(chat) {
    await this.step('the page says which chat gets the message', async () => {
      const { named } = await this.person.look();
      return named.includes(chat.title.slice(0, 16)) ? { ok: true } : { ok: false, why: `it says "${named.slice(0, 60)}"` };
    });
  }

  /** Opens the next `count` commands of the turn while they run. */
  async watchCommands(count) {
    for (let at = 0; at < count; at += 1) {
      const { ok } = await this.step('a command can be opened while it runs', () => this.person.openRunningCommand());
      if (!ok) return;
      this.opened.push(clock());
    }
  }

  /** Waits until the model has written `length` characters of the long answer to this. */
  async answering(chat, text, length) {
    for (let wait = 0; wait < 300; wait += 1) {
      const long = this.model.asked(chat.first, text).find((one) => one.whole.length > 5000);
      if (long && (long.said.length >= length || long.cut)) return long;
      await sleep(50);
    }
    return null;
  }

  /** What the page must show when this chat comes back: as it was left, with what was written since. */
  left(chat) {
    const newest = this.model.newest(chat.first, clock() - ON_ITS_WAY);
    const { draft = '', cursor, top, shows } = chat;
    return shows ? { draft, cursor, top, shows, has: newest } : { draft, sees: newest };
  }

  async open(chat, what = 'an open chat is there again, as it was left, with all its text') {
    const result = await this.step(what, async () => {
      return this.person.openChat(chat.title, this.left(chat), 3000);
    });
    this.now(chat, !chat.shows, result.from);
    return result;
  }

  /** The box is in use and empty. What another chat left in it has to go first. */
  async readyBox() {
    if ((await this.person.look()).box?.value) await this.person.emptyBox();
    else await this.person.focusBox();
  }

  /** When the page cannot go on, a person loads it again. */
  async rescue() {
    const usable = await this.tab.until(() => Boolean(window.__goal.box() && !window.__goal.box().disabled), 1500);
    if (usable) return;
    await this.step('the page can be used without loading it again', () => ({ ok: false, why: 'the message box stayed locked' }));
    await this.collect();
    await this.tab.reload();
    await this.person.waitForConnection();
    if (!(await this.tab.run(() => Boolean(window.__goal.box())))) await this.person.click('#nav-session');
    await this.tab.run(() => window.__goal.watch(true));
  }

  /** The marked words and the place in the thread stay the same while the agent writes on. */
  async staysMarked(what, which, chat) {
    const marked = await this.person.markLine(which);
    const before = await this.person.look();
    await sleep(700);
    const after = await this.person.look();
    await this.step(`${what} stays marked`, () => {
      if (!this.model.writing(chat.first)) return { ok: false, why: 'the agent does not write any more' };
      if (marked === null) return { ok: false, why: 'there was nothing to mark on the screen' };
      if (!marked) return { ok: false, why: 'the marking was gone at once' };
      return after.picked === marked ? { ok: true } : { ok: false, why: `"${marked.slice(0, 30)}" became "${after.picked.slice(0, 30)}"` };
    });
    await this.step('the thread stays where it was scrolled to', () =>
      (Math.abs(after.top - before.top) <= 1 ? { ok: true } : { ok: false, why: `${before.top} became ${after.top}` }));
    return marked?.trim() ?? '';
  }

  /** What was marked, and the place in the thread, are as they were when `chat` was left alone. */
  async isAsItWas(what, chat) {
    await this.step(what, async () => {
      const { picked, top } = await this.person.look();
      if (!chat.shows || picked.trim() !== chat.shows) return { ok: false, why: `"${(chat.shows ?? '').slice(0, 30)}" became "${picked.slice(0, 30)}"` };
      return Math.abs(top - chat.top) <= 1 ? { ok: true } : { ok: false, why: `${chat.top} became ${top}` };
    });
  }

  /** Every piece that the model wrote in answer to this is in the thread, once. */
  async allThere(chat, texts) {
    await this.step('every sentence of the round is in its chat, once', async () => {
      const there = new Map();
      for (const number of await this.tab.run(() => window.__goal.citations())) there.set(number, (there.get(number) ?? 0) + 1);
      const wrong = [];
      for (const entry of texts.flatMap((text) => this.model.asked(chat.first, text))) {
        // What the model wrote in the last moment before it was stopped was never sent on.
        const until = entry.cut ? entry.endedAt - 200 : Infinity;
        for (const number of this.model.numbers(entry.said)) {
          const count = there.get(number) ?? 0;
          if (count > 1 || (count === 0 && this.model.written.get(number).at < until)) wrong.push(`${number} ${count} times`);
        }
      }
      return wrong.length === 0 ? { ok: true } : { ok: false, why: `${wrong.length} wrong, such as number ${wrong[0]}` };
    });
  }

  /** The long answer to this was asked for once and written to its end. */
  async finishesOnce(chat, text, who) {
    await this.step(`${who} finishes exactly once`, async () => {
      const long = () => this.model.asked(chat.first, text).filter((one) => one.whole.length > 5000);
      for (let wait = 0; wait < 800 && !long().some((one) => one.done || one.cut); wait += 1) await sleep(50);
      const all = long();
      if (all.length === 0) return { ok: false, why: 'it was never asked for the answer' };
      if (all.length > 1) return { ok: false, why: `it answered ${all.length} times` };
      if (all[0].cut) return { ok: false, why: `it was cut off after ${all[0].said.length} of ${all[0].whole.length} characters` };
      return { ok: all[0].done, why: 'it did not finish' };
    });
  }

  async stopAgent(chat, text) {
    const result = await this.step('Stop: the page says at once that the agent is stopping', () => this.person.stop());
    await this.step('Stop: the agent has really stopped when the page says so', async () => {
      const long = this.model.asked(chat.first, text).find((one) => one.whole.length > 5000);
      if (!long) return { ok: false, why: 'it was not writing' };
      if (!long.cut) return { ok: false, why: 'it wrote on' };
      if (!result.stoppedMs) return { ok: false, why: 'the page did not say that it has stopped' };
      return result.from + result.stoppedMs >= long.endedAt - 5 ? { ok: true, ms: result.stoppedMs } : { ok: false, why: 'the page said so too early' };
    });
  }

  /** Asks something in the second chat, and goes back and forth while both agents write. Ends in the first chat. */
  async secondChat({ fresh, task, question }) {
    const { person, model, tell } = this;
    const { a, b } = this.pair;
    tell('Opens a second chat and asks something there. The first agent works on.');
    if (fresh) {
      await this.step('a new chat is empty and ready', () => person.newChat());
      b.first ??= question;
    } else {
      await this.open(b);
    }
    this.now(b, true);
    await this.rescue();
    await this.readyBox();
    await person.type(question, 35);
    await this.sendTo(b, question);
    await this.answering(b, question, 800);
    await this.step('the first agent works on while another chat is open', () => {
      const long = model.asked(a.first, task).find((one) => one.whole.length > 5000);
      return long.cut ? { ok: false, why: `it was cut off after ${long.said.length} of ${long.whole.length} characters` } : { ok: true };
    });

    // Back and forth while both agents write. The person reads a little of the second answer each time.
    tell('Goes back and forth between the two chats while both agents write.');
    for (let turn = 0; turn < 3; turn += 1) {
      await sleep(1200);
      await this.open(a);
      await sleep(350);
      if (turn < 2) await this.open(b);
    }
  }

  // ---- a round ------------------------------------------------------------------------------------------------------

  async play(round) {
    this.notes.part = `round ${round}`;
    const { person, tab, model, tell } = this;
    const task = taskFor(round);
    const question = questionFor(round);
    const [half, rest] = correctionFor(round);
    // Where a chat could not go on, a person starts a new one.
    const fresh = !this.pair || this.rounds >= ROUNDS_PER_PAIR || this.broken;
    this.broken = true;
    this.rounds = fresh ? 1 : this.rounds + 1;
    if (fresh) {
      this.pair = {
        a: { title: task.slice(0, 20), first: null },
        b: { title: question.slice(0, 20), first: null },
      };
    }
    const { a, b } = this.pair;
    Object.assign(a, { draft: '', cursor: undefined, top: undefined, shows: undefined });
    Object.assign(b, { draft: '' });
    await tab.run(() => window.__goal.watch(true));

    // The task for the first agent.
    if (fresh && round > 1) await this.step('a new chat is empty and ready', () => person.newChat());
    else if (!fresh && this.onScreen !== a) await this.open(a);
    a.first ??= task;
    this.now(a, true);
    await this.rescue();
    await this.readyBox();
    tell('Gives the first agent a task.');
    await person.type(task, 15);
    await this.sendTo(a, task);
    tell('Opens the running command to see what it prints.');
    await this.watchCommands(1);
    if (!(await this.answering(a, task, 1200))) {
      await this.step('the first agent answers', () => ({ ok: false, why: 'no long answer' }));
      return;
    }
    await sleep(400);

    // Scroll back, read the change, mark a line in it, and begin a correction.
    this.now(a, false);
    tell('Scrolls back while the answer streams, reads the change and marks a line.');
    await this.step('the change can be opened while the answer streams', () => person.openDiff());
    await person.scrollTo('.diff-view');
    a.shows = await this.staysMarked('a line of the change', '.diff-line.diff-add', a);
    tell('Types half of a correction.');
    await person.focusBox();
    await person.type(half, 70);
    await tab.press('ArrowLeft');
    await tab.press('ArrowLeft');
    await sleep(HAND);
    const mine = await person.look();
    await this.step('the box holds what was typed', () =>
      (mine.box?.value === half ? { ok: true } : { ok: false, why: `it holds "${mine.box?.value}"` }));
    Object.assign(a, { draft: half, cursor: [half.length - 2, half.length - 2], top: mine.top });

    if (!this.alone) await this.secondChat({ fresh, task, question });
    await this.step('the cursor is in the box, where it was', async () => {
      const { box } = await person.look();
      if (!box?.focused) return { ok: false, why: 'the box is not in use' };
      return box.from === a.cursor[0] && box.to === a.cursor[1] ? { ok: true } : { ok: false, why: `it is at ${box.from}` };
    });
    await this.rescue();
    if (!(await person.look()).box?.value) await person.type(half, 20);
    tell('Back in the first chat: the text and the cursor are where they were. Types the rest.');
    await person.focusBox();
    await tab.press('End');
    await person.type(rest, 70);
    const correction = half + rest;
    await this.step('the box holds what was typed', async () => {
      const { box } = await person.look();
      return box?.value === correction ? { ok: true } : { ok: false, why: `it holds "${box?.value}"` };
    });
    Object.assign(a, { draft: correction, cursor: [correction.length, correction.length] });

    // A line of the answer that is still being written.
    tell('Marks a line of the answer that is still being written.');
    await person.toTheEnd();
    Object.assign(a, { shows: undefined, top: undefined });
    this.now(a, true);
    await sleep(600);
    this.now(a, false);
    await tab.wheel(await person.overThread(), -260);
    await sleep(350);
    a.shows = await this.staysMarked('a line of the running answer', `${REPLY} p, ${REPLY} li`, a);
    a.top = (await person.look()).top;

    // Stop, as the person is: scrolled back, with the correction in the box.
    tell(round % 2 === 1 || this.alone ? 'Stops the first agent.' : 'Stops the second agent. The first one finishes meanwhile.');
    if (this.alone) {
      await this.stopAgent(a, task);
      await this.isAsItWas('after Stop, the marked line and the place in the thread are as they were', a);
    } else if (round % 2 === 1) {
      await this.stopAgent(a, task);
      await this.isAsItWas('after Stop, the marked line and the place in the thread are as they were', a);
      await this.step('the second agent works on after the first is stopped', () => {
        const long = model.asked(b.first, question).find((one) => one.whole.length > 5000);
        return long && !long.cut ? { ok: true } : { ok: false, why: 'it does not' };
      });
    } else {
      await this.open(b);
      await this.stopAgent(b, question);
      await this.finishesOnce(a, task, 'the first agent');
      await sleep(300);
      await this.open(a);
      await this.isAsItWas('the marked line is still marked when the person comes back after the answer ended', a);
    }
    Object.assign(a, { shows: undefined, top: undefined });

    // The correction.
    await this.rescue();
    await this.step('the correction is still in the box', async () => {
      const { box } = await person.look();
      return box?.value === correction ? { ok: true } : { ok: false, why: `it holds "${box?.value}"` };
    });
    if ((await person.look()).box?.value !== correction) {
      await person.emptyBox();
      await person.type(correction, 10);
    }
    tell('Sends the first agent the correction.');
    await person.focusBox();
    await this.sendTo(a, correction);
    a.draft = '';
    await this.watchCommands(3);
    const redirected = await this.step('the first agent does what the correction says', async () => {
      const answers = () => model.asked(a.first, correction).filter((one) => one.whole.startsWith(CORRECTED));
      for (let wait = 0; wait < 240 && !answers().some((one) => one.done); wait += 1) await sleep(50);
      const all = answers();
      if (all.length === 0) return { ok: false, why: 'it never answered' };
      if (all.length > 1) return { ok: false, why: `it answered ${all.length} times` };
      const there = await tab.until((number) => window.__goal.citations().includes(number), 1000, model.numbers(all[0].whole)[0]);
      return there ? { ok: true } : { ok: false, why: 'its answer is not in the chat' };
    });
    this.broken = !redirected.ok;
    await sleep(300);
    await this.allThere(a, [task, correction]);

    if (this.alone) {
      await this.collect();
      return;
    }
    tell('Looks at the second chat again.');
    if (round % 2 === 1) {
      await this.open(b);
      await this.finishesOnce(b, question, 'the second agent');
      await sleep(400);
    } else {
      await this.open(b);
    }
    await this.allThere(b, [question]);
    await this.step('nothing is said to be running at the end', async () => {
      const { busy } = await person.look();
      return busy ? { ok: false, why: 'the page still shows an agent at work' } : { ok: true };
    });
    await this.collect();
  }

  // ---- samples ------------------------------------------------------------------------------------------------------

  /** The times since `from`, sorted by what they measure. A thing that never came counts as endless. */
  samples(from = 0) {
    const { model, person: { ahead } } = this;
    const all = (kind) => this.noted.flatMap((one) => one[kind]);
    const shownAt = (at) => this.screen.find((one) => one.from <= at && at < one.to);
    const second = (first, at) => {
      const pair = model.requests.filter((one) => one.first !== first).map((one) => one.first);
      return pair.some((one) => model.writing(one, at));
    };
    const found = {
      typing: [], typingAlone: [], text: [], textAlone: [], result: [], resultAlone: [], stop: [], switch: [], sent: [],
    };

    for (const key of all('keys')) {
      const at = key.at - ahead;
      const where = shownAt(at);
      if (at < from || !where || !model.writing(where.first, at)) continue;
      found[second(where.first, at) ? 'typing' : 'typingAlone'].push(key.shown ? key.ms : Infinity);
    }
    for (const one of this.noted) for (let lost = 0; lost < one.lost; lost += 1) found.typing.push(Infinity);

    const seen = all('texts').map(({ number, at }) => ({ number, at: at - ahead })).sort((x, y) => x.at - y.at);
    for (const [number, { at, entry }] of model.written) {
      const where = shownAt(at);
      // Only text for the chat on the screen, whose end was in sight, and stayed so long enough to see it.
      if (at < from || !where || !where.end || where.first !== entry.first || at < where.from + 100 || at > where.to - 500) continue;
      if (entry.cut && at > entry.endedAt - 500) continue;
      const last = Math.max(...model.numbers(entry.whole));
      const first = seen.find((one) => one.at >= at && one.number >= number && one.number <= last);
      found[second(entry.first, at) ? 'text' : 'textAlone'].push(first && first.at < where.to ? first.at - at : Infinity);
    }

    // What is printed after a command was opened, and before the next one was, is that command's. A page that draws its
    // history again shows an old one again: the first time counts.
    const results = all('results').map(({ finished, at }) => ({ finished, at: at - ahead })).sort((x, y) => x.at - y.at);
    for (const [index, at] of this.opened.entries()) {
      const where = shownAt(at);
      if (at < from || !where) continue;
      const until = Math.min(this.opened[index + 1] ?? Infinity, at + 10_000);
      const result = results.find((one) => one.finished > at && one.finished < until);
      found[second(where.first, result?.finished ?? at) ? 'result' : 'resultAlone'].push(result ? result.at - result.finished : Infinity);
    }
    for (const { what, ok, ms, at } of this.notes.checks) {
      if (at < from) continue;
      if (what.startsWith('Stop: the page says')) found.stop.push(ok ? ms : Infinity);
      if (what.startsWith('an open chat is there again')) found.switch.push(ok ? ms : Infinity);
      if (what.startsWith('the message is in sight in its chat')) found.sent.push(ok ? ms : Infinity);
    }
    return found;
  }
}
