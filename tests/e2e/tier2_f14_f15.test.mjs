import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import test from 'node:test';

import { launchCdpBrowser } from './lib/cdp_driver.mjs';
import { createSandbox, needsChrome, resolveRecodeBin } from './lib/env.mjs';
import { createChunkGate, startMockAnthropicServer } from './lib/mock_providers.mjs';
import { spawnPty } from './lib/pty_driver.mjs';

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitForTuiReady(pty, timeoutMs = 10_000) {
  const altWait = pty.waitFor(/\x1b\[\?1049h/, { timeoutMs, strip: false });
  const replWait = pty.waitFor(/^recode> /m, { timeoutMs, strip: true }).then((hit) => {
    assert.fail(`Expected ratatui TUI, not plain line REPL prompt:\n${hit.transcript}`);
  });
  altWait.catch(() => {});
  replWait.catch(() => {});
  await Promise.race([altWait, replWait]);
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const stripped = pty.read({ strip: true }).trim();
    if (/^recode> /m.test(stripped)) {
      assert.fail(`Expected ratatui TUI, not plain line REPL prompt:\n${stripped}`);
    }
    if (stripped.length > 0) {
      return stripped;
    }
    await sleep(30);
  }
  throw new Error('Timed out waiting for non-empty TUI render after alt-screen');
}

async function startDashboard(sandbox, extraArgs = [], extraEnv = {}) {
  const recodeBin = await resolveRecodeBin();
  const proc = spawn(
    recodeBin,
    ['dashboard', '--port', '0', '--project', sandbox.projectDir, ...extraArgs],
    {
      cwd: sandbox.projectDir,
      env: { ...sandbox.env, ...extraEnv },
      stdio: ['ignore', 'pipe', 'pipe'],
    },
  );

  let stdout = '';
  let stderr = '';
  proc.stdout.on('data', (chunk) => {
    stdout += chunk.toString('utf8');
  });
  proc.stderr.on('data', (chunk) => {
    stderr += chunk.toString('utf8');
  });

  const url = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(new Error(`Dashboard did not print URL within 10s.\nstdout:\n${stdout}\nstderr:\n${stderr}`));
    }, 10_000);

    proc.once('exit', (code, signal) => {
      clearTimeout(timer);
      reject(
        new Error(
          `Dashboard exited early (code=${code}, signal=${signal}).\nstdout:\n${stdout}\nstderr:\n${stderr}`,
        ),
      );
    });

    proc.stdout.on('data', () => {
      const m = stdout.match(/http:\/\/127\.0\.0\.1:\d+\/#([a-f0-9]{64})/);
      if (m) {
        clearTimeout(timer);
        resolve(m[0]);
      }
    });
  });

  const parsed = new URL(url);
  return {
    proc,
    url,
    origin: parsed.origin,
    host: parsed.host,
    port: Number(parsed.port),
    token: parsed.hash.slice(1),
    stdout: () => stdout,
    stderr: () => stderr,
    async stop() {
      if (proc.exitCode !== null || proc.signalCode !== null) return;
      const exitPromise = new Promise((resolve) => proc.once('exit', resolve));
      proc.kill('SIGINT');
      const winner = await Promise.race([
        exitPromise.then(() => 'exited'),
        sleep(3000).then(() => 'timeout'),
      ]);
      if (winner === 'timeout' && proc.exitCode === null && proc.signalCode === null) {
        proc.kill('SIGKILL');
        await exitPromise;
      }
    },
  };
}

async function waitForDashboardReady(cdp, timeoutMs = 10_000) {
  await cdp.waitFor(
    () => {
      const conn = document.getElementById('connection-text')?.textContent?.trim();
      const sendBtn = document.getElementById('send');
      return conn === 'Connected' && sendBtn && !sendBtn.disabled;
    },
    { timeoutMs },
  );
}

async function connectDashboardCdp(url, { viewport = { width: 1280, height: 800 } } = {}) {
  const cdp = await launchCdpBrowser({ viewport });
  try {
    await cdp.goto(url);
    await waitForDashboardReady(cdp);
    assert.equal(await cdp.evalJs('location.hash'), '', 'Fragment token must be stripped from URL');
    return cdp;
  } catch (err) {
    await cdp.close();
    throw err;
  }
}

async function submitTask(cdp, text) {
  await cdp.type('#prompt', text);
  await cdp.click('#send');
}

async function approvePermissionIfShown(cdp, targetText, timeoutMs = 10_000) {
  const deadline = Date.now() + timeoutMs;
  let approved = false;
  while (Date.now() < deadline) {
    const state = await cdp.evalJs(`(() => {
      const timeline = document.getElementById('timeline')?.textContent || '';
      const q = document.getElementById('question');
      const qVisible = Boolean(q && !q.hidden);
      const sendBtn = document.getElementById('send');
      const cutBtn = document.getElementById('cut');
      const turnComplete = Boolean(sendBtn && !sendBtn.disabled && (!cutBtn || cutBtn.disabled));
      return { timeline, qVisible, turnComplete };
    })()`);
    if (state.timeline.includes(targetText) && state.turnComplete) {
      return;
    }
    if (state.qVisible && !approved) {
      const clicked = await cdp.evalJs(`(() => {
        const btns = Array.from(document.querySelectorAll('#question-options button'));
        const allow = btns.find((b) => /allow/i.test(b.textContent || '')) || btns[0];
        if (!allow) return false;
        allow.click();
        return true;
      })()`);
      if (clicked) approved = true;
    }
    await sleep(50);
  }
  throw new Error(`Timed out waiting for "${targetText}" and turn completion in #timeline`);
}

