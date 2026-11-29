import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function removeDirWithRetry(dirPath, maxWaitMs = 4000) {
  const retryableCodes = new Set(['ENOTEMPTY', 'EBUSY', 'EPERM', 'EACCES']);
  const deadline = Date.now() + maxWaitMs;
  let delayMs = 25;
  while (true) {
    try {
      await fs.promises.rm(dirPath, { recursive: true, force: true });
      return;
    } catch (err) {
      if (!retryableCodes.has(err?.code) || Date.now() >= deadline) {
        throw err;
      }
      await sleep(delayMs);
      delayMs = Math.min(200, Math.round(delayMs * 1.5));
    }
  }
}

function isProcessGroupAlive(pgid) {
  try {
    process.kill(-pgid, 0);
    return true;
  } catch (err) {
    // EPERM means process(es) exist; ESRCH means none exist.
    return err?.code === 'EPERM';
  }
}

export function resolveChromeBin() {
  if (process.env.CHROME_BIN && process.env.CHROME_BIN.trim() !== '') {
    const p = path.resolve(process.env.CHROME_BIN);
    if (fs.existsSync(p)) return p;
    throw new Error(`CHROME_BIN points to missing binary: ${p}`);
  }

  const macPaths = [
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    '/Applications/Chromium.app/Contents/MacOS/Chromium',
  ];
  for (const p of macPaths) {
    if (fs.existsSync(p)) return p;
  }

  const pathDirs = (process.env.PATH || '').split(path.delimiter).filter(Boolean);
  for (const name of ['google-chrome', 'chromium', 'chromium-browser']) {
    for (const dir of pathDirs) {
      const candidate = path.join(dir, name);
      if (fs.existsSync(candidate)) return candidate;
    }
  }

  throw new Error(
    'Google Chrome / Chromium binary not found. Set CHROME_BIN or install Chrome.',
  );
}

function formatRemoteArg(arg) {
  if (!arg) return '';
  if (arg.value !== undefined) return String(arg.value);
  if (arg.description !== undefined) return String(arg.description);
  return String(arg.type || '');
}

