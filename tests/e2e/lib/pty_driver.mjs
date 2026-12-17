import { spawn } from 'node:child_process';
import path from 'node:path';
import { StringDecoder } from 'node:string_decoder';
import { fileURLToPath } from 'node:url';
import { recodeArgs } from './env.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PTY_BRIDGE_PATH = path.join(__dirname, 'pty_driver.py');

const ANSI_PATTERN =
  // eslint-disable-next-line no-control-regex
  /\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b[@-Z\\-_]/g;

export function stripAnsi(str) {
  return String(str).replace(ANSI_PATTERN, '');
}

function stripAnsiWithMap(str) {
  const input = String(str);
  const matcher = new RegExp(ANSI_PATTERN.source, 'g');
  let clean = '';
  const rawOffsets = [];
  let lastIndex = 0;

  for (const m of input.matchAll(matcher)) {
    const start = m.index;
    for (let i = lastIndex; i < start; i += 1) {
      clean += input[i];
      rawOffsets.push(i);
    }
    lastIndex = start + m[0].length;
  }
  for (let i = lastIndex; i < input.length; i += 1) {
    clean += input[i];
    rawOffsets.push(i);
  }
  rawOffsets.push(input.length);
  return { text: clean, rawOffsets };
}

function findMatchRange(rawSlice, pattern, strip) {
  let target;
  let rawOffsets = null;
  if (strip) {
    const mapped = stripAnsiWithMap(rawSlice);
    target = mapped.text;
    rawOffsets = mapped.rawOffsets;
  } else {
    target = rawSlice;
  }

  let matchStart = -1;
  let matchEnd = -1;
  if (pattern instanceof RegExp) {
    const flags = pattern.flags.replace(/g/g, '');
    const re = new RegExp(pattern.source, flags);
    const m = re.exec(target);
    if (m) {
      matchStart = m.index;
      matchEnd = m.index + m[0].length;
    }
  } else {
    const needle = String(pattern);
    const idx = target.indexOf(needle);
    if (idx !== -1) {
      matchStart = idx;
      matchEnd = idx + needle.length;
    }
  }

  if (matchStart === -1) return null;
  const rawEnd = rawOffsets ? rawOffsets[matchEnd] : matchEnd;
  return { rawEnd, target };
}

const KEY_SEQUENCES = {
  Enter: '\r',
  Return: '\r',
  Tab: '\t',
  BackTab: '\x1b[Z',
  Esc: '\x1b',
  Escape: '\x1b',
  Backspace: '\x7f',
  CtrlC: '\x03',
  CtrlD: '\x04',
  CtrlL: '\x0c',
  CtrlU: '\x15',
  Up: '\x1b[A',
  Down: '\x1b[B',
  Right: '\x1b[C',
  Left: '\x1b[D',
  Home: '\x1b[H',
  End: '\x1b[F',
  PageUp: '\x1b[5~',
  PageDown: '\x1b[6~',
};