function rawHttpRequest({ port, method = 'GET', reqPath = '/', headers = {}, body = null }) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        hostname: '127.0.0.1',
        port,
        path: reqPath,
        method,
        headers,
      },
      (res) => {
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => {
          resolve({
            status: res.statusCode,
            headers: res.headers,
            body: Buffer.concat(chunks).toString('utf8'),
          });
        });
      },
    );
    req.on('error', reject);
    if (body !== null) req.write(body);
    req.end();
  });
}

function rawWsHandshake({ port, host, origin, protocol }) {
  return new Promise((resolve, reject) => {
    const headers = {
      Host: host,
      Connection: 'Upgrade',
      Upgrade: 'websocket',
      'Sec-WebSocket-Version': '13',
      'Sec-WebSocket-Key': crypto.randomBytes(16).toString('base64'),
    };
    if (origin !== undefined) headers.Origin = origin;
    if (protocol !== undefined) headers['Sec-WebSocket-Protocol'] = protocol;

    const req = http.request({
      hostname: '127.0.0.1',
      port,
      path: '/session',
      headers,
    });
    req.on('response', (res) => {
      res.resume();
      resolve(res.statusCode);
    });
    req.on('upgrade', (res, socket) => {
      socket.destroy();
      resolve(res.statusCode);
    });
    req.on('error', reject);
    req.end();
  });
}

