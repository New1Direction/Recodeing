import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';

import { createSandbox, resolveRecodeBin } from './lib/env.mjs';
import { spawnPty, stripAnsi } from './lib/pty_driver.mjs';

// `recode setup` reads a pasted API key at the terminal. Each test runs it in a PTY under bash,
// so the terminal outlives recode: once recode exits, bash reads one more line from the same
// terminal. The terminal shows that line only if recode turned echo back on. bash prints the
// line's length, never the line, so anything of it on screen came from the terminal's echo.
// The key is fake. It goes only to the lockbox in a temp home; no model or network is contacted.

const FAKE_KEY = 'AIzaFAKE-e2e-0123456789';
const PARTIAL_KEY = 'AIzaFAKE-half-pasted';
const AFTER_LINE = 'typed-after-setup-0451';

// `trap ':' INT` makes bash wait out a Ctrl-C meant for recode and go on, as a terminal's shell does.
const SCRIPT = [
  "trap ':' INT",
  '"$0" setup',
  'printf "\\nSETUP_EXIT=%s\\n" "$?"',
  'IFS= read -r line',
  'printf "READ_LEN=%s\\n" "${#line}"',
].join('\n');

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function startSetup(sandbox) {
  const recodeBin = await resolveRecodeBin();
  return spawnPty('bash', ['--noprofile', '--norc', '-c', SCRIPT, recodeBin], {
    cwd: sandbox.projectDir,
    env: sandbox.env,
    rows: 40,
    cols: 160,
  });
}

/** Chooses "API key" (the last choice) in the sign-in question, then Gemini, and waits for the key prompt. */
async function openGeminiKeyPrompt(pty) {
  const signIn = await pty.waitFor(/Choose 1-\d+/, { timeoutMs: 15_000 });
  const [, last] = stripAnsi(pty.read()).match(/Choose 1-(\d+)/);
  pty.write(last);
  pty.sendKeys('Enter');
  const menu = await pty.waitFor('Select 1-6', { fromIndex: signIn.index, timeoutMs: 15_000 });
  pty.write('3');
  pty.sendKeys('Enter');
  return pty.waitFor(/Paste GEMINI_API_KEY[^:\n]*: /, { fromIndex: menu.index });
}

/** Types a line after setup has exited and waits for bash to read it. */
async function typeLineAfterSetup(pty, fromIndex) {
  const exit = await pty.waitFor(/SETUP_EXIT=\d+/, { fromIndex, timeoutMs: 15_000 });
  pty.write(AFTER_LINE);
  pty.sendKeys('Enter');
  await pty.waitFor(/READ_LEN=\d+/, { fromIndex: exit.index });
  assert.equal((await pty.waitForExit(10_000)).code, 0);
  return stripAnsi(pty.read().slice(exit.index));
}

function readLockbox(sandbox) {
  const file = path.join(sandbox.recodeHomeDir, 'data', 'secrets.json');
  return fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : null;
}

test('setup: a pasted Gemini key is saved without showing on screen, and echo comes back', async () => {
  const sandbox = createSandbox({ name: 'setup-hidden-key' });
  let pty;
  try {
    pty = await startSetup(sandbox);
    const prompt = await openGeminiKeyPrompt(pty);
    pty.write(FAKE_KEY);
    pty.sendKeys('Enter');
    const afterSetup = await typeLineAfterSetup(pty, prompt.index);
    const screen = pty.read({ strip: true });

    assert.equal(screen.includes(FAKE_KEY), false, `the key showed on screen:\n${screen}`);
    assert.match(screen, /SETUP_EXIT=0\b/);
    assert.match(
      screen,
      new RegExp(`Saved GEMINI_API_KEY \\(${FAKE_KEY.length} characters\\) to \\S+secrets\\.json\\.`),
    );
    assert.equal(readLockbox(sandbox)?.GEMINI_API_KEY, FAKE_KEY);
    assert.ok(
      afterSetup.includes(AFTER_LINE),
      `a line typed after setup was not echoed, so echo stayed off:\n${afterSetup}`,
    );
    assert.match(afterSetup, new RegExp(`READ_LEN=${AFTER_LINE.length}\\b`));
  } finally {
    await pty?.close();
    sandbox.cleanup();
  }
});

test('setup: Ctrl-C at the key prompt saves nothing, shows nothing and turns echo back on', async () => {
  const sandbox = createSandbox({ name: 'setup-hidden-key-ctrl-c' });
  let pty;
  try {
    pty = await startSetup(sandbox);
    const prompt = await openGeminiKeyPrompt(pty);
    pty.write(PARTIAL_KEY);
    await sleep(300);
    // The bridge's child has no controlling terminal, so a 0x03 byte would raise no signal.
    // Send SIGINT to the process group, which is what a terminal does on Ctrl-C.
    pty.signal('SIGINT');
    const afterSetup = await typeLineAfterSetup(pty, prompt.index);
    const screen = pty.read({ strip: true });

    assert.equal(screen.includes(PARTIAL_KEY), false, `the half key showed on screen:\n${screen}`);
    assert.match(screen, /SETUP_EXIT=130\b/);
    assert.equal(readLockbox(sandbox)?.GEMINI_API_KEY, undefined, 'Ctrl-C must save nothing');
    assert.ok(
      afterSetup.includes(AFTER_LINE),
      `a line typed after Ctrl-C was not echoed, so echo stayed off:\n${afterSetup}`,
    );
    // Only the new line reached bash: the half key was discarded, not left for the next reader.
    assert.match(afterSetup, new RegExp(`READ_LEN=${AFTER_LINE.length}\\b`));
  } finally {
    await pty?.close();
    sandbox.cleanup();
  }
});