export async function launchCdpBrowser({
  viewport = { width: 1280, height: 800 },
  timeoutMs = 15_000,
} = {}) {
  const chromeBin = resolveChromeBin();
  const baseTmp = process.env.RECODE_E2E_TMP || os.tmpdir();
  fs.mkdirSync(baseTmp, { recursive: true });
  const userDataDir = fs.mkdtempSync(path.join(baseTmp, 'recode-cdp-'));

  const args = [
    '--headless=new',
    '--remote-debugging-port=0',
    `--user-data-dir=${userDataDir}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-gpu',
    '--disable-background-networking',
    `--window-size=${viewport.width},${viewport.height}`,
    'about:blank',
  ];

  const useDetached = process.platform !== 'win32';
  const proc = spawn(chromeBin, args, {
    stdio: ['ignore', 'pipe', 'pipe'],
    detached: useDetached,
  });

  function killProcessOrGroup(sig) {
    if (useDetached && proc.pid) {
      try {
        process.kill(-proc.pid, sig);
        return;
      } catch {
        // Fallback if process group already gone
      }
    }
    try {
      proc.kill(sig);
    } catch {
      // Ignore ESRCH
    }
  }

  let exited = false;
  let exitPromiseResolve;
  const exitPromise = new Promise((resolve) => {
    exitPromiseResolve = resolve;
  });
  proc.once('exit', (code, signal) => {
    exited = true;
    exitPromiseResolve({ code, signal });
  });

  const stderrChunks = [];
  let wsEndpoint;
  let endpointReject;
  const endpointPromise = new Promise((resolve, reject) => {
    wsEndpoint = resolve;
    endpointReject = reject;
  });

  const startupTimer = setTimeout(() => {
    endpointReject(
      new Error(
        `Timed out waiting for Chrome DevTools listening URL.\nstderr:\n${Buffer.concat(stderrChunks).toString('utf8')}`,
      ),
    );
  }, timeoutMs);

  proc.stderr.on('data', (chunk) => {
    stderrChunks.push(chunk);
    const text = Buffer.concat(stderrChunks).toString('utf8');
    const match = text.match(/DevTools listening on (ws:\/\/[^\s]+)/);
    if (match) {
      clearTimeout(startupTimer);
      wsEndpoint(match[1]);
    }
  });

  proc.once('error', (err) => {
    clearTimeout(startupTimer);
    endpointReject(err);
  });

  proc.once('exit', (code, signal) => {
    clearTimeout(startupTimer);
    endpointReject(
      new Error(
        `Chrome exited prematurely (code=${code}, signal=${signal}).\nstderr:\n${Buffer.concat(stderrChunks).toString('utf8')}`,
      ),
    );
  });

  let ws;
  let closed = false;

  async function cleanupProcessAndDir() {
    if (ws) {
      if (ws.readyState === globalThis.WebSocket.OPEN) {
        try {
          await Promise.race([send('Browser.close').catch(() => {}), sleep(1000)]);
        } catch {
          // Ignore close error
        }
      }
      try {
        ws.close();
      } catch {
        // Ignore
      }
    }

    if (!exited) {
      await Promise.race([exitPromise, sleep(400)]);
    }

    if (!exited) {
      killProcessOrGroup('SIGTERM');
      await Promise.race([exitPromise, sleep(2000)]);
    }

    if (!exited) {
      killProcessOrGroup('SIGKILL');
      await Promise.race([exitPromise, sleep(2000)]);
    }

    // Ensure no background Chrome helpers (NetworkService / StorageService) remain in the process group.
    if (useDetached && proc.pid && isProcessGroupAlive(proc.pid)) {
      killProcessOrGroup('SIGTERM');
      const termDeadline = Date.now() + 500;
      while (Date.now() < termDeadline && isProcessGroupAlive(proc.pid)) {
        await sleep(25);
      }
      if (isProcessGroupAlive(proc.pid)) {
        killProcessOrGroup('SIGKILL');
        const killDeadline = Date.now() + 500;
        while (Date.now() < killDeadline && isProcessGroupAlive(proc.pid)) {
          await sleep(25);
        }
      }
    }

    await removeDirWithRetry(userDataDir, 4000);
  }

  let nextId = 1;
  const pending = new Map();
  const eventListeners = new Map();

  function send(method, params = {}, callTimeoutMs = timeoutMs) {
    if (!ws || ws.readyState !== globalThis.WebSocket.OPEN) {
      return Promise.reject(new Error(`CDP WebSocket not open for method ${method}`));
    }
    const id = nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`CDP command timed out after ${callTimeoutMs}ms: ${method}`));
      }, callTimeoutMs);
      pending.set(id, { resolve, reject, timer, method });
      ws.send(JSON.stringify({ id, method, params }));
    });
  }

  function createOnceEvent(eventMethod, eventTimeoutMs = timeoutMs) {
    let timer;
    let listener;
    const promise = new Promise((resolve, reject) => {
      timer = setTimeout(() => {
        const set = eventListeners.get(eventMethod);
        if (set) set.delete(listener);
        reject(new Error(`Timed out waiting for CDP event: ${eventMethod}`));
      }, eventTimeoutMs);

      listener = (params) => {
        clearTimeout(timer);
        const set = eventListeners.get(eventMethod);
        if (set) set.delete(listener);
        resolve(params);
      };

      let set = eventListeners.get(eventMethod);
      if (!set) {
        set = new Set();
        eventListeners.set(eventMethod, set);
      }
      set.add(listener);
    });
    const cancel = () => {
      clearTimeout(timer);
      const set = eventListeners.get(eventMethod);
      if (set) set.delete(listener);
    };
    return { promise, cancel };
  }

  const errors = [];
  const consoleLogs = [];

  try {
    const browserWsUrl = await endpointPromise;
    const parsed = new URL(browserWsUrl);
    const httpBase = `http://${parsed.host}`;

    let pageTarget = null;
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      try {
        const resp = await fetch(`${httpBase}/json/list`);
        if (resp.ok) {
          const targets = await resp.json();
          pageTarget = targets.find((t) => t.type === 'page' && t.webSocketDebuggerUrl);
          if (pageTarget) break;
        }
      } catch {
        // Retry until DevTools HTTP endpoint is ready
      }
      await sleep(30);
    }

    if (!pageTarget) {
      throw new Error(`Timed out waiting for CDP page target at ${httpBase}/json/list`);
    }

    ws = new globalThis.WebSocket(pageTarget.webSocketDebuggerUrl);
    await new Promise((resolve, reject) => {
      const t = setTimeout(() => reject(new Error('Timed out opening CDP WebSocket')), timeoutMs);
      ws.addEventListener('open', () => {
        clearTimeout(t);
        resolve();
      }, { once: true });
      ws.addEventListener('error', (err) => {
        clearTimeout(t);
        reject(new Error(`CDP WebSocket error: ${err?.message || 'unknown'}`));
      }, { once: true });
    });

    ws.addEventListener('message', (msgEvent) => {
      let payload;
      try {
        payload = JSON.parse(String(msgEvent.data));
      } catch {
        return;
      }

      if (payload.id !== undefined) {
        const entry = pending.get(payload.id);
        if (entry) {
          pending.delete(payload.id);
          clearTimeout(entry.timer);
          if (payload.error) {
            entry.reject(
              new Error(`CDP ${entry.method} failed: ${payload.error.message} (${payload.error.code})`),
            );
          } else {
            entry.resolve(payload.result);
          }
        }
        return;
      }

      if (payload.method) {
        if (payload.method === 'Runtime.exceptionThrown') {
          const ex = payload.params?.exceptionDetails;
          const desc = ex?.exception?.description || ex?.text || 'Uncaught exception';
          errors.push({
            source: 'exception',
            message: desc,
            lineNumber: ex?.lineNumber,
            columnNumber: ex?.columnNumber,
            url: ex?.url,
          });
        } else if (payload.method === 'Runtime.consoleAPICalled') {
          const argsText = (payload.params?.args || []).map(formatRemoteArg).join(' ');
          const entry = {
            source: 'console',
            type: payload.params?.type || 'log',
            message: argsText,
          };
          consoleLogs.push(entry);
          if (entry.type === 'error') {
            errors.push(entry);
          }
        } else if (payload.method === 'Log.entryAdded') {
          const logEntry = payload.params?.entry || {};
          const entry = {
            source: 'log',
            type: logEntry.level || 'info',
            message: logEntry.text || '',
            url: logEntry.url,
          };
          consoleLogs.push(entry);
          if (logEntry.level === 'error') {
            errors.push(entry);
          }
        }

        const listeners = eventListeners.get(payload.method);
        if (listeners) {
          for (const fn of Array.from(listeners)) {
            fn(payload.params);
          }
        }
      }
    });

    ws.addEventListener('close', () => {
      for (const [id, entry] of pending.entries()) {
        pending.delete(id);
        clearTimeout(entry.timer);
        entry.reject(new Error(`CDP WebSocket closed during ${entry.method}`));
      }
    });

    await send('Page.enable');
    await send('Runtime.enable');
    await send('DOM.enable');
    await send('Log.enable');
    await send('Emulation.setDeviceMetricsOverride', {
      width: viewport.width,
      height: viewport.height,
      deviceScaleFactor: 1,
      mobile: false,
    });
  } catch (err) {
    await cleanupProcessAndDir();
    throw err;
  }

  async function evalJs(expressionOrFn, { awaitPromise = true } = {}) {
    const expression =
      typeof expressionOrFn === 'function'
        ? `(${expressionOrFn.toString()})()`
        : String(expressionOrFn);
    const res = await send('Runtime.evaluate', {
      expression,
      returnByValue: true,
      awaitPromise,
    });
    if (res.exceptionDetails) {
      const msg =
        res.exceptionDetails.exception?.description ||
        res.exceptionDetails.text ||
        'Runtime.evaluate exception';
      throw new Error(`JS evaluation error: ${msg}`);
    }
    return res.result?.value;
  }

  async function goto(url, { timeoutMs: navTimeoutMs = timeoutMs } = {}) {
    const loaded = createOnceEvent('Page.loadEventFired', navTimeoutMs);
    loaded.promise.catch(() => {});
    try {
      const nav = await send('Page.navigate', { url }, navTimeoutMs);
      if (nav.errorText) {
        loaded.cancel();
        throw new Error(`Navigation to ${url} failed: ${nav.errorText}`);
      }
      await loaded.promise;
    } catch (err) {
      loaded.cancel();
      throw err;
    }
  }

  async function reload({ timeoutMs: reloadTimeoutMs = timeoutMs } = {}) {
    const loaded = createOnceEvent('Page.loadEventFired', reloadTimeoutMs);
    loaded.promise.catch(() => {});
    try {
      await send('Page.reload', { ignoreCache: true }, reloadTimeoutMs);
      await loaded.promise;
    } catch (err) {
      loaded.cancel();
      throw err;
    }
  }

  async function waitFor(fnOrSelector, { timeoutMs: waitTimeoutMs = 10_000, intervalMs = 40 } = {}) {
    const deadline = Date.now() + waitTimeoutMs;
    const isFn = typeof fnOrSelector === 'function';
    const expr = isFn
      ? `(${fnOrSelector.toString()})()`
      : `Boolean(document.querySelector(${JSON.stringify(String(fnOrSelector))}))`;

    while (Date.now() < deadline) {
      const val = await evalJs(expr);
      if (val) return val;
      await sleep(intervalMs);
    }
    throw new Error(
      `Timed out after ${waitTimeoutMs}ms waiting for ${isFn ? 'predicate' : `selector "${fnOrSelector}"`}`,
    );
  }

  async function click(selector) {
    const info = await evalJs(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return null;
      el.scrollIntoView({ block: 'center', inline: 'center' });
      const rect = el.getBoundingClientRect();
      return {
        x: rect.left + rect.width / 2,
        y: rect.top + rect.height / 2,
        width: rect.width,
        height: rect.height,
      };
    })()`);
    if (!info) {
      throw new Error(`click: element not found for selector "${selector}"`);
    }
    if (info.width > 0 && info.height > 0) {
      await send('Input.dispatchMouseEvent', {
        type: 'mouseMoved',
        x: info.x,
        y: info.y,
      });
      await send('Input.dispatchMouseEvent', {
        type: 'mousePressed',
        x: info.x,
        y: info.y,
        button: 'left',
        clickCount: 1,
      });
      await send('Input.dispatchMouseEvent', {
        type: 'mouseReleased',
        x: info.x,
        y: info.y,
        button: 'left',
        clickCount: 1,
      });
    } else {
      await evalJs(`document.querySelector(${JSON.stringify(selector)}).click()`);
    }
  }

  async function type(selector, text, { clear = true } = {}) {
    const found = await evalJs(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return false;
      el.focus();
      if (${JSON.stringify(Boolean(clear))} && 'value' in el) {
        el.value = '';
        el.dispatchEvent(new Event('input', { bubbles: true }));
      }
      return true;
    })()`);
    if (!found) {
      throw new Error(`type: element not found for selector "${selector}"`);
    }
    await send('Input.insertText', { text: String(text) });
  }

  async function checkLayoutNoHorizontalOverflow() {
    return evalJs(
      'document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1',
    );
  }

  async function close() {
    if (closed) return;
    closed = true;
    await cleanupProcessAndDir();
  }

  return {
    userDataDir,
    goto,
    reload,
    evalJs,
    click,
    type,
    waitFor,
    getErrors() {
      return errors.slice();
    },
    getConsoleLogs() {
      return consoleLogs.slice();
    },
    clearErrors() {
      errors.length = 0;
    },
    checkLayoutNoHorizontalOverflow,
    sendCdp: send,
    close,
  };
}