function encodeWsFrame(opcode, payloadBuf) {
  const maskKey = crypto.randomBytes(4);
  const len = payloadBuf.length;
  let header;
  if (len < 126) {
    header = Buffer.alloc(2);
    header[0] = 0x80 | opcode;
    header[1] = 0x80 | len;
  } else if (len < 65536) {
    header = Buffer.alloc(4);
    header[0] = 0x80 | opcode;
    header[1] = 0x80 | 126;
    header.writeUInt16BE(len, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = 0x80 | opcode;
    header[1] = 0x80 | 127;
    header.writeBigUInt64BE(BigInt(len), 2);
  }
  const masked = Buffer.allocUnsafe(len);
  for (let i = 0; i < len; i += 1) {
    masked[i] = payloadBuf[i] ^ maskKey[i % 4];
  }
  return Buffer.concat([header, maskKey, masked]);
}

async function connectRawWs(dashboard) {
  return new Promise((resolve, reject) => {
    const req = http.request({
      hostname: '127.0.0.1',
      port: dashboard.port,
      path: '/session',
      headers: {
        Host: dashboard.host,
        Origin: dashboard.origin,
        Connection: 'Upgrade',
        Upgrade: 'websocket',
        'Sec-WebSocket-Version': '13',
        'Sec-WebSocket-Key': crypto.randomBytes(16).toString('base64'),
        'Sec-WebSocket-Protocol': `recode-v1.${dashboard.token}`,
      },
    });

    req.on('response', (res) => {
      res.resume();
      reject(new Error(`Expected WS 101 upgrade, got HTTP ${res.statusCode}`));
    });
    req.on('error', reject);
    req.on('upgrade', (res, socket, head) => {
      let rxBuf = head && head.length > 0 ? Buffer.from(head) : Buffer.alloc(0);
      let fragChunks = [];
      const messages = [];
      let closedInfo = null;
      const waiters = new Set();

      function notify() {
        for (const w of Array.from(waiters)) {
          if (w.check()) {
            waiters.delete(w);
            clearTimeout(w.timer);
            w.resolve();
          }
        }
      }

      function parseFrames() {
        while (rxBuf.length >= 2) {
          const b0 = rxBuf[0];
          const b1 = rxBuf[1];
          const fin = (b0 & 0x80) !== 0;
          const opcode = b0 & 0x0f;
          const masked = (b1 & 0x80) !== 0;
          let len = b1 & 0x7f;
          let offset = 2;
          if (len === 126) {
            if (rxBuf.length < offset + 2) return;
            len = rxBuf.readUInt16BE(offset);
            offset += 2;
          } else if (len === 127) {
            if (rxBuf.length < offset + 8) return;
            len = Number(rxBuf.readBigUInt64BE(offset));
            offset += 8;
          }
          if (masked) {
            if (rxBuf.length < offset + 4) return;
            offset += 4;
          }
          if (rxBuf.length < offset + len) return;
          const payload = rxBuf.subarray(offset, offset + len);
          rxBuf = rxBuf.subarray(offset + len);

          if (opcode === 0x1 || opcode === 0x0) {
            fragChunks.push(payload);
            if (fin) {
              const raw = Buffer.concat(fragChunks).toString('utf8');
              fragChunks = [];
              let json = null;
              try {
                json = JSON.parse(raw);
              } catch {
                json = null;
              }
              messages.push({ raw, json });
            }
          } else if (opcode === 0x9) {
            socket.write(encodeWsFrame(0xA, payload));
          } else if (opcode === 0x8) {
            const closeCode = payload.length >= 2 ? payload.readUInt16BE(0) : null;
            closedInfo = { code: closeCode };
          }
        }
        notify();
      }

      socket.on('data', (chunk) => {
        rxBuf = Buffer.concat([rxBuf, chunk]);
        parseFrames();
      });
      socket.on('close', () => {
        if (!closedInfo) closedInfo = { code: null };
        notify();
      });
      parseFrames();

      resolve({
        messages,
        isClosed: () => closedInfo !== null,
        closedInfo: () => closedInfo,
        sendText(text) {
          socket.write(encodeWsFrame(0x1, Buffer.from(text, 'utf8')));
        },
        waitForMessage(pred, timeoutMs = 5000, startIndex = 0) {
          const hit = messages.slice(startIndex).find(pred);
          if (hit) return Promise.resolve(hit);
          if (closedInfo) {
            return Promise.reject(new Error(`WS closed (${closedInfo.code}) before expected message`));
          }
          return new Promise((resWait, rejWait) => {
            const w = {
              check() {
                const found = messages.slice(startIndex).find(pred);
                if (found) {
                  w.result = found;
                  return true;
                }
                if (closedInfo) {
                  w.error = new Error(`WS closed (${closedInfo.code}) before expected message`);
                  return true;
                }
                return false;
              },
              resolve() {
                if (w.error) rejWait(w.error);
                else resWait(w.result);
              },
              timer: setTimeout(() => {
                waiters.delete(w);
                rejWait(new Error(`Timed out after ${timeoutMs}ms waiting for WS message`));
              }, timeoutMs),
            };
            waiters.add(w);
          });
        },
        waitForClose(timeoutMs = 5000) {
          if (closedInfo) return Promise.resolve(closedInfo);
          return new Promise((resWait, rejWait) => {
            const w = {
              check: () => closedInfo !== null,
              resolve: () => resWait(closedInfo),
              timer: setTimeout(() => {
                waiters.delete(w);
                rejWait(new Error('Timed out waiting for WS close'));
              }, timeoutMs),
            };
            waiters.add(w);
          });
        },
        close() {
          try {
            socket.destroy();
          } catch {
            // ignore
          }
        },
      });
    });
    req.end();
  });
}

// ============================================================================
// Tier 2 — F14: Terminal UI Boundaries & Error Handling [5 tests]
// ============================================================================

test('F14: PTY TUI survives dynamic terminal resize (24x80 -> 40x120 -> 12x40) without panic', async () => {
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'f14-t2-resize' });
  // One chunk per reply: a reply streamed in parts can reach the terminal across two frames with a
  // spinner redraw between them, so the marker never appears whole in the raw output.
  const server = await startMockAnthropicServer([
    { model: 'claude-sonnet-5-5', text: 'RESIZE_REPLY_1', chunks: 1 },
    { model: 'claude-sonnet-5-5', text: 'RESIZE_REPLY_2', chunks: 1 },
  ]);

  let pty;
  try {
    pty = await spawnPty(
      recodeBin,
      ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        cwd: sandbox.projectDir,
        env: {
          ...sandbox.env,
          ANTHROPIC_BASE_URL: server.baseUrl,
          ANTHROPIC_API_KEY: 'sk-ant-mock-test',
        },
        rows: 24,
        cols: 80,
      },
    );

    await waitForTuiReady(pty);

    pty.resize(40, 120);
    await sleep(80);
    pty.write('Turn at 40x120');
    pty.sendKeys('Enter');
    await pty.waitFor('RESIZE_REPLY_1', { timeoutMs: 10_000 });

    pty.resize(12, 40);
    await sleep(80);
    pty.write('Turn at 12x40');
    pty.sendKeys('Enter');
    await pty.waitFor('RESIZE_REPLY_2', { timeoutMs: 10_000 });

    const transcript = pty.read({ strip: true });
    assert.equal(/panicked at|RUST_BACKTRACE/i.test(transcript), false);

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);
  } finally {
    await pty?.close();
    await server.close();
    sandbox.cleanup();
  }
});

test('F14: PTY TUI handles narrow 10x30 viewport and long wrapping Unicode/CJK/emoji text cleanly', async () => {
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'f14-t2-narrow-unicode' });
  const longUnicode = `${'ASCII_WRAP_'.repeat(6)}中文测试排版验证_e\u0301_🚀🔥✅ U_END_99`;
  const server = await startMockAnthropicServer([
    { model: 'claude-sonnet-5-5', text: longUnicode },
  ]);

  let pty;
  try {
    pty = await spawnPty(
      recodeBin,
      ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        cwd: sandbox.projectDir,
        env: {
          ...sandbox.env,
          ANTHROPIC_BASE_URL: server.baseUrl,
          ANTHROPIC_API_KEY: 'sk-ant-mock-test',
        },
        rows: 10,
        cols: 30,
      },
    );

    await waitForTuiReady(pty);
    pty.write('Render long unicode');
    pty.sendKeys('Enter');

    await pty.waitFor('U_END_99', { timeoutMs: 10_000 });
    const stripped = pty.read({ strip: true });
    assert.equal(/panicked at|RUST_BACKTRACE/i.test(stripped), false);
    assert.equal(stripped.includes('\ufffd'), false, 'Valid UTF-8 must not produce U+FFFD corruption');
    assert.ok(stripped.includes('中文') && stripped.includes('🚀'));

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);
  } finally {
    await pty?.close();
    await server.close();
    sandbox.cleanup();
  }
});