export async function spawnPty(
  cmd,
  args = [],
  { cwd, env, rows = 32, cols = 100, pythonBin = 'python3', realDefaults = false } = {},
) {
  const bridge = spawn(pythonBin, ['-u', PTY_BRIDGE_PATH], {
    cwd: cwd || process.cwd(),
    env: process.env,
    stdio: ['pipe', 'pipe', 'pipe'],
  });

  const rawChunks = [];
  const bridgeStderr = [];
  const rawDecoder = new StringDecoder('utf8');
  const bridgeStdoutDecoder = new StringDecoder('utf8');
  let rawDecoderEnded = false;
  let rawText = '';
  let stdoutLineBuf = '';
  let exitInfo = null;
  let spawnedResolve;
  let spawnedReject;
  const spawnedPromise = new Promise((resolve, reject) => {
    spawnedResolve = resolve;
    spawnedReject = reject;
  });

  const dataWaiters = new Set();
  const exitWaiters = new Set();
  let bridgeClosed = false;

  function sendBridgeCmd(obj) {
    if (bridgeClosed || !bridge.stdin.writable) {
      throw new Error('PTY bridge stdin is closed');
    }
    bridge.stdin.write(`${JSON.stringify(obj)}\n`, 'utf8');
  }

  function flushRawDecoder() {
    if (rawDecoderEnded) return;
    rawDecoderEnded = true;
    const tail = rawDecoder.end();
    if (tail) {
      rawText += tail;
    }
  }

  function rejectAllDataWaiters(makeError) {
    for (const w of Array.from(dataWaiters)) {
      dataWaiters.delete(w);
      clearTimeout(w.timer);
      w.reject(makeError(w));
    }
  }

  function checkDataWaiters() {
    for (const waiter of Array.from(dataWaiters)) {
      const slice = rawText.slice(waiter.fromIndex);
      const hit = findMatchRange(slice, waiter.pattern, waiter.strip);
      if (hit) {
        dataWaiters.delete(waiter);
        clearTimeout(waiter.timer);
        waiter.resolve({
          index: waiter.fromIndex + hit.rawEnd,
          transcript: hit.target,
          rawTranscript: rawText,
        });
      }
    }
  }

  function handleBridgeLine(rawLine) {
    const line = rawLine.trim();
    if (line.length === 0) return;
    let evt;
    try {
      evt = JSON.parse(line);
    } catch {
      evt = null;
    }
    if (!evt) return;

    if (evt.event === 'spawned') {
      spawnedResolve(evt.pid);
    } else if (evt.event === 'data') {
      const buf = Buffer.from(evt.data_b64, 'base64');
      rawChunks.push(buf);
      rawText += rawDecoder.write(buf);
      checkDataWaiters();
    } else if (evt.event === 'exit') {
      flushRawDecoder();
      checkDataWaiters();
      exitInfo = { code: evt.code, signal: evt.signal };
      rejectAllDataWaiters(
        (w) =>
          new Error(
            `PTY process exited (code=${exitInfo.code}, signal=${exitInfo.signal}) before matching ${String(w.pattern)}.\nTranscript:\n${stripAnsi(rawText)}`,
          ),
      );
      for (const w of Array.from(exitWaiters)) {
        exitWaiters.delete(w);
        clearTimeout(w.timer);
        w.resolve(exitInfo);
      }
    } else if (evt.event === 'error') {
      const err = new Error(
        `PTY bridge error: ${evt.message}\nTranscript:\n${stripAnsi(rawText)}`,
      );
      spawnedReject(err);
      rejectAllDataWaiters(() => err);
      for (const w of Array.from(exitWaiters)) {
        exitWaiters.delete(w);
        clearTimeout(w.timer);
        w.reject(err);
      }
    }
  }

  bridge.stderr.on('data', (chunk) => {
    bridgeStderr.push(chunk);
  });

  bridge.stdout.on('data', (chunk) => {
    stdoutLineBuf += bridgeStdoutDecoder.write(chunk);
    let nl = stdoutLineBuf.indexOf('\n');
    while (nl !== -1) {
      const line = stdoutLineBuf.slice(0, nl);
      stdoutLineBuf = stdoutLineBuf.slice(nl + 1);
      handleBridgeLine(line);
      nl = stdoutLineBuf.indexOf('\n');
    }
  });

  bridge.on('error', (err) => {
    bridgeClosed = true;
    spawnedReject(err);
    rejectAllDataWaiters(() => err);
    for (const w of Array.from(exitWaiters)) {
      exitWaiters.delete(w);
      clearTimeout(w.timer);
      w.reject(err);
    }
  });

  bridge.on('close', (code, signal) => {
    bridgeClosed = true;
    stdoutLineBuf += bridgeStdoutDecoder.end();
    let nl = stdoutLineBuf.indexOf('\n');
    while (nl !== -1) {
      const line = stdoutLineBuf.slice(0, nl);
      stdoutLineBuf = stdoutLineBuf.slice(nl + 1);
      handleBridgeLine(line);
      nl = stdoutLineBuf.indexOf('\n');
    }
    if (stdoutLineBuf.length > 0) {
      handleBridgeLine(stdoutLineBuf);
      stdoutLineBuf = '';
    }
    flushRawDecoder();
    checkDataWaiters();

    if (!exitInfo) {
      const err = new Error(
        `PTY bridge exited unexpectedly (code=${code}, signal=${signal}). stderr=${Buffer.concat(bridgeStderr).toString('utf8')}\nTranscript:\n${stripAnsi(rawText)}`,
      );
      spawnedReject(err);
      rejectAllDataWaiters(() => err);
      for (const w of Array.from(exitWaiters)) {
        exitWaiters.delete(w);
        clearTimeout(w.timer);
        w.reject(err);
      }
    }
  });

  sendBridgeCmd({
    cmd: 'spawn',
    argv: [cmd, ...recodeArgs(cmd, args, { realDefaults })],
    cwd: cwd || process.cwd(),
    env: env !== undefined ? env : process.env,
    rows,
    cols,
  });

  const pid = await spawnedPromise;

  return {
    pid,
    write(textOrBuffer) {
      const buf = Buffer.isBuffer(textOrBuffer)
        ? textOrBuffer
        : Buffer.from(String(textOrBuffer), 'utf8');
      sendBridgeCmd({ cmd: 'write', data_b64: buf.toString('base64') });
    },
    /** Types `text`, then presses Enter in a separate write, as a person would. */
    submit(text) {
      this.write(text);
      this.sendKeys('Enter');
    },
    sendKeys(name) {
      const seq = KEY_SEQUENCES[name];
      if (seq === undefined) {
        throw new Error(`Unknown key name "${name}". Valid keys: ${Object.keys(KEY_SEQUENCES).join(', ')}`);
      }
      sendBridgeCmd({ cmd: 'write', data_b64: Buffer.from(seq, 'utf8').toString('base64') });
    },
    resize(newRows, newCols) {
      sendBridgeCmd({ cmd: 'resize', rows: newRows, cols: newCols });
    },
    signal(sig = 'SIGTERM') {
      sendBridgeCmd({ cmd: 'signal', sig });
    },
    read({ strip = false } = {}) {
      return strip ? stripAnsi(rawText) : rawText;
    },
    rawBuffer() {
      return Buffer.concat(rawChunks);
    },
    waitFor(pattern, { timeoutMs = 10_000, fromIndex = 0, strip = true } = {}) {
      const slice = rawText.slice(fromIndex);
      const hit = findMatchRange(slice, pattern, strip);

      if (hit) {
        return Promise.resolve({
          index: fromIndex + hit.rawEnd,
          transcript: hit.target,
          rawTranscript: rawText,
        });
      }

      if (exitInfo) {
        return Promise.reject(
          new Error(
            `PTY process exited (code=${exitInfo.code}, signal=${exitInfo.signal}) before matching ${String(pattern)}.\nTranscript:\n${stripAnsi(rawText)}`,
          ),
        );
      }

      return new Promise((resolve, reject) => {
        const waiter = {
          pattern,
          fromIndex,
          strip,
          resolve,
          reject,
          timer: null,
        };
        waiter.timer = setTimeout(() => {
          dataWaiters.delete(waiter);
          reject(
            new Error(
              `Timed out after ${timeoutMs}ms waiting for PTY output matching ${String(pattern)}.\nTranscript:\n${stripAnsi(rawText)}`,
            ),
          );
        }, timeoutMs);
        dataWaiters.add(waiter);
      });
    },
    waitForExit(timeoutMs = 10_000) {
      if (exitInfo) return Promise.resolve(exitInfo);
      return new Promise((resolve, reject) => {
        const waiter = { resolve, reject, timer: null };
        waiter.timer = setTimeout(() => {
          exitWaiters.delete(waiter);
          reject(
            new Error(
              `Timed out after ${timeoutMs}ms waiting for PTY exit.\nTranscript:\n${stripAnsi(rawText)}`,
            ),
          );
        }, timeoutMs);
        exitWaiters.add(waiter);
      });
    },
    async close(timeoutMs = 3000) {
      if (!bridgeClosed) {
        try {
          sendBridgeCmd({ cmd: 'close', timeout_ms: timeoutMs });
        } catch {
          // Bridge already closing
        }
        await new Promise((resolve) => {
          if (bridgeClosed) {
            resolve();
            return;
          }
          const t = setTimeout(() => {
            bridge.kill('SIGKILL');
            resolve();
          }, timeoutMs + 1000);
          bridge.once('close', () => {
            clearTimeout(t);
            resolve();
          });
        });
      }
      return exitInfo;
    },
  };
}
