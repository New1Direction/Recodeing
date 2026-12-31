// One headless Chrome with as many tabs as asked for, driven with real mouse and key events over the DevTools protocol.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { resolveChromeBin } from '../../tests/e2e/lib/cdp_driver.mjs';

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// On a Mac the system turns these keys into editing commands, so a test has to name the command.
const KEYS = {
  Enter: { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' },
  Backspace: { code: 'Backspace', windowsVirtualKeyCode: 8, commands: ['deleteBackward'] },
  ArrowLeft: { code: 'ArrowLeft', windowsVirtualKeyCode: 37, commands: ['moveLeft'] },
  End: { code: 'End', windowsVirtualKeyCode: 35, commands: ['moveToEndOfDocument'] },
};

/** The DevTools connection: commands with their answers, and events for whoever listens. */
class Wire {
  constructor(socket) {
    this.socket = socket;
    this.next = 1;
    this.waiting = new Map();
    this.listeners = new Set();
    socket.addEventListener('message', ({ data }) => {
      const message = JSON.parse(data);
      if (message.id === undefined) {
        for (const listener of this.listeners) listener(message);
        return;
      }
      const { resolve, reject, method } = this.waiting.get(message.id) ?? {};
      this.waiting.delete(message.id);
      if (message.error) reject?.(new Error(`${method}: ${message.error.message}`));
      else resolve?.(message.result);
    });
    socket.addEventListener('close', () => {
      for (const { reject, method } of this.waiting.values()) reject(new Error(`${method}: Chrome is gone`));
      this.waiting.clear();
    });
  }

  send(method, params = {}, sessionId = undefined) {
    const id = this.next++;
    return new Promise((resolve, reject) => {
      this.waiting.set(id, { resolve, reject, method });
      this.socket.send(JSON.stringify({ id, method, params, sessionId }));
    });
  }
}

class Tab {
  constructor(wire, sessionId, targetId) {
    Object.assign(this, { wire, sessionId, targetId, problems: [], frames: [], onDialog: null });
    /** Where the pointer is, when it has to be seen on its way (film.mjs). Otherwise it is there at once. */
    this.pointer = null;
    this.listener = ({ sessionId: from, method, params }) => {
      if (from !== sessionId) return;
      if (method === 'Runtime.exceptionThrown') {
        const { exception, text } = params.exceptionDetails;
        this.problems.push(exception?.description ?? text);
      } else if (method === 'Runtime.consoleAPICalled' && params.type === 'error') {
        this.problems.push(params.args.map((one) => one.value ?? one.description).join(' '));
      } else if (method === 'Page.javascriptDialogOpening') {
        // A person reads the question first.
        void sleep(150).then(() => this.send('Page.handleJavaScriptDialog', { accept: true })).catch(() => {});
        this.onDialog?.(params);
      } else if (method === 'Page.screencastFrame') {
        this.frames.push({ at: params.metadata.timestamp, data: params.data });
        void this.send('Page.screencastFrameAck', { sessionId: params.sessionId }).catch(() => {});
      }
    };
    wire.listeners.add(this.listener);
  }

  send(method, params) {
    return this.wire.send(method, params, this.sessionId);
  }

  /** Runs `code`, a function or an expression, in the page. */
  async run(code, ...args) {
    const expression = typeof code === 'function' ? `(${code})(...${JSON.stringify(args)})` : code;
    const { result, exceptionDetails } = await this.send('Runtime.evaluate', {
      expression, returnByValue: true, awaitPromise: true,
    });
    if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    return result.value;
  }

  /** Waits until `code` gives something. Gives that, or null when it took longer than `ms`. */
  async until(code, ms, ...args) {
    const end = Date.now() + ms;
    for (;;) {
      const value = await this.run(code, ...args);
      if (value) return value;
      if (Date.now() > end) return null;
      await sleep(20);
    }
  }

  /** The events are sent without waiting for the page, so a busy page does not make the person slower. */
  mouse(type, x, y, more = {}) {
    return this.send('Input.dispatchMouseEvent', { type, x, y, ...more });
  }

  /** In a film the pointer takes a quarter of a second to get somewhere. */
  async glideTo(x, y) {
    if (!this.pointer) return;
    const from = this.pointer;
    for (let step = 1; step <= 15; step += 1) {
      const part = 1 - (1 - step / 15) ** 3;
      void this.mouse('mouseMoved', from.x + (x - from.x) * part, from.y + (y - from.y) * part);
      await sleep(16);
    }
    this.pointer = { x, y };
  }

  async clickAt({ x, y }) {
    await this.glideTo(x, y);
    const left = { button: 'left', clickCount: 1 };
    await Promise.all([
      this.mouse('mouseMoved', x, y),
      this.mouse('mousePressed', x, y, left),
      this.mouse('mouseReleased', x, y, left),
    ]);
  }

  async drag(from, to) {
    await this.glideTo(from.x, from.y);
    await this.mouse('mouseMoved', from.x, from.y);
    await this.mouse('mousePressed', from.x, from.y, { button: 'left', clickCount: 1 });
    for (let step = 1; step <= 6; step += 1) {
      const at = (start, end) => start + ((end - start) * step) / 6;
      await this.mouse('mouseMoved', at(from.x, to.x), at(from.y, to.y), { button: 'left', buttons: 1 });
      await sleep(16);
    }
    await this.mouse('mouseReleased', to.x, to.y, { button: 'left', clickCount: 1 });
    if (this.pointer) this.pointer = to;
  }

  async wheel({ x, y }, deltaY) {
    await this.glideTo(x, y);
    await this.mouse('mouseWheel', x, y, { deltaX: 0, deltaY });
  }

  /** Types as a person does, one key each `gap` milliseconds, however long the page takes. */
  async type(text, gap = 70) {
    const sent = [];
    const start = performance.now();
    for (const [at, letter] of [...text].entries()) {
      const wait = start + at * gap - performance.now();
      if (wait > 0) await sleep(wait);
      sent.push(this.press(letter));
    }
    await Promise.all(sent);
  }

  press(key, modifiers = 0) {
    const { text: letter, commands, ...rest } = KEYS[key] ?? { text: key };
    // With Alt, Ctrl or ⌘ a key is a command and types nothing.
    const text = modifiers & 7 ? undefined : letter;
    return Promise.all([
      this.send('Input.dispatchKeyEvent', { type: text ? 'keyDown' : 'rawKeyDown', key, text, commands, modifiers, ...rest }),
      this.send('Input.dispatchKeyEvent', { type: 'keyUp', key, modifiers, ...rest }),
    ]);
  }

  async picture(file) {
    const { data } = await this.send('Page.captureScreenshot', { format: 'png' });
    fs.writeFileSync(file, Buffer.from(data, 'base64'));
  }

  async reload() {
    const loaded = this.next('Page.loadEventFired');
    await this.send('Page.reload');
    await loaded;
  }

  /** The next event of this kind. */
  next(method) {
    return new Promise((resolve) => {
      const listener = (message) => {
        if (message.sessionId !== this.sessionId || message.method !== method) return;
        this.wire.listeners.delete(listener);
        resolve(message.params);
      };
      this.wire.listeners.add(listener);
    });
  }

  async close() {
    this.wire.listeners.delete(this.listener);
    await this.wire.send('Target.closeTarget', { targetId: this.targetId }).catch(() => {});
  }
}

/** A window's own bars take room from its page. Without more height than the page is told to have, the page's last lines are
 *  outside of the window: Chrome does not draw what changes there, and its own clock never says when a letter was shown. */
const BARS = 200;

/** Starts Chrome with a profile of its own in `folder`. */
export async function startChrome({ folder, width = 1440, height = 900 }) {
  const profile = fs.mkdtempSync(path.join(folder, 'chrome-'));
  const child = spawn(resolveChromeBin(), [
    '--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, `--window-size=${width},${height + BARS}`,
    '--no-first-run', '--no-default-browser-check', '--disable-background-networking', '--disable-component-update',
    // Without this, each start on macOS leaves a copy of Chrome in the temporary folder.
    '--disable-features=MacAppCodeSignClone', 'about:blank',
  ], { stdio: ['ignore', 'ignore', 'pipe'] });
  const address = await new Promise((resolve, reject) => {
    let said = '';
    const late = setTimeout(() => reject(new Error(`Chrome did not start: ${said}`)), 20_000);
    child.stderr.on('data', (part) => {
      said += part;
      const found = said.match(/DevTools listening on (ws:\S+)/);
      if (found) {
        clearTimeout(late);
        resolve(found[1]);
      }
    });
    child.once('exit', (code) => reject(new Error(`Chrome ended (${code}): ${said}`)));
  });
  const socket = new WebSocket(address);
  await new Promise((resolve, reject) => {
    socket.addEventListener('open', resolve, { once: true });
    socket.addEventListener('error', () => reject(new Error('no connection to Chrome')), { once: true });
  });
  const wire = new Wire(socket);
  const probe = fs.readFileSync(new URL('./probe.js', import.meta.url), 'utf8');
  return {
    pid: child.pid,
    wire,
    async open(url) {
      // A window of its own: Chrome does not draw a tab that is behind another one.
      const { targetId } = await wire.send('Target.createTarget', { url: 'about:blank', newWindow: true, width, height: height + BARS });
      const { sessionId } = await wire.send('Target.attachToTarget', { targetId, flatten: true });
      const tab = new Tab(wire, sessionId, targetId);
      for (const domain of ['Page', 'Runtime', 'Performance']) await tab.send(`${domain}.enable`);
      await tab.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
      await tab.send('Emulation.setFocusEmulationEnabled', { enabled: true });
      await tab.send('Page.addScriptToEvaluateOnNewDocument', { source: probe });
      const loaded = tab.next('Page.loadEventFired');
      await tab.send('Page.navigate', { url });
      await loaded;
      return tab;
    },
    async stop() {
      const ended = new Promise((resolve) => child.once('exit', resolve));
      await Promise.race([wire.send('Browser.close').catch(() => {}), sleep(2000)]);
      if (await Promise.race([ended.then(() => false), sleep(4000).then(() => true)])) child.kill('SIGKILL');
      await ended;
      fs.rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    },
  };
}