test('F14: PTY TUI sanitizes ANSI escape sequences and bidi overrides in model and tool output', async () => {
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'f14-t2-sanitize' });
  sandbox.writeFile('hostile.txt', '\x1b]2;TOOL_PWN\x07\u202eTOOL_RTL SAFE_TOOL_TAIL\n');

  const server = await startMockAnthropicServer([
    {
      model: 'claude-sonnet-5-5',
      toolCalls: [
        { id: 'toolu_read_hostile', name: 'read_file', input: { path: 'hostile.txt' } },
      ],
    },
    {
      model: 'claude-sonnet-5-5',
      text: '\x1b]2;PWNED_TITLE\x07\x1b[2J\x1b[31mFAKE_RED\x1b[0m\u202eEVIL_RTL\u061cARAB_DIR SAFE_MODEL_TAIL',
    },
  ]);

  let pty;
  try {
    pty = await spawnPty(
      recodeBin,
      ['--no-save', '--gate', 'free', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        cwd: sandbox.projectDir,
        env: {
          ...sandbox.env,
          ANTHROPIC_BASE_URL: server.baseUrl,
          ANTHROPIC_API_KEY: 'sk-ant-mock-test',
        },
        rows: 32,
        cols: 100,
      },
    );

    await waitForTuiReady(pty);
    pty.write('Read hostile.txt');
    pty.sendKeys('Enter');

    await pty.waitFor('SAFE_MODEL_TAIL', { timeoutMs: 10_000 });
    const rawText = pty.rawBuffer().toString('utf8');
    const stripped = pty.read({ strip: true });

    assert.equal(rawText.includes('\x1b]2;PWNED_TITLE'), false, 'Model OSC title injection must be sanitized');
    assert.equal(rawText.includes('\x1b]2;TOOL_PWN'), false, 'Tool OSC title injection must be sanitized');
    assert.equal(rawText.includes('\u202e'), false, 'Raw RLO U+202E must not be emitted to terminal');
    assert.equal(rawText.includes('\u061c'), false, 'Raw ALM U+061C must not be emitted to terminal');
    assert.ok(stripped.includes('SAFE_MODEL_TAIL'));

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);
  } finally {
    await pty?.close();
    await server.close();
    sandbox.cleanup();
  }
});

test('F14: PTY TUI cancels mid-stream on Ctrl-C and remains responsive for follow-up turn', async () => {
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'f14-t2-ctrlc' });
  const gate = createChunkGate({ initiallyOpen: 3 });
  const server = await startMockAnthropicServer([
    {
      model: 'claude-sonnet-5-5',
      blocks: [{ type: 'text', deltas: ['CANCEL_PART_1 ', 'CANCEL_PART_2_NEVER'] }],
      gate,
    },
    {
      model: 'claude-sonnet-5-5',
      text: 'AFTER_CTRLC_OK',
    },
  ]);

  let pty;
  try {
    pty = await spawnPty(
      recodeBin,
      ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        cwd: sandbox.projectDir,
        env: {
          ...sandbox.env,
          ANTHROPIC_BASE_URL: server.baseUrl,
          ANTHROPIC_API_KEY: 'sk-ant-mock-test',
        },
        rows: 32,
        cols: 100,
      },
    );

    await waitForTuiReady(pty);
    pty.write('Start gated turn');
    pty.sendKeys('Enter');

    await gate.waitUntilBlocked(3, 10_000);
    await pty.waitFor('CANCEL_PART_1', { timeoutMs: 10_000 });

    pty.sendKeys('CtrlC');

    // Wait for gated SSE stream to abort/drain on cancellation
    const drainDeadline = Date.now() + 5000;
    while (gate.blockedIndices().length > 0 && Date.now() < drainDeadline) {
      await sleep(30);
    }
    assert.deepEqual(gate.blockedIndices(), [], 'Ctrl-C must abort/unblock active SSE request');
    assert.equal(pty.read({ strip: true }).includes('CANCEL_PART_2_NEVER'), false);

    pty.write('Follow-up after cancel');
    pty.sendKeys('Enter');
    await pty.waitFor('AFTER_CTRLC_OK', { timeoutMs: 10_000 });

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);
  } finally {
    await pty?.close();
    await server.close();
    sandbox.cleanup();
  }
});

