import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';

import { cargoTest } from './lib/cargo_driver.mjs';
import { launchCdpBrowser } from './lib/cdp_driver.mjs';
import { createSandbox, needsCargo, needsChrome, recodeArgs, resolveRecodeBin } from './lib/env.mjs';
import {
  createChunkGate,
  startMockAnthropicServer,
  startMockOpenAiResponsesServer,
} from './lib/mock_providers.mjs';
import { patchSteps } from './lib/patch_flow.mjs';
import { spawnPty, stripAnsi } from './lib/pty_driver.mjs';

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

// ============================================================================
// Tier 1 — F14: Terminal UI (crates/recode-tui) [5 tests]
// ============================================================================

test('F14: cargo test -p recode-tui headless TestBackend suite passes with non-zero tests', { timeout: 180_000, skip: needsCargo() }, async () => {
  const res = await cargoTest({ pkg: 'recode-tui', nocapture: false, timeoutMs: 180_000 });
  assert.equal(res.timedOut, false, `cargo test -p recode-tui timed out:\n${res.log}`);
  assert.equal(
    res.ok,
    true,
    `cargo test -p recode-tui failed (code=${res.code}):\nstdout:\n${res.stdout}\nstderr:\n${res.stderr}`,
  );

  const combined = `${res.stdout}\n${res.stderr}`;
  const matches = Array.from(
    combined.matchAll(/test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored/g),
  );
  assert.ok(matches.length > 0, `Expected cargo test summary lines, got:\n${combined}`);
  const totalPassed = matches.reduce((sum, m) => sum + Number(m[1]), 0);
  const totalFailed = matches.reduce((sum, m) => sum + Number(m[2]), 0);
  assert.equal(totalFailed, 0);
  assert.ok(totalPassed > 0, `Expected >0 tests in recode-tui, got ${totalPassed}`);
});

