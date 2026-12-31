// The hands and the eyes on the debugger: they press, drag and turn the wheel as a person does, time what comes of it, and
// check it with what the server says.
import fs from 'node:fs';
import { sleep } from '../two-chats/chrome.mjs';

const WATCH = fs.readFileSync(new URL('./watch.js', import.meta.url), 'utf8');
/** The number of a key where the name alone is not enough. */
const CODES = { ' ': ['Space', 32], ArrowLeft: ['ArrowLeft', 37], ArrowRight: ['ArrowRight', 39], ArrowUp: ['ArrowUp', 38], ArrowDown: ['ArrowDown', 40], Escape: ['Escape', 27] };
const SHIFT = 8;
const META = 4;
/** How long it has to stay as it was seen, to count. */
const STILL = 250;

export class Look {
  /** `stage` has the page and the server. The page is loaded anew, so that all of its questions are seen. */
  static async at(stage, tab) {
    await tab.send('Page.addScriptToEvaluateOnNewDocument', { source: WATCH });
    await tab.reload();
    const look = new Look(stage, tab);
    await stage.isReady(tab);
    return look;
  }

  constructor(stage, tab) {
    Object.assign(this, { stage, tab, take: null });
  }

  /** What the server says of the chat at hand. */
  ask(rest) {
    return this.stage.get(`/api/debugger/threads/${this.take}${rest}`);
  }

  /** Puts a saved chat on the screen. */
  async chat(take) {
    this.take = take;
    await this.tab.run((id) => resumeTake(id), take);
    const isThere = await this.tab.until((id) => stateOf(shown).takeId === id, 30_000, take);
    if (!isThere) throw new Error(`the chat ${take} did not open`);
  }

  key(name, modifiers = 0) {
    const [code, windowsVirtualKeyCode] = CODES[name] ?? [`Key${name.toUpperCase()}`, name.toUpperCase().charCodeAt(0)];
    const isLetter = name.length === 1 && !modifiers;
    const more = { key: name, code, windowsVirtualKeyCode, modifiers };
    return Promise.all([
      this.tab.send('Input.dispatchKeyEvent', { type: isLetter ? 'keyDown' : 'rawKeyDown', ...more, ...(isLetter && { text: name }) }),
      this.tab.send('Input.dispatchKeyEvent', { type: 'keyUp', ...more }),
    ]);
  }

  /** Does something, and gives how long it took until what is `wanted` was there, from the event `by` on. */
  async see(by, wanted, act, limit = 5000) {
    await this.tab.run((event, what, ms) => window.__watch.expect(event, what, ms), by, wanted, limit);
    await act();
    const reached = await this.tab.until(() => {
      const { reached: it } = window.__watch;
      return it && { ms: it.ms, step: it.step, wrong: it.wrong };
    }, limit + 3000);
    if (!reached) {
      await this.tab.run(() => window.__watch.forget());
      return { ok: false, why: `the page got no ${by}` };
    }
    if (reached.wrong) return { ok: false, why: reached.wrong };
    await sleep(STILL);
    if (!await this.tab.run(() => window.__watch.isStill())) return { ok: false, why: 'what was there changed again a little later' };
    return { ok: true, ms: reached.ms, step: reached.step };
  }

  /** Opens the debugger with its key. `step` is what has to be at hand then, when that is known. */
  open(step = { step: 0 }, limit = 60_000) {
    return this.see('keydown', step, () => this.key('j', META), limit);
  }

  async close() {
    await this.key('j', META);
    return this.tab.until(() => !document.getElementById('debugger'), 5000);
  }

  /** Where something of the debugger is on the screen, as [left, top, width, height]. */
  place(selector) {
    return this.tab.run((which) => {
      const at = document.querySelector(`#debugger ${which}`)?.getBoundingClientRect();
      return at && [at.left, at.top, at.width, at.height];
    }, selector);
  }