test('F14: PTY TUI handles invalid slash command and empty submit without contacting provider', async () => {
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'f14-t2-slash-empty' });
  const server = await startMockAnthropicServer([
    { model: 'claude-sonnet-5-5', text: 'SHOULD_NOT_BE_CALLED' },
  ]);

  let pty;
  try {
    pty = await spawnPty(
      recodeBin,
      ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        cwd: sandbox.projectDir,
        env: {
          ...sandbox.env,
          ANTHROPIC_BASE_URL: server.baseUrl,
          ANTHROPIC_API_KEY: 'sk-ant-mock-test',
        },
        rows: 32,
        cols: 100,
      },
    );

    await waitForTuiReady(pty);

    // Empty submit
    pty.sendKeys('Enter');
    await sleep(150);
    assert.equal(server.requests.length, 0, 'Empty input must not call provider');

    // Invalid slash command
    pty.write('/notacommand');
    pty.sendKeys('Enter');
    const afterSlashIdx = pty.read().length;
    await pty.waitFor(/unknown|invalid|unrecognized|not found|\/help/i, {
      fromIndex: afterSlashIdx,
      timeoutMs: 10_000,
    });
    assert.equal(server.requests.length, 0, 'Invalid slash command must not call provider');

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);
  } finally {
    await pty?.close();
    await server.close();
    sandbox.cleanup();
  }
});

// ============================================================================
// Tier 2 — F15: Web Dashboard Security, Resilience & Edge Cases [5 tests]
// ============================================================================

test('F15: dashboard prevents XSS and sanitizes bidi overrides in Markdown and diff rendering', { skip: needsChrome() }, async () => {
  const sandbox = createSandbox({ name: 'f15-t2-xss-bidi' });
  sandbox.writeFile('target.txt', 'safe_line\n');

  const hostileMarkdown = [
    '<img src=x onerror="window.__xss=1">',
    '',
    '<script>window.__xss2=1</script>',
    '',
    '[click me](javascript:window.__xss3=1)',
    '',
    'Bidi \u202ehidden \u061cdir END_XSS_CHECK',
  ].join('\n');

  const server = await startMockAnthropicServer([
    {
      model: 'claude-sonnet-5-5',
      toolCalls: [
        {
          id: 'toolu_xss_edit',
          name: 'edit_file',
          input: {
            path: 'target.txt',
            old_text: 'safe_line',
            new_text: '<script>window.__xss_diff=1</script>',
          },
        },
      ],
    },
    {
      model: 'claude-sonnet-5-5',
      text: hostileMarkdown,
    },
  ]);

  let dashboard;
  let cdp;
  try {
    dashboard = await startDashboard(
      sandbox,
      ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-mock-test',
      },
    );
    cdp = await connectDashboardCdp(dashboard.url);

    await submitTask(cdp, 'Render hostile content');
    await approvePermissionIfShown(cdp, 'END_XSS_CHECK', 10_000);

    const check = await cdp.evalJs(`(() => {
      for (const d of document.querySelectorAll('#timeline details')) d.open = true;
      const timeline = document.getElementById('timeline');
      const text = timeline?.textContent || '';
      return {
        xss1: window.__xss,
        xss2: window.__xss2,
        xss3: window.__xss3,
        xssDiff: window.__xss_diff,
        scriptCount: timeline.querySelectorAll('script').length,
        imgOnerrorCount: timeline.querySelectorAll('img[onerror]').length,
        jsLinkCount: timeline.querySelectorAll('a[href^="javascript:"], a[href^="JAVASCRIPT:"]').length,
        hasRaw202e: text.includes('\\u202e'),
        hasRaw061c: text.includes('\\u061c'),
      };
    })()`);

    assert.equal(check.xss1, undefined);
    assert.equal(check.xss2, undefined);
    assert.equal(check.xss3, undefined);
    assert.equal(check.xssDiff, undefined);
    assert.equal(check.scriptCount, 0);
    assert.equal(check.imgOnerrorCount, 0);
    assert.equal(check.jsLinkCount, 0);
    assert.equal(check.hasRaw202e, false, 'Raw U+202E bidi override must be sanitized');
    assert.equal(check.hasRaw061c, false, 'Raw U+061C bidi override must be sanitized');
    assert.deepEqual(cdp.getErrors(), []);
  } finally {
    await cdp?.close();
    await dashboard?.stop();
    await server.close();
    sandbox.cleanup();
  }
});

