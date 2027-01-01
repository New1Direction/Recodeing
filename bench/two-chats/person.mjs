// What a person does on the page, with the mouse and the keyboard, and what they would look at.
import { sleep } from './chrome.mjs';
import { clock } from './model.mjs';

const middle = (selector) => {
  const all = [...document.querySelectorAll(selector)].filter((one) => one.offsetParent);
  const one = all[all.length - 1];
  if (!one || one.disabled) return null;
  const at = one.getBoundingClientRect();
  return { x: at.left + at.width / 2, y: at.top + at.height / 2 };
};

export class Person {
  constructor(tab) {
    this.tab = tab;
    /** How far the page's clock is ahead of this program's. */
    this.ahead = 0;
  }

  static async at(chrome, url) {
    const person = new Person(await chrome.open(url));
    await person.waitForConnection();
    await person.click('#nav-session');
    await person.tab.until(() => Boolean(window.__goal.box()), 5000);
    await person.setClock();
    return person;
  }

  /** Opens the debugger above the chat, and waits until it shows the chat's steps or that there are none yet. */
  async openDebugger() {
    await this.focusBox();
    await this.tab.press('j', 4);
    const isOpen = await this.tab.until(() => Boolean(document.querySelector('#debugger .dbg-body, #debugger .dbg-state')), 10_000);
    if (!isOpen) throw new Error('the debugger did not open');
    await sleep(300);
  }

  async waitForConnection(ms = 15_000) {
    const ready = await this.tab.until(() => {
      const said = document.getElementById('connection-text')?.textContent?.trim();
      return said === 'Connected' && !document.getElementById('send').disabled;
    }, ms);
    if (!ready) throw new Error('the page did not connect');
  }

  /** The page and this program read the same clock. This checks by how much their readings differ. */
  async setClock() {
    let best = Infinity;
    for (let at = 0; at < 15; at += 1) {
      const before = clock();
      const there = await this.tab.run('performance.timeOrigin + performance.now()');
      const after = clock();
      if (after - before < best) {
        best = after - before;
        this.ahead = there - (before + after) / 2;
      }
    }
    return best;
  }

  async click(selector) {
    const at = await this.tab.run(middle, selector);
    if (!at) throw new Error(`nothing to click at ${selector}`);
    await this.tab.clickAt(at);
  }

  /** Does something, and gives the time from that click or Enter until the page shows what `wanted` says. */
  async doAndSee(act, wanted, limit = 10_000, by = 'click') {
    await this.tab.run((what, ms, event) => window.__goal.expect(what, ms, event), wanted, limit, by);
    await act();
    const reached = await this.tab.until(() => window.__goal.reached, limit + 3000);
    if (!reached) return { ok: false, why: `the ${by} did nothing` };
    const from = reached.from - this.ahead;
    return reached.wrong ? { ok: false, why: reached.wrong, from } : { ok: true, ms: reached.ms, from };
  }

  clickAndSee(at, wanted, limit) {
    return this.doAndSee(() => this.tab.clickAt(at), wanted, limit);
  }

  /** Where the entry of a chat is in the list on the left, or null. */
  chatEntry(name) {
    return this.tab.run((title) => {
      const all = [...document.querySelectorAll('.rail-conv-item')].filter((one) => one.offsetParent);
      const one = all.find((item) => item.textContent.includes(title));
      if (!one) return null;
      const at = one.getBoundingClientRect();
      return { x: at.left + at.width / 3, y: at.top + at.height / 2 };
    }, name);
  }

  /** Opens a chat from the list on the left, or from History when it is not in that list. */
  async openChat(name, wanted, limit) {
    const at = await this.chatEntry(name);
    if (at) return this.clickAndSee(at, wanted, limit);
    await this.click('#nav-sessions');
    await sleep(600);
    const saved = await this.tab.run((title) => {
      const one = [...document.querySelectorAll('.saved-take-btn')].find((item) => item.offsetParent && item.textContent.includes(title));
      if (!one) return null;
      one.scrollIntoView({ block: 'center' });
      const place = one.getBoundingClientRect();
      return { x: place.left + place.width / 3, y: place.top + place.height / 2 };
    }, name);
    if (!saved) {
      await this.click('#nav-session');
      return { ok: false, why: 'the chat is in no list' };
    }
    const seen = await this.clickAndSee(saved, wanted, limit);
    return { ...seen, ok: false, why: `it is not in the list on the left (from History: ${seen.why ?? `${Math.round(seen.ms)} ms`})` };
  }

