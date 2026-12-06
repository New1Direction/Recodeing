import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';

import { REPO_ROOT, createSandbox, resolveRecodeBin } from './lib/env.mjs';

// The offline examples in README.md and docs/REFERENCE.md that start "from the Recodeing
// checkout": a ```sh block that sets RECODE_CHECKOUT="$PWD", plus the blocks after it that use
// $RECODE_CHECKOUT without setting it ("from the same shell"). Each session runs as one bash
// script, as someone following the page in one terminal would run it. They use --mock, so no
// model is contacted.

const README = path.join(REPO_ROOT, 'README.md');
const REFERENCE = path.join(REPO_ROOT, 'docs', 'REFERENCE.md');
const SESSION_START = 'RECODE_CHECKOUT="$PWD"';
// What the gate prints when a one-shot run refuses an action it would have to ask about.
const REFUSED = /did not run|needs the person's approval|approval_unavailable/;

// What an example must change, not only exit 0. Each `check` runs in the same shell after the
// session, in the folder the session ended in, and its output is compared with `expected`.
const CHANGES = [
  {
    example: 'examples/mock-multifile-edit.json',
    check: 'cat a.txt b.txt',
    expected: 'one and 3\ntwo\n',
  },
];

function sessionsIn(file) {
  const page = path.basename(file);
  const text = fs.readFileSync(file, 'utf8');
  const sessions = [];
  for (const match of text.matchAll(/^```sh\n([\s\S]*?)^```$/gm)) {
    const block = match[1];
    const line = text.slice(0, match.index).split('\n').length + 1;
    if (block.includes(SESSION_START)) {
      sessions.push({ page, line, blocks: [block] });
    } else if (block.includes('$RECODE_CHECKOUT') && sessions.length > 0) {
      sessions.at(-1).blocks.push(block);
    }
  }
  return sessions;
}

function describeSession(session) {
  const call = session.blocks.join('\n').split('\n').find((l) => l.includes('/target/debug/recode"'));
  const flags = (call || '').split('/target/debug/recode"')[1].split(/ --mock| \\$/)[0].trim();
  return `${session.page} example at line ${session.line}: recode ${flags}`;
}

/** A stand-in checkout: the binary under test and the repository's examples. */
function makeCheckout(root, recodeBin) {
  const checkout = path.join(root, 'checkout');
  fs.mkdirSync(path.join(checkout, 'target', 'debug'), { recursive: true });
  fs.symlinkSync(recodeBin, path.join(checkout, 'target', 'debug', 'recode'));
  fs.symlinkSync(path.join(REPO_ROOT, 'examples'), path.join(checkout, 'examples'));
  return checkout;
}

function runBash(script, { cwd, env, timeoutMs = 60_000 }) {
  return new Promise((resolve, reject) => {
    const child = spawn('bash', ['-e', '-c', script], { cwd, env, stdio: ['ignore', 'pipe', 'pipe'] });
    const out = [];
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      reject(new Error(`timed out after ${timeoutMs}ms:\n${Buffer.concat(out).toString('utf8')}`));
    }, timeoutMs);
    child.stdout.on('data', (chunk) => out.push(chunk));
    child.stderr.on('data', (chunk) => out.push(chunk));
    child.on('error', (err) => {
      clearTimeout(timer);
      reject(err);
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code, output: Buffer.concat(out).toString('utf8') });
    });
  });
}

const referenceSessions = sessionsIn(REFERENCE);
const readmeSessions = sessionsIn(README);
const sessions = [...readmeSessions, ...referenceSessions];

test('REFERENCE.md has the scripted examples this file runs', () => {
  const count = referenceSessions.length;
  assert.ok(count >= 5, `Expected at least 5 sessions, found ${count}`);
  const workspace = referenceSessions.filter((s) => s.blocks.join('\n').includes('--gate workspace'));
  assert.ok(workspace.length >= 3, `Expected --gate workspace examples, found ${workspace.length}`);
});

test('README.md has the scripted examples this file runs, and each checked change is run', () => {
  assert.ok(readmeSessions.length >= 1, `Expected a README session, found ${readmeSessions.length}`);
  for (const change of CHANGES) {
    const runs = sessions.some((s) => s.blocks.join('\n').includes(change.example));
    assert.ok(runs, `No README.md or REFERENCE.md example runs ${change.example}`);
  }
});

for (const session of sessions) {
  test(describeSession(session), async () => {
    const recodeBin = await resolveRecodeBin();
    const sandbox = createSandbox({ name: `${session.page}-${session.line}` });
    try {
      // HOME and TMPDIR are separate folders here, as on a normal machine.
      const checkout = makeCheckout(sandbox.root, recodeBin);
      const script = session.blocks.join('\n');
      const checks = CHANGES.filter((change) => script.includes(change.example));
      // The checks write to a file, so recode's own output cannot mix with what they find.
      const found = path.join(sandbox.root, 'example-changes.txt');
      const checked = [script, ...checks.map((c) => `${c.check} >> "$EXAMPLE_CHANGES"`)].join('\n');
      const env = { ...sandbox.env, EXAMPLE_CHANGES: found };
      const res = await runBash(checked, { cwd: checkout, env });
      assert.equal(res.code, 0, `The example failed:\n${script}\n--- output ---\n${res.output}`);
      assert.doesNotMatch(res.output, REFUSED, `The example was refused:\n${res.output}`);
      if (checks.length > 0) {
        assert.equal(
          fs.readFileSync(found, 'utf8'),
          checks.map((c) => c.expected).join(''),
          `The example exited 0 but did not make its change:\n--- output ---\n${res.output}`,
        );
      }
    } finally {
      sandbox.cleanup();
    }
  });
}

// The limit REFERENCE.md states for these examples: the gate does not treat a temporary folder
// that holds the home folder as temporary, so `--gate workspace` refuses the helper's copy in a
// one-shot run. A check that puts its temporary home inside TMPDIR sees exactly this.
test('REFERENCE.md --delegate-edit example is refused under --gate workspace when TMPDIR holds HOME', async () => {
  const session = referenceSessions.find((s) =>
    /--gate workspace --delegate-edit /.test(s.blocks.join('\n')),
  );
  assert.ok(session, 'The --delegate-edit example is in REFERENCE.md');
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'reference-home-in-tmp' });
  try {
    const checkout = makeCheckout(sandbox.root, recodeBin);
    const home = path.join(sandbox.tmpDir, 'home');
    fs.mkdirSync(home);
    const script = session.blocks.join('\n');
    const res = await runBash(script, { cwd: checkout, env: { ...sandbox.env, HOME: home } });
    assert.match(res.output, /`delegate_edit` did not run/, res.output);
    assert.match(res.output, /writes outside the project/, res.output);
  } finally {
    sandbox.cleanup();
  }
});
