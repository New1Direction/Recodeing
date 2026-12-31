// Sets the stage: the shop's project, a real `recode dashboard` with the scripted model, and a page in a real browser. It also
// plays the shop's story there, by pressing the same keys and buttons as a person.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { sleep } from '../two-chats/chrome.mjs';
import { startModel } from '../two-chats/model.mjs';
import { Person } from '../two-chats/person.mjs';
import { freshFolder, startDashboard } from '../two-chats/setup.mjs';
import { ASK_HELPERS, GO_ON, TASK, createStory, writeShop } from './story.mjs';

/** Saves everything in a folder as the first commit of a new repository. */
export function firstCommit(folder) {
  const git = (...args) => execFileSync('git', args, { cwd: folder, stdio: 'ignore', maxBuffer: 1 << 26 });
  git('init', '-q');
  git('add', '-A');
  git('-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-q', '-m', 'Start');
}

/** Asks the server at the address that a dashboard opened with. `call` gives the code, what it said, and how long it took until all of
 *  that was read, and `get` the answer to a question that has to be answered. */
export function asker(url) {
  const [address_, token] = url.split('#');
  const base = address_.replace(/\/$/, '');
  const call = async (address, { method = 'GET', body } = {}) => {
    const headers = { authorization: `Bearer ${token}`, origin: base, ...(body && { 'content-type': 'application/json' }) };
    const begun = performance.now();
    const answer = await fetch(`${base}${address}`, { method, headers, body: body && JSON.stringify(body) });
    const text = await answer.text();
    const ms = performance.now() - begun;
    let said;
    try {
      said = JSON.parse(text);
    } catch {
      said = text;
    }
    return { code: answer.status, said, ms, bytes: Buffer.byteLength(text) };
  };
  const get = async (address) => {
    const { code, said } = await call(address);
    if (code !== 200) throw new Error(`${address}: ${code} ${JSON.stringify(said)}`);
    return said;
  };
  return { base, token, call, get };
}

export class Stage {
  /** A new stage in `folder`. The shop has `files` files that nobody needs beside its own, and `script` says what the model
   *  does. */
  static async set({ recode, folder, files = 40, script = createStory(), flags = [] }) {
    const stage = new Stage();
    Object.assign(stage, { recode, flags, folder: freshFolder(folder) });
    stage.project = path.join(stage.folder, 'project');
    fs.mkdirSync(stage.project, { recursive: true });
    writeShop(stage.project, files);
    firstCommit(stage.project);
    stage.model = await startModel(script);
    await stage.start();
    return stage;
  }

  get data() {
    return path.join(this.folder, 'recode-home', 'data');
  }

  /** Starts the dashboard, or starts it again on what is there. */
  async start({ recode = this.recode, flags = this.flags } = {}) {
    this.dashboard = await startDashboard({ recode, folder: this.folder, model: this.model, flags });
    Object.assign(this, asker(this.dashboard.url));
    return this.dashboard;
  }

  async stop() {
    const ended = await this.dashboard.stop();
    await this.model.stop();
    return ended;
  }

  /** Waits until the page is connected and shows the chat. */
  async isReady(tab) {
    const person = new Person(tab);
    await person.waitForConnection();
    await person.click('#nav-session');
    if (!await tab.until(() => Boolean(window.__goal.box()), 5000)) throw new Error('there is no box to write in');
    return person;
  }

  /** The saved id of the chat on the screen. */
  take(tab) {
    return tab.until(() => stateOf(shown).takeId, 10_000);
  }

  /** Waits until the model has nothing to do, after at least `more` further requests since there were `from`. */
  async quiet(more = 0, from = 0, limit = 90_000) {
    const { requests } = this.model;
    const isDone = () => requests.length >= from + more && requests.every((one) => one.done || one.cut);
    for (const end = Date.now() + limit; Date.now() < end; await sleep(50)) {
      if (!isDone()) continue;
      // The agent may be about to ask again.
      await sleep(700);
      if (isDone()) return;
    }
    throw new Error(`the model did not get quiet, with ${requests.length} requests`);
  }

  async say(tab, text) {
    const person = new Person(tab);
    await person.focusBox();
    await person.type(text, 0);
    await tab.press('Enter');
  }

  /** The person asks why a cent is missing. The agent looks. */
  async playTask(tab) {
    const from = this.model.requests.length;
    // Only in this mode the agent may ask helpers.
    await this.say(tab, '/mode thorough');
    await sleep(900);
    await this.say(tab, TASK);
    await this.quiet(3, from);
  }

  /** They tell it to fix that. It tries two things, and asks how to go on. */
  async playFix(tab) {
    await this.say(tab, GO_ON);
    const isAsked = await tab.until(() => [...document.querySelectorAll('#question-options button')].some((one) => one.offsetParent), 60_000);
    if (!isAsked) throw new Error('the agent did not ask how to go on');
    await sleep(500);
  }

  /** They answer that it shall ask helpers, of which one fails. That ends the chat. */
  async playHelpers(tab, { wait = true } = {}) {
    const from = this.model.requests.length;
    await tab.run((name) => {
      [...document.querySelectorAll('#question-options button')].find((one) => one.textContent.includes(name)).click();
    }, ASK_HELPERS);
    if (wait) await this.quiet(4, from);
  }

  async playAll(tab) {
    await this.playTask(tab);
    await this.playFix(tab);
    await this.playHelpers(tab);
    return this.take(tab);
  }
}