  async newChat() {
    const at = await this.tab.run(middle, '#rail-new-chat-btn');
    return this.clickAndSee(at, { empty: true, draft: '' });
  }

  /** What the person has in front of them. */
  look() {
    return this.tab.run(() => {
      const field = window.__goal.box();
      const list = window.__goal.thread();
      const picked = String(window.getSelection() ?? '');
      const named = [...document.querySelectorAll('#breadcrumb-view, #composer-chat')].filter((one) => one.checkVisibility());
      return {
        named: named.map((one) => one.textContent.trim()).join(' | '),
        box: field ? { value: field.value, from: field.selectionStart, to: field.selectionEnd, focused: document.activeElement === field, locked: field.disabled } : null,
        top: list?.scrollTop ?? null,
        fromEnd: list ? list.scrollHeight - list.clientHeight - list.scrollTop : null,
        picked,
        busy: Boolean([...document.querySelectorAll('.typing-indicator')].find((one) => one.offsetParent)),
        text: list?.textContent ?? '',
      };
    });
  }

  async focusBox() {
    const focused = await this.tab.run(() => document.activeElement === window.__goal.box());
    if (!focused) await this.click('#prompt, textarea.prompt');
  }

  async emptyBox() {
    await this.focusBox();
    await this.tab.run(() => window.__goal.box().select());
    await this.tab.press('Backspace');
  }

  type(text, gap) {
    return this.tab.type(text, gap);
  }

  /** Presses Enter, and gives the time until the message is in sight in this conversation. */
  async send(text, limit = 3000) {
    // Nobody presses Enter in the same instant as the last letter.
    await sleep(80);
    return this.doAndSee(() => this.tab.press('Enter'), { shows: text, noBox: true }, limit, 'keydown');
  }

  /** Where the pointer rests while the person scrolls: beside the text, because a change scrolls on its own. */
  overThread() {
    return this.tab.run(() => {
      const at = window.__goal.thread().getBoundingClientRect();
      return { x: at.left + 12, y: at.top + at.height / 2 };
    });
  }

  /** Turns the wheel until the newest `selector` is on the screen. */
  async scrollTo(selector) {
    const at = await this.overThread();
    for (let turn = 0; turn < 80; turn += 1) {
      const off = await this.tab.run((what) => {
        const list = window.__goal.thread();
        const all = list.querySelectorAll(what);
        const one = all[all.length - 1];
        if (!one) return null;
        const frame = list.getBoundingClientRect();
        return one.getBoundingClientRect().top - (frame.top + frame.height * 0.3);
      }, selector);
      if (off === null) return false;
      if (Math.abs(off) < 90) {
        await sleep(250);
        return true;
      }
      await this.tab.wheel(at, Math.sign(off) * Math.min(400, Math.abs(off)));
      await sleep(60);
    }
    return false;
  }

  /** Goes to the end of the conversation, where new text appears. */
  async toTheEnd() {
    const at = await this.overThread();
    for (let turn = 0; turn < 60; turn += 1) {
      const left = await this.tab.run(() => {
        const list = window.__goal.thread();
        return list.scrollHeight - list.clientHeight - list.scrollTop;
      });
      if (left < 2) return true;
      await this.tab.wheel(at, Math.max(120, left));
      await sleep(50);
    }
    return false;
  }