test('F15: dashboard enforces HTTP Host, Origin, Sec-WebSocket-Protocol, CSP headers, and #token stripping', { skip: needsChrome() }, async () => {
  const sandbox = createSandbox({ name: 'f15-t2-security' });
  const server = await startMockAnthropicServer([
    { model: 'claude-sonnet-5-5', text: 'SEC_OK' },
  ]);

  let dashboard;
  let cdp;
  try {
    dashboard = await startDashboard(
      sandbox,
      ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-mock-test',
      },
    );

    // 1. Wrong Host -> 403
    const badHost = await rawHttpRequest({
      port: dashboard.port,
      reqPath: '/',
      headers: { Host: 'attacker.example:1234' },
    });
    assert.equal(badHost.status, 403);

    // 2. Valid Host -> 200 with strict security headers
    const goodGet = await rawHttpRequest({
      port: dashboard.port,
      reqPath: '/',
      headers: { Host: dashboard.host },
    });
    assert.equal(goodGet.status, 200);
    const csp = goodGet.headers['content-security-policy'] || '';
    assert.ok(csp.includes("default-src 'none'"), `Missing default-src 'none' in CSP: ${csp}`);
    assert.ok(csp.includes("script-src 'self'"), `Missing script-src 'self' in CSP: ${csp}`);
    assert.ok(csp.includes("base-uri 'none'"), `Missing base-uri 'none' in CSP: ${csp}`);
    assert.ok(csp.includes("form-action 'none'"), `Missing form-action 'none' in CSP: ${csp}`);
    assert.ok(csp.includes("frame-ancestors 'none'"), `Missing frame-ancestors 'none' in CSP: ${csp}`);
    assert.equal(goodGet.headers['x-content-type-options'], 'nosniff');
    assert.equal(goodGet.headers['x-frame-options'], 'DENY');
    assert.equal(goodGet.headers['referrer-policy'], 'no-referrer');
    assert.ok((goodGet.headers['cache-control'] || '').includes('no-store'));

    // 3. WS /session checks
    assert.equal(
      await rawWsHandshake({
        port: dashboard.port,
        host: dashboard.host,
        origin: 'https://attacker.example',
        protocol: `recode-v1.${dashboard.token}`,
      }),
      403,
      'Wrong Origin must return 403',
    );
    assert.equal(
      await rawWsHandshake({
        port: dashboard.port,
        host: 'attacker.example',
        origin: dashboard.origin,
        protocol: `recode-v1.${dashboard.token}`,
      }),
      403,
      'Wrong Host must return 403',
    );
    assert.equal(
      await rawWsHandshake({
        port: dashboard.port,
        host: dashboard.host,
        origin: dashboard.origin,
        protocol: undefined,
      }),
      403,
      'Missing Sec-WebSocket-Protocol must return 403',
    );
    assert.equal(
      await rawWsHandshake({
        port: dashboard.port,
        host: dashboard.host,
        origin: dashboard.origin,
        protocol: `recode-v1.${'0'.repeat(64)}`,
      }),
      403,
      'Wrong token must return 403',
    );

    // 4. Chrome CDP strips #token from URL bar
    cdp = await connectDashboardCdp(dashboard.url);
    assert.equal(await cdp.evalJs('location.hash'), '');
    assert.equal((await cdp.evalJs('location.href')).includes(dashboard.token), false);
    assert.deepEqual(cdp.getErrors(), []);
  } finally {
    await cdp?.close();
    await dashboard?.stop();
    await server.close();
    sandbox.cleanup();
  }
});

test('F15: dashboard has zero console/page errors and zero horizontal overflow across 1280x800 and 390x844', { skip: needsChrome() }, async () => {
  const sandbox = createSandbox({ name: 'f15-t2-responsive' });
  sandbox.writeFile('layout.txt', 'before\n');

  const longLine = [
    '# Responsive Check',
    '',
    `Unbroken_${'X'.repeat(200)}_End`,
    '',
    '```txt',
    'Y'.repeat(180),
    '```',
    '',
    'RESPONSIVE_END_OK',
  ].join('\n');

  const server = await startMockAnthropicServer([
    {
      model: 'claude-sonnet-5-5',
      toolCalls: [
        {
          id: 'toolu_layout_edit',
          name: 'edit_file',
          input: { path: 'layout.txt', old_text: 'before', new_text: 'after' },
        },
      ],
    },
    {
      model: 'claude-sonnet-5-5',
      text: longLine,
    },
  ]);

  let dashboard;
  let cdp;
  try {
    dashboard = await startDashboard(
      sandbox,
      ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-mock-test',
      },
    );
    cdp = await connectDashboardCdp(dashboard.url, { viewport: { width: 1280, height: 800 } });

    await submitTask(cdp, 'Check layout overflow');
    await approvePermissionIfShown(cdp, 'RESPONSIVE_END_OK', 10_000);
    const renderedTimeline = await cdp.evalJs('document.getElementById("timeline")?.textContent || ""');
    assert.equal(renderedTimeline.includes('Y'.repeat(20)), true, 'Expected full code block content before overflow check');

    assert.equal(
      await cdp.checkLayoutNoHorizontalOverflow(),
      true,
      'Desktop 1280x800 must have zero horizontal overflow',
    );

    // Switch to mobile viewport
    await cdp.sendCdp('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true,
    });
    await sleep(100);
    assert.equal(
      await cdp.checkLayoutNoHorizontalOverflow(),
      true,
      'Mobile 390x844 must have zero horizontal overflow',
    );

    // Toggle secondary views (Swarm / Takes if present) and re-check mobile overflow
    await cdp.evalJs(`(() => {
      const btn = Array.from(document.querySelectorAll('button, [role="tab"]')).find((el) =>
        /swarm/i.test((el.textContent || '') + ' ' + (el.getAttribute('aria-label') || '')),
      );
      if (btn) btn.click();
    })()`);
    await sleep(80);
    assert.equal(
      await cdp.checkLayoutNoHorizontalOverflow(),
      true,
      'Mobile 390x844 secondary view must have zero horizontal overflow',
    );

    assert.deepEqual(cdp.getErrors(), []);
  } finally {
    await cdp?.close();
    await dashboard?.stop();
    await server.close();
    sandbox.cleanup();
  }
});