  /** The steps whose rows can be pressed now, without the one at hand. */
  rows() {
    return this.tab.run(() => {
      const list = document.querySelector('#debugger .dbg-rows').getBoundingClientRect();
      return [...document.querySelectorAll('#debugger .dbg-step:not([hidden]):not(.is-picked):not(.is-waiting)')].flatMap((row) => {
        const at = row.getBoundingClientRect();
        const isIn = at.top >= list.top && at.bottom <= list.bottom;
        return isIn ? [{ step: Number(row.id.slice('dbg-step-'.length)), x: at.left + at.width / 2, y: at.top + at.height / 2 }] : [];
      });
    });
  }

  /** The step at hand, by its number. */
  picked() {
    return this.tab.run(() => Number(document.querySelector('#debugger .dbg-step.is-picked').id.slice('dbg-step-'.length)));
  }

  /** Whether the step at hand is one of the chat `take`, and the panel is about it, by what the server says of that chat. */
  async isAbout(take) {
    const now = () => this.tab.run(() => {
      const row = document.querySelector('#debugger .dbg-step.is-picked:not([hidden])');
      return row && { step: Number(row.id.slice('dbg-step-'.length)), rest: document.querySelector('#debugger .dbg-step-view .dbg-rest')?.textContent ?? '' };
    });
    let why = 'no step is at hand';
    for (const end = performance.now() + 2000; performance.now() < end; await sleep(50)) {
      const seen = await now();
      if (!seen) continue;
      const { event } = await this.stage.get(`/api/debugger/threads/${take}/events/${seen.step}`).catch(() => ({}));
      if (!event) {
        why = `the chat has no step ${seen.step}`;
        continue;
      }
      const began = await this.tab.run((start) => window.RecodeDebuggerTime.timeOfDay(start, 1000), event.start);
      if (seen.rest.includes(began)) return { ok: true };
      why = `step ${seen.step} of that chat began at ${began}, and the panel does not say so`;
    }
    return { ok: false, why };
  }

  /** Gives the keys to the debugger, but to none of its buttons. */
  async focus() {
    await this.tab.run(() => document.querySelector('#debugger').focus({ preventScroll: true }));
  }

  /** Drags for `ms`, back and forth over the width of `selector`, and gives every frame of that time. With `wheel` it turns the
   *  wheel there instead. */
  async film(selector, ms, { shift = false, wheel = null } = {}) {
    const [left, top, width, height] = await this.place(selector);
    const y = top + Math.min(height / 2, 40);
    const at = (share) => left + width * (0.1 + 0.8 * share);
    const modifiers = shift ? SHIFT : 0;
    await this.tab.mouse('mouseMoved', at(0), y);
    if (!wheel) await this.tab.mouse('mousePressed', at(0), y, { button: 'left', clickCount: 1, modifiers });
    await this.tab.run(() => window.__watch.film());
    const sent = [];
    const begun = performance.now();
    for (let now = 0; now < ms; now = performance.now() - begun) {
      // There and back in two seconds, as fast as a hand does it.
      const share = Math.abs(((now / 1000) % 2) - 1);
      if (wheel) sent.push(this.tab.mouse('mouseWheel', at(0.6), y, { deltaX: 0, deltaY: wheel(now), modifiers: wheel.modifiers ?? 0 }));
      else sent.push(this.tab.mouse('mouseMoved', at(1 - share), y, { button: 'left', buttons: 1, modifiers }));
      await sleep(8);
    }
    const said = await this.tab.run(() => window.__watch.cut());
    await Promise.all(sent);
    if (!wheel) await this.tab.mouse('mouseReleased', at(0), y, { button: 'left', clickCount: 1, modifiers });
    return said;
  }

  /** Notes every frame for `ms`, while something moves on its own. */
  async watch(ms) {
    await this.tab.run(() => window.__watch.film());
    await sleep(ms);
    return this.tab.run(() => window.__watch.cut());
  }

  /** What the page holds in memory, after it was cleaned up. */
  async memory() {
    await this.tab.send('HeapProfiler.collectGarbage');
    const { metrics } = await this.tab.send('Performance.getMetrics');
    const of = (name) => metrics.find((one) => one.name === name)?.value ?? 0;
    return { heap: of('JSHeapUsedSize'), nodes: of('Nodes'), listeners: of('JSEventListeners') };
  }
}
Object.assign(Look, { SHIFT, META });