  /** Opens the newest steps that hold a change, and the change in them, as someone does who wants to read the diff. */
  async openDiff() {
    for (const fold of ['details.activity-group-fold', 'details.activity-row']) {
      const closed = await this.tab.run((which) => {
        const list = window.__goal.thread();
        list.querySelector('[data-goal-next]')?.removeAttribute('data-goal-next');
        const one = [...list.querySelectorAll(which)].filter((item) => item.querySelector('.diff-view')).pop();
        if (!one || one.open) return false;
        one.dataset.goalNext = '1';
        return true;
      }, fold);
      if (!closed) continue;
      if (!(await this.scrollTo('[data-goal-next]'))) return false;
      await this.tab.clickAt(await this.tab.run(() => {
        const at = window.__goal.thread().querySelector('[data-goal-next] > summary').getBoundingClientRect();
        return { x: at.left + 40, y: at.top + at.height / 2 };
      }));
      await sleep(150);
    }
    return this.tab.run(() => {
      const all = window.__goal.thread().querySelectorAll('.diff-view');
      return Boolean(all[all.length - 1]?.checkVisibility());
    });
  }

  /** Opens the command that the agent on the screen runs now, to read there what it prints. */
  async openRunningCommand() {
    for (let tries = 0; tries < 200; tries += 1) {
      const next = await this.tab.run(() => window.__goal.runningCommand());
      if (next?.opened) return { ok: true };
      if (next) await this.tab.clickAt(next);
      await sleep(20);
    }
    return { ok: false, why: 'no command was running' };
  }

  /** Marks one line with the mouse and gives its text, or null when there is none. `which` finds the candidates; the middle
   *  one on the screen is taken. With the debugger open there is little room. Then the person scrolls on until there is one,
   *  and it is not where the line about changed files comes in, above the box. */
  async markLine(which) {
    let at = await this.lineOnScreen(which);
    for (let turns = 0; !(at?.below >= 100) && turns < 15; turns += 1) {
      await this.tab.wheel(await this.overThread(), 60);
      await sleep(60);
      at = await this.lineOnScreen(which);
    }
    if (!at) return null;
    await this.tab.drag(at.from, at.to);
    return this.tab.run(() => String(window.getSelection()));
  }

  /** From where to where the middle one of the lines goes that `which` finds on the screen. */
  lineOnScreen(which) {
    return this.tab.run((what) => {
      const list = window.__goal.thread();
      const frame = list.getBoundingClientRect();
      const range = document.createRange();
      const lines = [];
      for (const one of list.querySelectorAll(what)) {
        range.selectNodeContents(one);
        const box = range.getClientRects()[0];
        if (!box || one.textContent.trim().length <= 12 || box.top <= frame.top + 30 || box.bottom >= frame.bottom - 30) continue;
        // A change scrolls on its own, so a part of the line, or all of it, can be out of sight.
        const y = (box.top + box.bottom) / 2;
        const canBeHit = (x) => one.contains(document.elementFromPoint(x, y));
        const left = box.left + 1;
        let right = Math.min(box.right, frame.right) - 1;
        while (right > left + 60 && !canBeHit(right)) right -= 8;
        if (right > left + 60 && canBeHit(left)) lines.push({ from: { x: left, y }, to: { x: right, y }, below: frame.bottom - y });
      }
      return lines[Math.floor(lines.length / 2)] ?? null;
    }, which);
  }

  /** Presses Stop and says yes. Gives how long the page took to say that it is stopping, and that it has stopped. */
  async stop() {
    const at = await this.tab.run(middle, '#cut, .cut');
    if (!at) return { ok: false, why: 'there is nothing to stop' };
    await this.tab.run(() => window.__goal.expectStop());
    await this.tab.clickAt(at);
    const done = await this.tab.until(() => {
      const { stop } = window.__goal;
      return stop.from && (stop.stopped !== null || performance.timeOrigin + performance.now() - stop.from > 14_000) ? stop : null;
    }, 20_000);
    if (!done) return { ok: false, why: 'Stop did nothing' };
    if (done.stopping === null) return { ok: false, why: 'the page never said that it is stopping' };
    return { ok: true, ms: done.stopping, said: done.said, from: done.from, stoppedMs: done.stopped };
  }
}