test('F15: dashboard rejects oversized and malformed WS input safely and cancels mid-turn on Cut', { skip: needsChrome() }, async () => {
  const sandbox = createSandbox({ name: 'f15-t2-ws-cut' });
  const gate = createChunkGate({ initiallyOpen: 3 });
  const server = await startMockAnthropicServer([
    { model: 'claude-sonnet-5-5', text: 'WS_VALID_AFTER_BAD_OK' },
    {
      model: 'claude-sonnet-5-5',
      blocks: [{ type: 'text', deltas: ['CUT_PART_1 ', 'CUT_PART_2_NEVER'] }],
      gate,
    },
  ]);

  let dash1;
  let wsClient;
  let dash2;
  let cdp;
  try {
    // Part A: Malformed & oversized WS input does not crash server and valid turn works
    dash1 = await startDashboard(
      sandbox,
      ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-mock-test',
      },
    );

    wsClient = await connectRawWs(dash1);
    let idx = 0;

    // Malformed JSON
    wsClient.sendText('{not json');
    await wsClient.waitForMessage(
      (m) => m.json?.subtype === 'input_rejected' || m.json?.subtype === 'input_error' || m.json?.type === 'error',
      5000,
      idx,
    );
    idx = wsClient.messages.length;

    // Unknown type
    wsClient.sendText('{"type":"unknown_command_xyz"}');
    await wsClient.waitForMessage(
      (m) => m.json?.subtype === 'input_rejected' || m.json?.subtype === 'input_error' || m.json?.type === 'error',
      5000,
      idx,
    );
    idx = wsClient.messages.length;

    // Duplicate keys
    wsClient.sendText('{"type":"cut","type":"user"}');
    await wsClient.waitForMessage(
      (m) => m.json?.subtype === 'input_rejected' || m.json?.subtype === 'input_error' || m.json?.type === 'error',
      5000,
      idx,
    );
    idx = wsClient.messages.length;

    // Subsequent valid user turn still succeeds
    wsClient.sendText(
      JSON.stringify({
        type: 'user',
        delivery: 'line_up',
        message: { content: 'Valid after malformed inputs' },
      }),
    );
    await wsClient.waitForMessage(
      (m) => m.raw.includes('WS_VALID_AFTER_BAD_OK'),
      10_000,
      idx,
    );

    // Oversized > 16 KiB frame rejected cleanly (either JSON error or WS close) without crashing server
    wsClient.sendText(
      JSON.stringify({
        type: 'user',
        delivery: 'line_up',
        message: { content: 'A'.repeat(20_000) },
      }),
    );
    const oversizedOutcome = await Promise.race([
      wsClient
        .waitForMessage(
          (m) => m.json?.subtype === 'input_rejected' || m.json?.subtype === 'input_error' || m.json?.type === 'error',
          5000,
          wsClient.messages.length,
        )
        .then(
          (msg) => ({ kind: 'message', msg }),
          (err) => {
            if (wsClient.isClosed()) {
              return wsClient.waitForClose(5000).then((closeInfo) => ({ kind: 'closed', closeInfo }));
            }
            throw err;
          },
        ),
      wsClient.waitForClose(5000).then((closeInfo) => ({ kind: 'closed', closeInfo })),
    ]);
    assert.ok(
      oversizedOutcome.kind === 'message' || oversizedOutcome.kind === 'closed',
      'Expected oversized WS frame to yield rejection message or WS close',
    );
    assert.equal(dash1.proc.exitCode, null, 'Server must stay alive after oversized WS frame');
    const health = await rawHttpRequest({
      port: dash1.port,
      reqPath: '/',
      headers: { Host: dash1.host },
    });
    assert.equal(health.status, 200);

    wsClient.close();
    wsClient = null;
    await dash1.stop();
    dash1 = null;

    // Part B: Mid-turn Cut in Chrome CDP cancels gated SSE stream cleanly
    dash2 = await startDashboard(
      sandbox,
      ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-mock-test',
      },
    );
    cdp = await connectDashboardCdp(dash2.url);

    await submitTask(cdp, 'Run gated turn to cut');
    await gate.waitUntilBlocked(3, 10_000);
    await cdp.waitFor(
      () => (document.getElementById('timeline')?.textContent || '').includes('CUT_PART_1'),
      { timeoutMs: 10_000 },
    );

    // Trigger #cut and safely accept any confirm() dialog regardless of timing so CDP never deadlocks
    let dialogTimer = null;
    try {
      dialogTimer = setInterval(() => {
        cdp.sendCdp('Page.handleJavaScriptDialog', { accept: true }).catch(() => {});
      }, 40);
      await cdp.click('#cut');
      await cdp.waitFor(
        () => {
          const text = document.body.textContent || '';
          const cutBtn = document.getElementById('cut');
          return /stopped|cancelled|ready/i.test(text) && Boolean(cutBtn && cutBtn.disabled);
        },
        { timeoutMs: 10_000 },
      );
    } finally {
      if (dialogTimer) clearInterval(dialogTimer);
    }

    const timelineAfterCut = await cdp.evalJs('document.getElementById("timeline")?.textContent || ""');
    assert.equal(timelineAfterCut.includes('CUT_PART_2_NEVER'), false);
    assert.equal(dash2.proc.exitCode, null);
    assert.deepEqual(cdp.getErrors(), []);
  } finally {
    wsClient?.close();
    await cdp?.close();
    await dash1?.stop();
    await dash2?.stop();
    await server.close();
    sandbox.cleanup();
  }
});