test('F14: interactive PTY TUI launches without plain REPL and streams thinking and text before completion', async () => {
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'f14-t1-stream' });
  const gate = createChunkGate({ initiallyOpen: 7 });
  const server = await startMockAnthropicServer([
    {
      model: 'claude-sonnet-5-5',
      blocks: [
        { type: 'thinking', deltas: ['THINK_ALPHA_1 ', 'THINK_ALPHA_2'] },
        { type: 'text', deltas: ['STREAM_BETA_1 ', 'STREAM_BETA_2_DONE'] },
      ],
      gate,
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
    pty.write('Stream thinking and tokens');
    pty.sendKeys('Enter');

    await gate.waitUntilBlocked(7, 10_000);
    await pty.waitFor('THINK_ALPHA_1', { timeoutMs: 10_000 });
    await pty.waitFor('STREAM_BETA_1', { timeoutMs: 10_000 });

    const partialTranscript = pty.read({ strip: true });
    assert.equal(
      partialTranscript.includes('STREAM_BETA_2_DONE'),
      false,
      'Final delta must not render before SSE gate releases',
    );

    gate.releaseAll();
    await pty.waitFor('STREAM_BETA_2_DONE', { timeoutMs: 10_000 });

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

// edit_file is gone since Dec 1 (8d0be90): the model reads the file, previews a `patch`, then
// applies it with the review ID.
test('F14: interactive PTY TUI renders tool call and diff status and completes turn cleanly', async () => {
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'f14-t1-tool-diff' });
  sandbox.writeFile('src/hello.txt', 'line one\nold_value_before\nline three\n');

  const server = await startMockAnthropicServer([
    ...patchSteps('toolu_edit', {
      reads: ['src/hello.txt'],
      edits: [{ path: 'src/hello.txt', old_text: 'old_value_before', new_text: 'new_value_after' }],
    }),
    {
      model: 'claude-sonnet-5-5',
      text: 'TOOL_DIFF_TURN_COMPLETE',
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
        rows: 34,
        cols: 110,
      },
    );

    await waitForTuiReady(pty);
    // Finished steps fold into one line by default; `/steps` shows each one with its diff.
    pty.write('/steps');
    pty.sendKeys('Enter');
    pty.write('Update src/hello.txt');
    pty.sendKeys('Enter');
    const afterInputIdx = pty.read().length;

    await pty.waitFor('TOOL_DIFF_TURN_COMPLETE', { fromIndex: afterInputIdx, timeoutMs: 10_000 });
    const turnOutput = stripAnsi(pty.read().slice(afterInputIdx));
    // The tool line is `● patch …`; a failed tool would be `✗ patch …`.
    assert.match(turnOutput, /● patch/);
    assert.doesNotMatch(turnOutput, /✗/);
    assert.match(turnOutput, /diff src\/hello\.txt \(\+1\/-1\)/);
    assert.match(turnOutput, /\+new_value_after/);
    assert.match(sandbox.readFile('src/hello.txt'), /new_value_after/);
    assert.equal(sandbox.readFile('src/hello.txt').includes('old_value_before'), false);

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

// Runs under the real defaults (booth required) with `--gate ask`: this test is about the question.
// The default mode is `workspace`, which writes inside the project without asking.
test('F14: interactive PTY TUI handles permission prompt (ask gate) via keyboard selection', async () => {
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'f14-t1-gate-ask' });

  const server = await startMockAnthropicServer([
    {
      model: 'claude-sonnet-5-5',
      toolCalls: [
        {
          id: 'toolu_write_ask_1',
          name: 'write_file',
          input: {
            path: 'approved.txt',
            content: 'approved via tui\n',
          },
        },
      ],
    },
    {
      model: 'claude-sonnet-5-5',
      text: 'GATE_APPROVED_COMPLETED',
    },
  ]);

  let pty;
  try {
    pty = await spawnPty(
      recodeBin,
      ['--no-save', '--gate', 'ask', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        realDefaults: true,
        cwd: sandbox.projectDir,
        env: {
          ...sandbox.env,
          ANTHROPIC_BASE_URL: server.baseUrl,
          ANTHROPIC_API_KEY: 'sk-ant-mock-test',
        },
        rows: 34,
        cols: 110,
      },
    );

    await waitForTuiReady(pty);
    pty.write('Write approved.txt');
    pty.sendKeys('Enter');
    const afterInputIdx = pty.read().length;

    await pty.waitFor(/\ballow\b|\bdeny\b|permission|\bapprove\b/i, {
      fromIndex: afterInputIdx,
      timeoutMs: 10_000,
    });
    assert.equal(
      sandbox.exists('approved.txt'),
      false,
      'File must not be created before permission approval',
    );
    pty.sendKeys('Enter');

    await pty.waitFor('GATE_APPROVED_COMPLETED', { fromIndex: afterInputIdx, timeoutMs: 10_000 });
    assert.equal(sandbox.exists('approved.txt'), true);
    assert.equal(sandbox.readFile('approved.txt'), 'approved via tui\n');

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

test('F14: PTY TUI exits 0 on /quit and --no-tui plus non-TTY stdin preserve plain REPL fallback', async () => {
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'f14-t1-quit-fallback' });
  const mockPath = path.join(sandbox.root, 'mock-repl.json');
  fs.writeFileSync(
    mockPath,
    JSON.stringify({
      format: 'recode-mock@v1',
      steps: [{ text: 'REPL_FALLBACK_OK' }],
    }),
  );

  let tuiPty;
  let noTuiPty;
  try {
    // 1. TUI /quit exits 0
    tuiPty = await spawnPty(recodeBin, ['--no-save', '--mock', mockPath], {
      cwd: sandbox.projectDir,
      env: sandbox.env,
      rows: 30,
      cols: 100,
    });
    await waitForTuiReady(tuiPty);
    tuiPty.write('/quit');
    tuiPty.sendKeys('Enter');
    const tuiExit = await tuiPty.waitForExit(10_000);
    assert.equal(tuiExit.code, 0);

    // 2. --no-tui preserves plain line REPL without alt-screen
    noTuiPty = await spawnPty(recodeBin, ['--no-save', '--no-tui', '--mock', mockPath], {
      cwd: sandbox.projectDir,
      env: sandbox.env,
      rows: 30,
      cols: 100,
    });
    const m1 = await noTuiPty.waitFor('recode> ', { timeoutMs: 10_000 });
    assert.equal(
      noTuiPty.read().includes('\x1b[?1049h'),
      false,
      '--no-tui must not enter alternate screen',
    );
    noTuiPty.write('hello');
    noTuiPty.sendKeys('Enter');
    const m2 = await noTuiPty.waitFor('REPL_FALLBACK_OK', { timeoutMs: 10_000, fromIndex: m1.index });
    await noTuiPty.waitFor('recode> ', { timeoutMs: 10_000, fromIndex: m2.index });
    noTuiPty.write('/quit');
    noTuiPty.sendKeys('Enter');
    const noTuiExit = await noTuiPty.waitForExit(10_000);
    assert.equal(noTuiExit.code, 0);

    // 3. Piped non-TTY stdin preserves plain REPL fallback
    const pipeRes = await new Promise((resolve, reject) => {
      const child = spawn(recodeBin, recodeArgs(recodeBin, ['--no-save', '--mock', mockPath]), {
        cwd: sandbox.projectDir,
        env: sandbox.env,
        stdio: ['pipe', 'pipe', 'pipe'],
      });
      const out = [];
      const err = [];
      child.stdout.on('data', (c) => out.push(c));
      child.stderr.on('data', (c) => err.push(c));
      child.on('error', reject);
      child.on('close', (code) => {
        resolve({
          code,
          stdout: Buffer.concat(out).toString('utf8'),
          stderr: Buffer.concat(err).toString('utf8'),
        });
      });
      child.stdin.end('hello\n/quit\n');
    });
    assert.equal(pipeRes.code, 0);
    const combinedPipe = `${pipeRes.stdout}\n${pipeRes.stderr}`;
    assert.ok(combinedPipe.includes('REPL_FALLBACK_OK'));
    assert.ok(combinedPipe.includes('recode> '));
    assert.equal(combinedPipe.includes('\x1b[?1049h'), false);
  } finally {
    await tuiPty?.close();
    await noTuiPty?.close();
    sandbox.cleanup();
  }
});

// ============================================================================
// Tier 1 — F15: Persistent Web Dashboard (crates/recode-server) [5 tests]
// ============================================================================

test('F15: dashboard persists session without --no-save and survives Chrome CDP page reload', { skip: needsChrome() }, async () => {
  const sandbox = createSandbox({ name: 'f15-t1-reload' });
  const server = await startMockAnthropicServer([
    { model: 'claude-sonnet-5-5', text: 'ALPHA_PERSIST_1' },
    { model: 'claude-sonnet-5-5', text: 'BETA_PERSIST_2' },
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

    await submitTask(cdp, 'First persistent task');
    await cdp.waitFor(
      () => (document.getElementById('timeline')?.textContent || '').includes('ALPHA_PERSIST_1'),
      { timeoutMs: 10_000 },
    );

    assert.equal(fs.existsSync(sandbox.dbPath()), true, 'Expected SQLite store without --no-save');
    assert.ok(fs.statSync(sandbox.dbPath()).size > 0, 'Expected non-empty recode.db');

    await cdp.reload({ timeoutMs: 10_000 });
    await waitForDashboardReady(cdp, 10_000);

    const afterReload = await cdp.evalJs('document.getElementById("timeline")?.textContent || ""');
    assert.ok(afterReload.includes('First persistent task'), 'User message must survive reload');
    assert.ok(afterReload.includes('ALPHA_PERSIST_1'), 'Assistant reply must survive reload');

    await submitTask(cdp, 'Second persistent task');
    await cdp.waitFor(
      () => (document.getElementById('timeline')?.textContent || '').includes('BETA_PERSIST_2'),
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

test('F15: saved session survives dashboard server restart and can be listed and resumed in UI', { skip: needsChrome() }, async () => {
  const sandbox = createSandbox({ name: 'f15-t1-restart' });
  const server = await startMockAnthropicServer([
    { model: 'claude-sonnet-5-5', text: 'RESTART_MEM_TOKEN_77' },
    { model: 'claude-sonnet-5-5', text: 'RESUMED_FOLLOWUP_OK' },
  ]);

  let dash1;
  let dash2;
  let cdp1;
  let cdp2;
  try {
    dash1 = await startDashboard(
      sandbox,
      ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-mock-test',
      },
    );
    cdp1 = await connectDashboardCdp(dash1.url);
    await submitTask(cdp1, 'Store memory token for restart check');
    await cdp1.waitFor(
      () => (document.getElementById('timeline')?.textContent || '').includes('RESTART_MEM_TOKEN_77'),
      { timeoutMs: 10_000 },
    );
    assert.equal(fs.existsSync(sandbox.dbPath()), true);

    await cdp1.close();
    cdp1 = null;
    await dash1.stop();
    dash1 = null;

    dash2 = await startDashboard(
      sandbox,
      ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-mock-test',
      },
    );
    cdp2 = await connectDashboardCdp(dash2.url);

    // Open saved sessions / takes list if collapsed and select the saved session to resume
    await cdp2.waitFor(
      () => {
        const toggles = Array.from(document.querySelectorAll('button, [role="tab"], summary, a'));
        const opener = toggles.find((el) =>
          /saved|sessions|takes|history|resume/i.test(
            `${el.textContent || ''} ${el.getAttribute('aria-label') || ''}`,
          ),
        );
        if (opener && opener.getAttribute('aria-expanded') === 'false') {
          opener.click();
        }
        const candidates = Array.from(
          document.querySelectorAll('button, a, li, option, [role="button"], [data-take-id]'),
        );
        return candidates.some((el) =>
          /Store memory token for restart check|RESTART_MEM_TOKEN_77|resume/i.test(el.textContent || ''),
        );
      },
      { timeoutMs: 10_000 },
    );

    const resumed = await cdp2.evalJs(`(() => {
      const candidates = Array.from(
        document.querySelectorAll('button, a, li, option, [role="button"], [data-take-id]'),
      );
      const item = candidates.find((el) =>
        /Store memory token for restart check|RESTART_MEM_TOKEN_77/i.test(el.textContent || ''),
      );
      if (item) {
        if (item.tagName === 'OPTION' && item.parentElement) {
          item.parentElement.value = item.value;
          item.parentElement.dispatchEvent(new Event('change', { bubbles: true }));
        }
        const btn = item.querySelector('button') || item;
        btn.click();
        return true;
      }
      const resumeBtn = candidates.find((el) => /resume/i.test(el.textContent || ''));
      if (resumeBtn) {
        resumeBtn.click();
        return true;
      }
      return false;
    })()`);
    assert.equal(resumed, true, 'Expected saved session item/resume control in UI');

    await cdp2.waitFor(
      () => {
        const t = document.getElementById('timeline')?.textContent || '';
        return t.includes('Store memory token for restart check') && t.includes('RESTART_MEM_TOKEN_77');
      },
      { timeoutMs: 10_000 },
    );

    await submitTask(cdp2, 'Verify continuity');
    await cdp2.waitFor(
      () => (document.getElementById('timeline')?.textContent || '').includes('RESUMED_FOLLOWUP_OK'),
      { timeoutMs: 10_000 },
    );

    assert.equal(server.requests.length, 2);
    assert.ok(
      JSON.stringify(server.requests[1].body.messages).includes('RESTART_MEM_TOKEN_77'),
      'Resumed follow-up turn must replay prior history to provider',
    );
    assert.deepEqual(cdp2.getErrors(), []);
  } finally {
    await cdp1?.close();
    await cdp2?.close();
    await dash1?.stop();
    await dash2?.stop();
    await server.close();
    sandbox.cleanup();
  }
});

test('F15: dashboard renders live stream_event thinking and text deltas in Chrome CDP before SSE finishes', { skip: needsChrome() }, async () => {
  const sandbox = createSandbox({ name: 'f15-t1-stream' });
  const gate = createChunkGate({ initiallyOpen: 7 });
  const server = await startMockAnthropicServer([
    {
      model: 'claude-sonnet-5-5',
      blocks: [
        { type: 'thinking', deltas: ['THOUGHT_PART_1 ', 'THOUGHT_PART_2'] },
        { type: 'text', deltas: ['STREAM_PART_1 ', 'STREAM_PART_2_END'] },
      ],
      gate,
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

    await submitTask(cdp, 'Stream incrementally');
    await gate.waitUntilBlocked(7, 10_000);

    await cdp.waitFor(
      () => {
        const text = document.getElementById('timeline')?.textContent || '';
        return text.includes('STREAM_PART_1') && text.includes('THOUGHT_PART_1');
      },
      { timeoutMs: 10_000 },
    );

    const beforeRelease = await cdp.evalJs('document.getElementById("timeline")?.textContent || ""');
    assert.equal(
      beforeRelease.includes('STREAM_PART_2_END'),
      false,
      'Final text chunk must not appear before SSE gate release',
    );

    gate.releaseAll();
    await cdp.waitFor(
      () => (document.getElementById('timeline')?.textContent || '').includes('STREAM_PART_2_END'),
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

test('F15: dashboard renders structural Markdown HTML and inline diff styling in Chrome CDP', { skip: needsChrome() }, async () => {
  const sandbox = createSandbox({ name: 'f15-t1-markdown-diff' });
  sandbox.writeFile('notes.txt', 'line one\nline two\nline three\n');

  const markdownReply = [
    '# Heading One',
    '',
    'Here is a list:',
    '- item alpha',
    '- item beta',
    '',
    'See [Example](https://example.com):',
    '',
    '```js',
    'const x = 42;',
    '```',
  ].join('\n');

  const server = await startMockAnthropicServer([
    {
      model: 'claude-sonnet-5-5',
      toolCalls: [
        {
          id: 'toolu_md_edit_1',
          name: 'edit_file',
          input: {
            path: 'notes.txt',
            old_text: 'line two',
            new_text: 'line TWO updated',
          },
        },
      ],
    },
    {
      model: 'claude-sonnet-5-5',
      text: markdownReply,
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

    await submitTask(cdp, 'Edit notes.txt and summarize in Markdown');
    await approvePermissionIfShown(cdp, 'const x = 42;', 10_000);

    assert.match(sandbox.readFile('notes.txt'), /line TWO updated/);

    const domCheck = await cdp.evalJs(`(() => {
      for (const d of document.querySelectorAll('#timeline details')) {
        d.open = true;
      }
      const timeline = document.getElementById('timeline');
      const heading = Array.from(timeline.querySelectorAll('h1, h2, h3')).find((el) =>
        (el.textContent || '').includes('Heading One'),
      );
      const listItem = Array.from(timeline.querySelectorAll('ul li, ol li')).find((el) =>
        (el.textContent || '').includes('item alpha'),
      );
      const codeBlock = Array.from(timeline.querySelectorAll('pre code')).find((el) =>
        (el.textContent || '').includes('const x = 42;'),
      );
      const link = Array.from(timeline.querySelectorAll('a[href]')).find(
        (el) => el.getAttribute('href') === 'https://example.com' && (el.textContent || '').includes('Example'),
      );
      const diffEls = Array.from(
        timeline.querySelectorAll('ins, del, [class*="diff"], [class*="add"], [class*="del"], [class*="remove"], [data-diff]'),
      );
      const diffText = diffEls.map((el) => el.textContent || '').join('\\n');
      return {
        hasHeading: Boolean(heading),
        hasListItem: Boolean(listItem),
        hasCodeBlock: Boolean(codeBlock),
        hasLink: Boolean(link),
        diffCount: diffEls.length,
        diffHasOld: diffText.includes('line two'),
        diffHasNew: diffText.includes('line TWO updated'),
      };
    })()`);

    assert.equal(domCheck.hasHeading, true, 'Expected rendered <h1>/<h2>/<h3> for Markdown heading');
    assert.equal(domCheck.hasListItem, true, 'Expected rendered <ul>/<ol> <li> for Markdown list');
    assert.equal(domCheck.hasCodeBlock, true, 'Expected rendered <pre><code> for fenced code block');
    assert.equal(domCheck.hasLink, true, 'Expected rendered <a href="https://example.com"> link');
    assert.ok(domCheck.diffCount > 0, 'Expected styled inline diff elements in DOM');
    assert.equal(domCheck.diffHasOld, true, 'Expected removed line in inline diff');
    assert.equal(domCheck.diffHasNew, true, 'Expected added line in inline diff');
    assert.deepEqual(cdp.getErrors(), []);
  } finally {
    await cdp?.close();
    await dashboard?.stop();
    await server.close();
    sandbox.cleanup();
  }
});

test('F15: dashboard model switcher routes Anthropic to OpenAI and Swarm view renders roles and status', { skip: needsChrome() }, async () => {
  const sandbox = createSandbox({ name: 'f15-t1-switcher-swarm' });
  const anthropicServer = await startMockAnthropicServer([
    { model: 'claude-sonnet-5-5', text: 'FROM_ANTHROPIC_MOCK' },
  ]);
  const openAiServer = await startMockOpenAiResponsesServer([
    { model: 'gpt-5', text: 'FROM_OPENAI_MOCK' },
  ]);

  let dashboard;
  let cdp;
  try {
    dashboard = await startDashboard(
      sandbox,
      ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5'],
      {
        ANTHROPIC_BASE_URL: anthropicServer.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-mock-test',
        OPENAI_BASE_URL: openAiServer.baseUrl,
        OPENAI_API_KEY: 'sk-openai-mock-test',
      },
    );
    cdp = await connectDashboardCdp(dashboard.url);

    await submitTask(cdp, 'Turn one anthropic');
    await cdp.waitFor(
      () => (document.getElementById('timeline')?.textContent || '').includes('FROM_ANTHROPIC_MOCK'),
      { timeoutMs: 10_000 },
    );
    assert.equal(anthropicServer.requests.length, 1);

    // Switch provider/model to OpenAI in UI
    const switched = await cdp.evalJs(`(() => {
      const selects = Array.from(document.querySelectorAll('select'));
      let changed = false;
      for (const sel of selects) {
        const opt = Array.from(sel.options).find((o) =>
          /openai|gpt/i.test((o.value || '') + ' ' + (o.textContent || '')),
        );
        if (opt) {
          sel.value = opt.value;
          sel.dispatchEvent(new Event('input', { bubbles: true }));
          sel.dispatchEvent(new Event('change', { bubbles: true }));
          changed = true;
        }
      }
      if (!changed) {
        const btn = Array.from(document.querySelectorAll('button, [role="radio"], [role="option"]')).find(
          (el) => /openai|gpt/i.test((el.textContent || '') + ' ' + (el.getAttribute('aria-label') || '')),
        );
        if (btn) {
          btn.click();
          changed = true;
        }
      }
      const applyBtn = Array.from(document.querySelectorAll('button')).find((b) =>
        /apply|switch|save model|use model/i.test(b.textContent || ''),
      );
      if (applyBtn) applyBtn.click();
      return changed;
    })()`);
    assert.equal(switched, true, 'Expected model/provider switcher control offering OpenAI in UI');

    await submitTask(cdp, 'Turn two openai');
    await cdp.waitFor(
      () => (document.getElementById('timeline')?.textContent || '').includes('FROM_OPENAI_MOCK'),
      { timeoutMs: 10_000 },
    );
    assert.ok(openAiServer.requests.length >= 1, 'Expected turn 2 to route to OpenAI mock server');

    // Open and inspect Swarm view
    const openedSwarm = await cdp.evalJs(`(() => {
      const el = Array.from(document.querySelectorAll('button, a, [role="tab"], [role="button"]')).find(
        (node) => /swarm/i.test((node.textContent || '') + ' ' + (node.getAttribute('aria-label') || '')),
      );
      if (!el) return false;
      el.click();
      return true;
    })()`);
    assert.equal(openedSwarm, true, 'Expected Swarm view navigation control in UI');

    await cdp.waitFor(
      () => {
        const text = document.body.textContent || '';
        return (
          /investigator|test scout|builder|reviewer|swarm/i.test(text) &&
          /status|diff|check|plan/i.test(text)
        );
      },
      { timeoutMs: 5000 },
    );

    assert.deepEqual(cdp.getErrors(), []);
  } finally {
    await cdp?.close();
    await dashboard?.stop();
    await anthropicServer.close();
    await openAiServer.close();
    sandbox.cleanup();
  }
});
