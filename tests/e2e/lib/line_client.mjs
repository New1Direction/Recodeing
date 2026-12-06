import { spawn } from 'node:child_process';
import { StringDecoder } from 'node:string_decoder';
import { recodeArgs } from './env.mjs';

function formatDiagnostics(entries, stderrText) {
  const tailEvents = entries
    .slice(-15)
    .map((e) => `  [${e.index} @${e.receivedAtMs.toFixed(1)}ms] ${e.raw}`)
    .join('\n');
  return [
    `Captured events (${entries.length} total, showing last ${Math.min(entries.length, 15)}):`,
    tailEvents || '  <none>',
    'Captured stderr:',
    stderrText.trim() || '  <empty>',
  ].join('\n');
}

function normalizeWaitOpts(optsOrTimeout) {
  if (typeof optsOrTimeout === 'number') {
    return { timeoutMs: optsOrTimeout, fromIndex: 0 };
  }
  return {
    timeoutMs: optsOrTimeout?.timeoutMs ?? 10_000,
    fromIndex: optsOrTimeout?.fromIndex ?? 0,
  };
}

export function spawnLineClient(binPath, args = [], { cwd, env, realDefaults = false } = {}) {
  const child = spawn(binPath, recodeArgs(binPath, args, { realDefaults }), {
    cwd,
    env: env || process.env,
    stdio: ['pipe', 'pipe', 'pipe'],
  });

  const events = [];
  const parseErrors = [];
  const stderrChunks = [];
  const waiters = new Set();
  const exitWaiters = new Set();

  const stdoutDecoder = new StringDecoder('utf8');
  let stdoutBuffer = '';
  let exitInfo = null;
  let spawnError = null;

  function stderr() {
    return Buffer.concat(stderrChunks).toString('utf8');
  }

  function flushWaitersWithError(err) {
    for (const waiter of Array.from(waiters)) {
      waiters.delete(waiter);
      clearTimeout(waiter.timer);
      waiter.reject(err);
    }
  }

  function checkWaitersForEntry(entry) {
    for (const waiter of Array.from(waiters)) {
      if (entry.index < waiter.fromIndex) continue;
      let matched = false;
      try {
        matched = Boolean(waiter.predicate(entry.data, entry));
      } catch (err) {
        waiters.delete(waiter);
        clearTimeout(waiter.timer);
        waiter.reject(err);
        continue;
      }
      if (matched) {
        waiters.delete(waiter);
        clearTimeout(waiter.timer);
        waiter.resolve(entry);
      }
    }
  }

  function processStdoutLine(rawLine) {
    const line = rawLine.replace(/\r$/, '');
    if (line.trim().length === 0) return;
    const receivedAtMs = performance.now();
    const receivedAtIso = new Date().toISOString();
    let data;
    try {
      data = JSON.parse(line);
    } catch (err) {
      parseErrors.push({ raw: line, error: err.message, receivedAtMs });
      return;
    }
    const entry = {
      index: events.length,
      data,
      raw: line,
      receivedAtMs,
      receivedAtIso,
    };
    events.push(entry);
    checkWaitersForEntry(entry);
  }

  child.stdout.on('data', (chunk) => {
    stdoutBuffer += stdoutDecoder.write(chunk);
    let nl = stdoutBuffer.indexOf('\n');
    while (nl !== -1) {
      const line = stdoutBuffer.slice(0, nl);
      stdoutBuffer = stdoutBuffer.slice(nl + 1);
      processStdoutLine(line);
      nl = stdoutBuffer.indexOf('\n');
    }
  });

  child.stderr.on('data', (chunk) => {
    stderrChunks.push(chunk);
  });

  child.on('error', (err) => {
    spawnError = err;
    flushWaitersWithError(err);
    for (const w of Array.from(exitWaiters)) {
      exitWaiters.delete(w);
      clearTimeout(w.timer);
      w.reject(err);
    }
  });

  child.on('close', (code, signal) => {
    stdoutBuffer += stdoutDecoder.end();
    let nl = stdoutBuffer.indexOf('\n');
    while (nl !== -1) {
      const line = stdoutBuffer.slice(0, nl);
      stdoutBuffer = stdoutBuffer.slice(nl + 1);
      processStdoutLine(line);
      nl = stdoutBuffer.indexOf('\n');
    }
    if (stdoutBuffer.length > 0) {
      processStdoutLine(stdoutBuffer);
      stdoutBuffer = '';
    }
    exitInfo = { code, signal };
    flushWaitersWithError(
      new Error(
        `Process exited (code=${code}, signal=${signal}) before matching event arrived.\n${formatDiagnostics(events, stderr())}`,
      ),
    );
    for (const w of Array.from(exitWaiters)) {
      exitWaiters.delete(w);
      clearTimeout(w.timer);
      w.resolve(exitInfo);
    }
  });

  function sendRaw(line) {
    if (!child.stdin || child.stdin.destroyed || !child.stdin.writable) {
      throw new Error('Cannot write to recode stdin: stream is closed');
    }
    const text = line.endsWith('\n') ? line : `${line}\n`;
    child.stdin.write(text, 'utf8');
  }

  function sendJson(obj) {
    sendRaw(JSON.stringify(obj));
  }

  function sendUser(content, { delivery, steer, role = 'user' } = {}) {
    const payload = {
      type: 'user',
      message: { role, content },
    };
    if (delivery !== undefined) payload.delivery = delivery;
    if (steer !== undefined) payload.steer = steer;
    sendJson(payload);
  }

  function sendAnswer(id, { value, dismissed } = {}) {
    const payload = { type: 'answer', id };
    if (dismissed !== undefined) {
      payload.dismissed = dismissed;
    } else if (value !== undefined) {
      payload.value = value;
    }
    sendJson(payload);
  }

  function sendCut() {
    sendJson({ type: 'cut' });
  }

  function sendUnsend(index) {
    sendJson({ type: 'unsend', index });
  }

  function sendBounce() {
    sendJson({ type: 'bounce' });
  }

  function sendShutdown() {
    sendJson({ type: 'shutdown' });
  }

  function sendShutdownAfterTurn() {
    sendJson({ type: 'shutdown_after_turn' });
  }

  function closeStdin() {
    if (child.stdin && !child.stdin.destroyed) {
      child.stdin.end();
    }
  }

  function waitForEvent(predicate, optsOrTimeout = 10_000) {
    const { timeoutMs, fromIndex } = normalizeWaitOpts(optsOrTimeout);

    for (let i = fromIndex; i < events.length; i += 1) {
      const entry = events[i];
      let matched = false;
      try {
        matched = Boolean(predicate(entry.data, entry));
      } catch (err) {
        return Promise.reject(err);
      }
      if (matched) {
        return Promise.resolve(entry);
      }
    }

    if (spawnError) {
      return Promise.reject(spawnError);
    }
    if (exitInfo) {
      return Promise.reject(
        new Error(
          `Process already exited (code=${exitInfo.code}, signal=${exitInfo.signal}) without matching event.\n${formatDiagnostics(events, stderr())}`,
        ),
      );
    }

    return new Promise((resolve, reject) => {
      const waiter = {
        predicate,
        fromIndex,
        resolve,
        reject,
        timer: null,
      };
      waiter.timer = setTimeout(() => {
        waiters.delete(waiter);
        reject(
          new Error(
            `Timed out after ${timeoutMs}ms waiting for line event.\n${formatDiagnostics(events, stderr())}`,
          ),
        );
      }, timeoutMs);
      waiters.add(waiter);
    });
  }

  function waitForInit(optsOrTimeout = 10_000) {
    return waitForEvent((e) => e.type === 'system' && e.subtype === 'init', optsOrTimeout);
  }

  function waitForSubtype(subtype, optsOrTimeout = 10_000) {
    return waitForEvent((e) => e.subtype === subtype, optsOrTimeout);
  }

  function waitForIdle(optsOrTimeout = 10_000) {
    return waitForEvent((e) => e.type === 'system' && e.subtype === 'idle', optsOrTimeout);
  }

  function waitForResult(optsOrTimeout = 10_000) {
    return waitForEvent((e) => e.type === 'result', optsOrTimeout);
  }

  function waitForExit(timeoutMs = 10_000) {
    if (exitInfo) return Promise.resolve(exitInfo);
    if (spawnError) return Promise.reject(spawnError);

    return new Promise((resolve, reject) => {
      const waiter = { resolve, reject, timer: null };
      waiter.timer = setTimeout(() => {
        exitWaiters.delete(waiter);
        reject(
          new Error(
            `Timed out after ${timeoutMs}ms waiting for process exit.\n${formatDiagnostics(events, stderr())}`,
          ),
        );
      }, timeoutMs);
      exitWaiters.add(waiter);
    });
  }

  function kill(sig = 'SIGTERM') {
    if (!exitInfo) {
      child.kill(sig);
    }
  }

  async function close(timeoutMs = 3000) {
    if (exitInfo) return exitInfo;
    closeStdin();
    try {
      return await waitForExit(Math.min(timeoutMs, 1000));
    } catch {
      kill('SIGTERM');
      try {
        return await waitForExit(Math.min(timeoutMs, 1500));
      } catch {
        kill('SIGKILL');
        return waitForExit(2000);
      }
    }
  }

  return {
    child,
    pid: child.pid,
    events,
    parseErrors,
    stderr,
    sendRaw,
    sendJson,
    sendUser,
    sendAnswer,
    sendCut,
    sendUnsend,
    sendBounce,
    sendShutdown,
    sendShutdownAfterTurn,
    closeStdin,
    waitForEvent,
    waitForInit,
    waitForSubtype,
    waitForIdle,
    waitForResult,
    waitForExit,
    kill,
    close,
  };
}