test('F15: dashboard shows clean empty saved-takes state and returns clean 404/error on nonexistent take resume', { skip: needsChrome() }, async () => {
  const sandbox = createSandbox({ name: 'f15-t2-empty-archive' });
  const server = await startMockAnthropicServer([
    { model: 'claude-sonnet-5-5', text: 'HEALTHY_AFTER_404' },
  ]);

  let dashboard;
  let cdp;
  try {
    dashboard = await startDashboard(
      sandbox,
      ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-mock-test',
      },
    );
    cdp = await connectDashboardCdp(dashboard.url);

    // 1. Verify fresh RECODE_HOME shows empty state and saved-takes UI/API exists with 0 items
    const emptyStateVisible = await cdp.evalJs(() => {
      const el = document.getElementById('empty-state');
      return Boolean(el && !el.hidden);
    });
    assert.equal(emptyStateVisible, true);

    const authHeaders = {
      Host: dashboard.host,
      Origin: dashboard.origin,
      Authorization: `Bearer ${dashboard.token}`,
    };
    const listCandidates = ['/api/takes', '/api/sessions'];
    let discoveredListPath = null;
    for (const candidate of listCandidates) {
      let res = await rawHttpRequest({
        port: dashboard.port,
        reqPath: candidate,
        headers: authHeaders,
      });
      if (res.status === 401 || res.status === 403) {
        res = await rawHttpRequest({
          port: dashboard.port,
          reqPath: candidate,
          headers: { Host: dashboard.host, Origin: dashboard.origin },
        });
      }
      if (res.status === 200) {
        discoveredListPath = candidate;
        const parsed = JSON.parse(res.body);
        const items = Array.isArray(parsed) ? parsed : parsed.takes || parsed.sessions || [];
        assert.deepEqual(items, [], `Expected empty saved takes on fresh RECODE_HOME from ${candidate}`);
        break;
      }
    }

    const uiHasSavedTakesSection = await cdp.evalJs(`(() => {
      const nodes = Array.from(
        document.querySelectorAll(
          'button, [role="tab"], summary, h2, h3, nav, [id*="take"], [id*="session"], [class*="take"], [class*="session"]',
        ),
      );
      return nodes.some((n) => {
        if (n.closest('#session-config, #project, #start-project, #timeline, .facts')) {
          return false;
        }
        const label = (n.textContent || '') + ' ' + (n.getAttribute('aria-label') || '');
        return /\\b(saved|sessions|takes|history)\\b/i.test(label);
      });
    })()`);

    assert.ok(
      discoveredListPath !== null || uiHasSavedTakesSection,
      'Expected saved-takes API (/api/takes or /api/sessions) or saved-takes UI surface to exist',
    );

    // 2. Probe resuming a nonexistent take ID only when a saved-takes API endpoint exists (avoid pre-M5 Axum 404 false pass)
    if (discoveredListPath !== null) {
      const missingId = '00000000-0000-0000-0000-000000000000';
      const probePaths = [
        { method: 'POST', path: `${discoveredListPath}/${missingId}/resume` },
        { method: 'GET', path: `${discoveredListPath}/${missingId}` },
      ];
      for (const probe of probePaths) {
        let res = await rawHttpRequest({
          port: dashboard.port,
          method: probe.method,
          reqPath: probe.path,
          headers: authHeaders,
        });
        if (res.status === 401 || res.status === 403) {
          res = await rawHttpRequest({
            port: dashboard.port,
            method: probe.method,
            reqPath: probe.path,
            headers: { Host: dashboard.host, Origin: dashboard.origin },
          });
        }
        assert.ok(
          res.status === 404 || res.status === 400,
          `Expected clean 404/400 for ${probe.method} ${probe.path}, got ${res.status}`,
        );
        assert.ok(res.status < 500, `Unexpected 5xx error for ${probe.path}`);
      }
    }

    // 3. Server stays healthy and still serves live turns
    await submitTask(cdp, 'Confirm healthy after unknown take probe');
    await cdp.waitFor(
      () => (document.getElementById('timeline')?.textContent || '').includes('HEALTHY_AFTER_404'),
      { timeoutMs: 10_000 },
    );
    assert.deepEqual(cdp.getErrors(), []);
  } finally {
    await cdp?.close();
    await dashboard?.stop();
    await server.close();
    sandbox.cleanup();
  }
});
