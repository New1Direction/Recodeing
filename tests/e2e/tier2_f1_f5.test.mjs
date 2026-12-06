import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { describe, test } from 'node:test';

import { cargoTest } from './lib/cargo_driver.mjs';
import {
  REPO_ROOT,
  createSandbox,
  needsCargo,
  recodeArgs,
  resolveOrbdBin,
  resolveRecodeBin,
} from './lib/env.mjs';
import { SYNTHETIC_SECRETS } from './lib/fixtures.mjs';
import { spawnLineClient } from './lib/line_client.mjs';
import {
  createChunkGate,
  startMockAnthropicServer,
  startMockOpenAiResponsesServer,
} from './lib/mock_providers.mjs';

async function resolveOrbdRunnerBin() {
  const orbdBin = await resolveOrbdBin();
  const sibling = path.join(path.dirname(orbdBin), 'orbd-runner');
  if (fs.existsSync(sibling)) return sibling;
  const fallback = path.join(REPO_ROOT, 'target', 'debug', 'orbd-runner');
  if (fs.existsSync(fallback)) return fallback;
  throw new Error(`orbd-runner binary not found (checked ${sibling} and ${fallback})`);
}

// probe lets its toolchain checks run up to 20 s (PROBE_DEADLINE in daemon.rs), past the 15 s default.
const PROBE_TIMEOUT_MS = 30_000;

function execCmd(bin, args = [], { cwd, env, stdin, timeoutMs = 15_000 } = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(bin, recodeArgs(bin, args), {
      cwd,
      env: env || process.env,
      stdio: [stdin !== undefined ? 'pipe' : 'ignore', 'pipe', 'pipe'],
    });
    const out = [];
    const err = [];
    let timedOut = false;
    let killTimer = null;

    const timer = setTimeout(() => {
      timedOut = true;
      try {
        child.kill('SIGTERM');
      } catch {
        // ignore
      }
      killTimer = setTimeout(() => {
        try {
          child.kill('SIGKILL');
        } catch {
          // ignore
        }
      }, 1500);
      killTimer.unref();
    }, timeoutMs);
    timer.unref();

    child.stdout.on('data', (chunk) => out.push(chunk));
    child.stderr.on('data', (chunk) => err.push(chunk));
    child.on('error', (error) => {
      clearTimeout(timer);
      if (killTimer) clearTimeout(killTimer);
      reject(error);
    });
    child.on('close', (code, signal) => {
      clearTimeout(timer);
      if (killTimer) clearTimeout(killTimer);
      resolve({
        code,
        signal,
        timedOut,
        stdout: Buffer.concat(out).toString('utf8'),
        stderr: Buffer.concat(err).toString('utf8'),
      });
    });

    if (stdin !== undefined && child.stdin) {
      child.stdin.end(stdin);
    }
  });
}

function writeSettings(sandbox, settingsObj) {
  const userConfigDir = path.join(sandbox.recodeHomeDir, 'config');
  fs.mkdirSync(userConfigDir, { recursive: true });
  fs.writeFileSync(path.join(userConfigDir, 'settings.json'), JSON.stringify(settingsObj, null, 2));
  const projConfigDir = path.join(sandbox.projectDir, '.recode');
  fs.mkdirSync(projConfigDir, { recursive: true });
  fs.writeFileSync(path.join(projConfigDir, 'settings.json'), JSON.stringify(settingsObj, null, 2));
}

async function waitForGateOrExit(gate, index, exitPromise, label, timeoutMs = 4000) {
  const outcome = await Promise.race([
    gate.waitUntilBlocked(index, timeoutMs).then(() => ({ kind: 'blocked' })),
    exitPromise.then((exit) => ({ kind: 'exited', exit })),
  ]);
  if (outcome.kind === 'exited') {
    throw new Error(
      `${label}: process exited early (code=${outcome.exit.code}, signal=${outcome.exit.signal}) before chunk gate ${index}`,
    );
  }
}

async function startRawHttpServer(handler) {
  const server = http.createServer(handler);
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address();
  return {
    baseUrl: `http://127.0.0.1:${addr.port}`,
    async close() {
      server.closeAllConnections?.();
      await new Promise((resolve) => server.close(() => resolve()));
    },
  };
}

describe('F1: orbd macOS build & parity', () => {
  test('F1: orbd invalid --orb and missing state errors exit non-zero cleanly', async () => {
    const orbdBin = await resolveOrbdBin();
    const sandbox = createSandbox({ name: 'f1-invalid-orb' });
    const hostHome = path.join(sandbox.root, 'orbd-home');
    fs.mkdirSync(hostHome, { recursive: true });

    try {
      const missingOrb = path.join(sandbox.root, 'does-not-exist.orb');
      const res1 = await execCmd(orbdBin, ['--orb', missingOrb, 'status', '--json'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
      });
      assert.notEqual(res1.code, 0);
      assert.equal(res1.signal, null);
      assert.ok(res1.stderr.includes('no orb at') || res1.stderr.includes('orbd create'), res1.stderr);

      const fileAsOrb = sandbox.writeFile('not-a-dir.txt', 'data');
      const res2 = await execCmd(orbdBin, ['--orb', fileAsOrb, 'status'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
      });
      assert.notEqual(res2.code, 0);
      assert.equal(res2.signal, null);

      const res3 = await execCmd(orbdBin, ['host', '--home', hostHome, 'status', 'missing-orb'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
      });
      assert.notEqual(res3.code, 0);
      assert.equal(res3.signal, null);
    } finally {
      sandbox.cleanup();
    }
  });

  test('F1: orbd ORBD_BOOT_ID_FILE fallback and orbd-runner --max-concurrent boundary clamping', async () => {
    const orbdBin = await resolveOrbdBin();
    const runnerBin = await resolveOrbdRunnerBin();
    const sandbox = createSandbox({
      name: 'f1-boot-runner-bounds',
      extraEnv: {
        ORBD_BOOT_ID_FILE: '/nonexistent/orbd-boot-id-file',
      },
    });
    const hostHome = path.join(sandbox.root, 'orbd-home');
    fs.mkdirSync(hostHome, { recursive: true });

    try {
      const clampLow = await execCmd(runnerBin, ['probe', '--max-concurrent', '0'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
        timeoutMs: PROBE_TIMEOUT_MS,
      });
      assert.equal(clampLow.code, 0, clampLow.stderr);
      assert.equal(JSON.parse(clampLow.stdout).max_concurrent, 1);

      const clampHigh = await execCmd(runnerBin, ['probe', '--max-concurrent', '99'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
        timeoutMs: PROBE_TIMEOUT_MS,
      });
      assert.equal(clampHigh.code, 0, clampHigh.stderr);
      assert.equal(JSON.parse(clampHigh.stdout).max_concurrent, 16);

      const badNum = await execCmd(runnerBin, ['probe', '--max-concurrent', 'abc'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
      });
      assert.notEqual(badNum.code, 0);
      assert.equal(badNum.signal, null);

      const hostRes = await execCmd(
        orbdBin,
        ['--orb', sandbox.orbDir, 'host', '--home', hostHome, 'list', '--json'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(hostRes.code, 0, hostRes.stderr);
      assert.deepEqual(JSON.parse(hostRes.stdout), []);
    } finally {
      sandbox.cleanup();
    }
  });

  test('F1: orbd and orbd-runner invalid subcommand and flag exit codes', async () => {
    const orbdBin = await resolveOrbdBin();
    const runnerBin = await resolveOrbdRunnerBin();
    const sandbox = createSandbox({ name: 'f1-cli-errors' });

    try {
      const badFlag = await execCmd(orbdBin, ['--not-a-real-flag'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
      });
      assert.equal(badFlag.code, 2, badFlag.stderr);

      const badSub = await execCmd(orbdBin, ['nonexistent-subcommand'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
      });
      assert.equal(badSub.code, 2, badSub.stderr);

      const missingArg = await execCmd(orbdBin, ['host', 'status'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
      });
      assert.equal(missingArg.code, 2, missingArg.stderr);

      const badRunner = await execCmd(runnerBin, ['not-a-command'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
      });
      assert.notEqual(badRunner.code, 0);
      assert.ok(badRunner.stderr.includes('usage: orbd-runner'), badRunner.stderr);
    } finally {
      sandbox.cleanup();
    }
  });

  test('F1: orbd uninitialized state, missing goal, and unenrolled runner identity errors', async () => {
    const orbdBin = await resolveOrbdBin();
    const runnerBin = await resolveOrbdRunnerBin();
    const sandbox = createSandbox({ name: 'f1-uninit-edges' });
    const hostHome = path.join(sandbox.root, 'orbd-home');
    const runnerState = path.join(sandbox.root, 'runner-state');
    fs.mkdirSync(hostHome, { recursive: true });
    fs.mkdirSync(runnerState, { recursive: true });

    try {
      for (const args of [
        ['--orb', sandbox.orbDir, 'deactivate'],
        ['--orb', sandbox.orbDir, 'task', 'events', '1'],
        ['--orb', sandbox.orbDir, 'request-wake'],
      ]) {
        const res = await execCmd(orbdBin, args, { cwd: sandbox.projectDir, env: sandbox.env });
        assert.notEqual(res.code, 0, `Expected failure for ${args.join(' ')}`);
        assert.equal(res.signal, null);
      }

      const missingGoal = await execCmd(
        orbdBin,
        ['host', '--home', hostHome, 'goal', 'show', 'nonexistent-goal-id'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.notEqual(missingGoal.code, 0);
      assert.equal(missingGoal.signal, null);

      const missingIdentity = await execCmd(runnerBin, ['identity', '--state-dir', runnerState], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
      });
      assert.notEqual(missingIdentity.code, 0);
      assert.equal(missingIdentity.signal, null);
    } finally {
      sandbox.cleanup();
    }
  });

  test('F1: orbd macOS process and flock parity without Linux /proc', { skip: needsCargo() }, async () => {
    const sandbox = createSandbox({ name: 'f1-procs-parity' });
    try {
      const res = await cargoTest({
        pkg: 'orbd',
        lib: true,
        filter: 'procs::tests',
        cwd: REPO_ROOT,
        timeoutMs: 50_000,
      });
      assert.equal(res.timedOut, false);
      assert.equal(res.ok, true, `orbd procs::tests failed:\n${res.stdout}\n${res.stderr}`);
      assert.ok(res.stdout.includes('3 passed; 0 failed'), res.stdout);
    } finally {
      sandbox.cleanup();
    }
  });
});

describe('F2: Native xattrs & macOS test parity', () => {
  test('F2: /var vs /private/var symlinked and canonicalized workspace paths via recode CLI', async () => {
    const recodeBin = await resolveRecodeBin();
    const sandbox = createSandbox({ name: 'f2-var-canonical' });

    try {
      sandbox.writeFile('sample.txt', 'old_line\n');
      const canonicalProject = fs.realpathSync(sandbox.projectDir);
      const mockScript = path.join(sandbox.root, 'mock-var.json');
      fs.writeFileSync(
        mockScript,
        JSON.stringify({
          format: 'recode-mock@v1',
          steps: [{ text: 'VAR_CANON_OK' }],
        }),
      );

      // Build an uncanonicalized symlink path if sandbox is under /private/var or via a symlink dir
      const linkParent = path.join(sandbox.root, 'link-workspace');
      fs.symlinkSync(canonicalProject, linkParent);
      const uncanonicalProject =
        process.platform === 'darwin' && canonicalProject.startsWith('/private/var/')
          ? canonicalProject.replace(/^\/private/, '')
          : linkParent;

      const patchPayload = JSON.stringify({
        edits: [{ path: 'sample.txt', old_text: 'old_line', new_text: 'new_line' }],
      });

      for (const cwd of [uncanonicalProject, canonicalProject]) {
        const preview = await execCmd(recodeBin, ['patch', 'preview', '--json'], {
          cwd,
          env: sandbox.env,
          stdin: patchPayload,
        });
        assert.equal(
          preview.code,
          0,
          `patch preview failed in ${cwd}:\nstdout: ${preview.stdout}\nstderr: ${preview.stderr}`,
        );
        const previewJson = JSON.parse(preview.stdout);
        assert.equal(previewJson.ok, true);
      }

      const lineRes = await execCmd(
        recodeBin,
        ['--no-save', '--stream-json', '--mock', mockScript, '-x', 'cwd check'],
        { cwd: uncanonicalProject, env: sandbox.env },
      );
      assert.equal(lineRes.code, 0, lineRes.stderr);
      const initLine = lineRes.stdout
        .trim()
        .split('\n')
        .map((l) => JSON.parse(l))
        .find((m) => m.type === 'system' && m.subtype === 'init');
      assert.ok(initLine);
      assert.equal(initLine.cwd, canonicalProject);
    } finally {
      sandbox.cleanup();
    }
  });

  test('F2: files with extended attributes (xattr -w on macOS, setxattr on Linux) are refused while clean files succeed', async () => {
    const recodeBin = await resolveRecodeBin();
    const sandbox = createSandbox({ name: 'f2-xattr-check' });

    try {
      sandbox.writeFile('clean.txt', 'clean before\n');
      const xattrPath = sandbox.writeFile('xattred.txt', 'xattr before\n');

      // macOS has the xattr tool; Linux has no tool installed by default, but Python can set one.
      const [setter, setterArgs] =
        process.platform === 'darwin'
          ? ['/usr/bin/xattr', ['-w', 'user.test', 'val', xattrPath]]
          : ['python3', ['-c', "import os, sys; os.setxattr(sys.argv[1], 'user.test', b'val')", xattrPath]];
      const xattrSet = await execCmd(setter, setterArgs, {
        cwd: sandbox.projectDir,
        env: sandbox.env,
      });
      assert.equal(xattrSet.code, 0, `setting an extended attribute failed: ${xattrSet.stderr}`);

      const cleanRes = await execCmd(recodeBin, ['patch', 'preview', '--json'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
        stdin: JSON.stringify({
          edits: [{ path: 'clean.txt', old_text: 'clean before', new_text: 'clean after' }],
        }),
      });
      assert.equal(cleanRes.code, 0, `clean file preview must succeed:\n${cleanRes.stdout}\n${cleanRes.stderr}`);
      assert.equal(JSON.parse(cleanRes.stdout).ok, true);

      const xattrRes = await execCmd(recodeBin, ['patch', 'preview', '--json'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
        stdin: JSON.stringify({
          edits: [{ path: 'xattred.txt', old_text: 'xattr before', new_text: 'xattr after' }],
        }),
      });
      assert.notEqual(xattrRes.code, 0, 'file with visible xattr must be refused');
      assert.match(xattrRes.stdout + xattrRes.stderr, /attributes|ACLs|xattr/i);
    } finally {
      sandbox.cleanup();
    }
  });

  test('F2: non-UTF-8 and APFS edge behavior tests pass on macOS', { skip: needsCargo() }, async () => {
    const skills = await cargoTest({
      pkg: 'recode',
      testTarget: 'skills_cli',
      filter: 'inventory_refuses_linked_roots_and_unsafe_directory_names',
      cwd: REPO_ROOT,
      timeoutMs: 45_000,
    });
    const listFt = await cargoTest({
      pkg: 'recode-tools',
      testTarget: 'file_tools',
      filter: 'listing_escapes_and_filters_untrusted_names_and_protected_entries',
      cwd: REPO_ROOT,
      timeoutMs: 45_000,
    });
    const searchFt = await cargoTest({
      pkg: 'recode-tools',
      testTarget: 'file_tools',
      filter: 'search_escapes_untrusted_paths_and_lines_and_skips_sensitive_names',
      cwd: REPO_ROOT,
      timeoutMs: 45_000,
    });
    const results = { skills, listFt, searchFt };

    assert.equal(results.skills.ok, true, `${results.skills.stdout}\n${results.skills.stderr}`);
    assert.equal(results.listFt.ok, true, `${results.listFt.stdout}\n${results.listFt.stderr}`);
    assert.equal(results.searchFt.ok, true, `${results.searchFt.stdout}\n${results.searchFt.stderr}`);
  });

  test('F2: vm non-Linux unsupported check returns clean error on macOS', async () => {
    const recodeBin = await resolveRecodeBin();
    const sandbox = createSandbox({ name: 'f2-vm-nonlinux' });
    const swarmParent = path.join(sandbox.root, 'swarm-ws');
    fs.mkdirSync(swarmParent, { recursive: true });

    try {
      sandbox.writeFile('hello.txt', 'before\n');
      const asset = (name) => {
        const p = path.join(sandbox.root, name);
        const content = Buffer.from(`dummy-${name}`);
        fs.writeFileSync(p, content);
        return {
          path: p,
          sha256: crypto.createHash('sha256').update(content).digest('hex'),
        };
      };
      const vmConfigPath = path.join(sandbox.root, 'vm-config.json');
      fs.writeFileSync(
        vmConfigPath,
        JSON.stringify({
          format: 'recode-vm@v1',
          qemu: asset('qemu'),
          kernel: asset('kernel'),
          busybox: asset('busybox'),
          bios: asset('bios'),
          linuxboot_dma: asset('linuxboot_dma'),
          kvmvapic: asset('kvmvapic'),
        }),
      );

      const mockSwarm = path.join(REPO_ROOT, 'examples', 'mock-swarm.json');
      const res = await execCmd(
        recodeBin,
        [
          '--no-save',
          '--swarm',
          '--swarm-dir',
          swarmParent,
          '--swarm-vm',
          vmConfigPath,
          '--swarm-check',
          'true',
          '--mock',
          mockSwarm,
          '-x',
          'Check VM on macOS',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env, timeoutMs: 20_000 },
      );

      assert.notEqual(res.code, 0);
      assert.equal(res.signal, null);
      assert.match(res.stdout + res.stderr, /VM check did not complete|unsupported|requested check failed/i);
    } finally {
      sandbox.cleanup();
    }
  });

  test('F2: find_files ranking parity passes on macOS', { skip: needsCargo() }, async () => {
    const res = await cargoTest({
      pkg: 'recode-tools',
      testTarget: 'file_tools',
      filter: 'find_files',
      cwd: REPO_ROOT,
      timeoutMs: 50_000,
    });
    assert.equal(res.timedOut, false);
    assert.equal(res.ok, true, `find_files failed:\n${res.stdout}\n${res.stderr}`);
    assert.ok(res.stdout.includes('test result: ok.'), res.stdout);
  });
});

describe('F3: Configurable Anthropic version & thinking', () => {
  test('F3: capability fallback when Anthropic model lacks adaptive thinking', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockAnthropicServer((reqCtx) => {
      if (reqCtx.body?.thinking?.type === 'adaptive') {
        return {
          status: 400,
          type: 'invalid_request_error',
          message: 'thinking.type adaptive is not supported by this model',
        };
      }
      return {
        model: reqCtx.body.model,
        blocks: [{ type: 'text', deltas: ['ADAPTIVE_FALLBACK_OK'] }],
      };
    });
    const sandbox = createSandbox({
      name: 'f3-cap-fallback',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-cap-fallback-key',
      },
    });

    try {
      const res = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-3-5-sonnet-20241022', '-x', 'hello'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      assert.equal(res.code, 0, `Expected fallback success:\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
      assert.ok(server.requests.length >= 1);
      const lastReq = server.requests[server.requests.length - 1];
      assert.notEqual(lastReq.body.thinking?.type, 'adaptive');
      assert.ok(res.stdout.includes('ADAPTIVE_FALLBACK_OK'));
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F3: invalid or unsupported anthropic-version HTTP 400 fails without silent fallback', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockAnthropicServer([
      {
        status: 400,
        type: 'invalid_request_error',
        message: 'anthropic-version header 1999-01-01 is unsupported',
      },
      {
        model: 'claude-sonnet-5-5',
        blocks: [{ type: 'text', deltas: ['SHOULD_NOT_RETRY'] }],
      },
    ]);
    const secretKey = 'sk-ant-no-fallback-secret-9876543210';
    const sandbox = createSandbox({
      name: 'f3-bad-version',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: secretKey,
        ANTHROPIC_API_VERSION: '1999-01-01',
      },
    });

    try {
      writeSettings(sandbox, {
        routing: {
          connections: {
            anthropic: {
              kind: 'anthropic',
              headers: { 'anthropic-version': '1999-01-01' },
            },
          },
        },
      });

      const res = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '-x', 'bad version'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      assert.notEqual(res.code, 0);
      assert.equal(server.requests.length, 1, 'HTTP 400 unsupported version must not silently retry/fallback');
      assert.equal(server.requests[0].headers['anthropic-version'], '1999-01-01');
      assert.equal((res.stdout + res.stderr).includes(secretKey), false);
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F3: thinking budget_tokens boundaries (min valid vs exceeding max_tokens)', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockAnthropicServer((reqCtx) => {
      const t = reqCtx.body?.thinking;
      const maxTok = reqCtx.body?.max_tokens ?? 0;
      if (t?.type === 'enabled' && t.budget_tokens >= maxTok) {
        return {
          status: 400,
          type: 'invalid_request_error',
          message: 'thinking.budget_tokens must be less than max_tokens',
        };
      }
      return {
        model: reqCtx.body.model,
        blocks: [{ type: 'text', deltas: ['BUDGET_BOUNDARY_OK'] }],
      };
    });

    const sandboxMin = createSandbox({
      name: 'f3-budget-min',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-budget-min',
        RECODE_ANTHROPIC_THINKING: 'budget_tokens',
        RECODE_THINKING_BUDGET: '1024',
        ANTHROPIC_THINKING_BUDGET: '1024',
      },
    });
    const sandboxOver = createSandbox({
      name: 'f3-budget-over',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-budget-over',
        RECODE_ANTHROPIC_THINKING: 'budget_tokens',
        RECODE_THINKING_BUDGET: '50000',
        ANTHROPIC_THINKING_BUDGET: '50000',
      },
    });

    try {
      writeSettings(sandboxMin, {
        ui: { show_thinking: true },
        anthropic: { thinking: { mode: 'budget_tokens', budget_tokens: 1024 } },
      });
      const minRes = await execCmd(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'anthropic',
          '--model',
          'claude-sonnet-5-5',
          '--output-per-request',
          '4096',
          '-x',
          'min budget',
        ],
        { cwd: sandboxMin.projectDir, env: sandboxMin.env },
      );
      assert.equal(minRes.code, 0, minRes.stderr);
      assert.equal(server.requests.length, 1);
      assert.deepEqual(server.requests[0].body.thinking, { type: 'enabled', budget_tokens: 1024 });
      assert.ok(server.requests[0].body.thinking.budget_tokens < server.requests[0].body.max_tokens);

      writeSettings(sandboxOver, {
        ui: { show_thinking: true },
        anthropic: { thinking: { mode: 'budget_tokens', budget_tokens: 50000 } },
      });
      const overRes = await execCmd(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'anthropic',
          '--model',
          'claude-sonnet-5-5',
          '--output-per-request',
          '4096',
          '-x',
          'exceeding budget',
        ],
        { cwd: sandboxOver.projectDir, env: sandboxOver.env },
      );
      // Either recode rejects/clamps before sending or surfaces HTTP 400 cleanly; never succeeds with budget >= max_tokens
      if (overRes.code === 0) {
        const last = server.requests[server.requests.length - 1];
        assert.ok(
          !last.body.thinking?.budget_tokens || last.body.thinking.budget_tokens < last.body.max_tokens,
          `Accepted budget_tokens must be < max_tokens: ${JSON.stringify(last.body)}`,
        );
      } else {
        assert.equal(overRes.signal, null);
      }
    } finally {
      await server.close();
      sandboxMin.cleanup();
      sandboxOver.cleanup();
    }
  });

  test('F3: ANTHROPIC_AUTH_TOKEN and sk-ant-oat bearer + anthropic-beta auth parity', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockAnthropicServer(
      () => ({
        model: 'claude-sonnet-5-5',
        blocks: [{ type: 'text', deltas: ['OAUTH_AUTH_OK'] }],
      }),
    );

    const sandboxToken = createSandbox({
      name: 'f3-auth-token',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_AUTH_TOKEN: 'oat-env-bearer-token-123',
      },
    });
    const sandboxPrefix = createSandbox({
      name: 'f3-oat-prefix',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-oat01-synthetic-token-456',
      },
    });

    try {
      const r1 = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '-x', 'auth token'],
        { cwd: sandboxToken.projectDir, env: sandboxToken.env },
      );
      assert.equal(r1.code, 0, r1.stderr);
      assert.equal(server.requests[0].headers.authorization, 'Bearer oat-env-bearer-token-123');
      assert.equal(server.requests[0].headers['x-api-key'], undefined);
      assert.ok((server.requests[0].headers['anthropic-beta'] || '').includes('oauth-2025-04-20'));

      const r2 = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '-x', 'oat prefix'],
        { cwd: sandboxPrefix.projectDir, env: sandboxPrefix.env },
      );
      assert.equal(r2.code, 0, r2.stderr);
      assert.equal(server.requests[1].headers.authorization, 'Bearer sk-ant-oat01-synthetic-token-456');
      assert.equal(server.requests[1].headers['x-api-key'], undefined);
      assert.ok((server.requests[1].headers['anthropic-beta'] || '').includes('oauth-2025-04-20'));
    } finally {
      await server.close();
      sandboxToken.cleanup();
      sandboxPrefix.cleanup();
    }
  });

  test('F3: Anthropic HTTP 429 and 529 retry vs non-retryable 400 error exit codes', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockAnthropicServer([
      { status: 429, shouldRetry: true, retryAfterMs: 20, message: 'rate limit retry' },
      { status: 529, shouldRetry: true, retryAfterMs: 20, message: 'overloaded retry' },
      { model: 'claude-sonnet-5-5', blocks: [{ type: 'text', deltas: ['RETRY_429_529_OK'] }] },
      { status: 400, type: 'invalid_request_error', message: 'bad payload fatal' },
    ]);

    const secretKey = 'sk-ant-retry-secret-no-leak-00112233';
    const sandbox = createSandbox({
      name: 'f3-retry-429',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: secretKey,
      },
    });

    try {
      const retryRes = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '-x', 'retry test'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(retryRes.code, 0, retryRes.stderr);
      assert.equal(server.requests.length, 3);
      assert.ok(retryRes.stdout.includes('RETRY_429_529_OK'));

      const fatalRes = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '-x', 'fatal 400'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.notEqual(fatalRes.code, 0);
      assert.equal(server.requests.length, 4, 'HTTP 400 must not be retried');
      assert.equal((fatalRes.stdout + fatalRes.stderr).includes(secretKey), false);
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });
});

describe('F4: OpenAI Responses SSE & parity', () => {
  test('F4: OpenAI Responses incomplete, failed, and refusal SSE error handling', async () => {
    const recodeBin = await resolveRecodeBin();
    let mode = 'incomplete';
    const rawServer = await startRawHttpServer((req, res) => {
      let raw = '';
      req.on('data', (c) => {
        raw += c.toString('utf8');
      });
      req.on('end', () => {
        if (req.method !== 'POST' || !req.url?.endsWith('/responses')) {
          res.writeHead(404);
          res.end();
          return;
        }
        res.writeHead(200, {
          'content-type': 'text/event-stream; charset=utf-8',
          'cache-control': 'no-cache',
        });
        const emit = (ev, data) => {
          res.write(`event: ${ev}\ndata: ${JSON.stringify(data)}\n\n`);
        };
        emit('response.created', {
          type: 'response.created',
          response: { id: 'resp_edge', object: 'response', status: 'in_progress', model: 'gpt-6-sol', output: [] },
        });
        if (mode === 'incomplete') {
          const fcItem = {
            id: 'fc_cut',
            type: 'function_call',
            call_id: 'call_cut_1',
            name: 'write_file',
            arguments: '{"path":"should_not_exist.txt","content":"bad"}',
            status: 'incomplete',
          };
          emit('response.output_item.added', { type: 'response.output_item.added', output_index: 0, item: fcItem });
          emit('response.output_item.done', { type: 'response.output_item.done', output_index: 0, item: fcItem });
          emit('response.incomplete', {
            type: 'response.incomplete',
            response: {
              id: 'resp_edge',
              object: 'response',
              status: 'incomplete',
              incomplete_details: { reason: 'max_output_tokens' },
              model: 'gpt-6-sol',
              output: [fcItem],
            },
          });
        } else if (mode === 'failed') {
          emit('response.failed', {
            type: 'response.failed',
            response: {
              id: 'resp_edge',
              object: 'response',
              status: 'failed',
              model: 'gpt-6-sol',
              error: { code: 'server_error', message: 'Mock OpenAI stream failed' },
              output: [],
            },
          });
        } else {
          emit('response.output_item.added', {
            type: 'response.output_item.added',
            output_index: 0,
            item: { id: 'msg_ref', type: 'message', status: 'in_progress', role: 'assistant', content: [] },
          });
          emit('response.content_part.added', {
            type: 'response.content_part.added',
            item_id: 'msg_ref',
            output_index: 0,
            content_index: 0,
            part: { type: 'refusal', refusal: '' },
          });
          emit('response.refusal.delta', {
            type: 'response.refusal.delta',
            item_id: 'msg_ref',
            output_index: 0,
            content_index: 0,
            delta: 'Refused by policy.',
          });
          const msgDone = {
            id: 'msg_ref',
            type: 'message',
            status: 'completed',
            role: 'assistant',
            content: [{ type: 'refusal', refusal: 'Refused by policy.' }],
          };
          emit('response.output_item.done', { type: 'response.output_item.done', output_index: 0, item: msgDone });
          emit('response.completed', {
            type: 'response.completed',
            response: { id: 'resp_edge', object: 'response', status: 'completed', model: 'gpt-6-sol', output: [msgDone] },
          });
        }
        res.end();
      });
    });

    const sandbox = createSandbox({
      name: 'f4-sse-errors',
      extraEnv: {
        OPENAI_BASE_URL: rawServer.baseUrl,
        OPENAI_API_KEY: 'sk-openai-sse-errors',
      },
    });

    try {
      mode = 'incomplete';
      const incRes = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'openai', '--model', 'gpt-6-sol', '-x', 'incomplete test'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(incRes.signal, null);
      assert.equal(sandbox.exists('should_not_exist.txt'), false, 'incomplete tool_call must never execute');

      mode = 'failed';
      const failRes = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'openai', '--model', 'gpt-6-sol', '-x', 'failed test'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.notEqual(failRes.code, 0);
      assert.equal(failRes.signal, null);

      mode = 'refusal';
      const refRes = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'openai', '--model', 'gpt-6-sol', '-x', 'refusal test'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(refRes.signal, null);
      assert.match(refRes.stdout + refRes.stderr, /Refused by policy|refus/i);
    } finally {
      await rawServer.close();
      sandbox.cleanup();
    }
  });

  test('F4: OpenAI Responses malformed SSE chunks and multi-byte UTF-8 boundary split across frames', async () => {
    const recodeBin = await resolveRecodeBin();
    let mode = 'utf8_split';
    const rawServer = await startRawHttpServer((req, res) => {
      req.resume();
      req.on('end', () => {
        res.writeHead(200, {
          'content-type': 'text/event-stream; charset=utf-8',
          'cache-control': 'no-cache',
        });
        if (mode === 'utf8_split') {
          const prefix =
            'event: response.created\ndata: {"type":"response.created","response":{"id":"r1","object":"response","status":"in_progress","model":"gpt-6-sol","output":[]}}\n\n' +
            'event: response.output_item.added\ndata: {"type":"response.output_item.added","output_index":0,"item":{"id":"m1","type":"message","status":"in_progress","role":"assistant","content":[]}}\n\n' +
            'event: response.content_part.added\ndata: {"type":"response.content_part.added","item_id":"m1","output_index":0,"content_index":0,"part":{"type":"output_text","text":""}}\n\n';
          res.write(prefix);
          const deltaFrame = Buffer.from(
            'event: response.output_text.delta\ndata: {"type":"response.output_text.delta","item_id":"m1","output_index":0,"content_index":0,"delta":"Emoji 🚀 and CJK 中文"}\n\n',
            'utf8',
          );
          const emojiPos = deltaFrame.indexOf(0xf0);
          const splitAt = emojiPos + 2; // middle of 4-byte UTF-8 sequence
          res.write(deltaFrame.subarray(0, splitAt));
          setTimeout(() => {
            if (!res.destroyed) {
              res.write(deltaFrame.subarray(splitAt));
              const tail =
                'event: response.output_item.done\ndata: {"type":"response.output_item.done","output_index":0,"item":{"id":"m1","type":"message","status":"completed","role":"assistant","content":[{"type":"output_text","text":"Emoji 🚀 and CJK 中文"}]}}\n\n' +
                'event: response.completed\ndata: {"type":"response.completed","response":{"id":"r1","object":"response","status":"completed","model":"gpt-6-sol","output":[{"id":"m1","type":"message","status":"completed","role":"assistant","content":[{"type":"output_text","text":"Emoji 🚀 and CJK 中文"}]}]}}\n\n';
              res.end(tail);
            }
          }, 20);
        } else {
          res.write(
            'event: response.created\ndata: {"type":"response.created","response":{"id":"r2","object":"response","status":"in_progress","model":"gpt-6-sol","output":[]}}\n\n',
          );
          res.end('event: response.output_text.delta\ndata: {malformed_json_frame\n\n');
        }
      });
    });

    const sandbox = createSandbox({
      name: 'f4-utf8-malformed',
      extraEnv: {
        OPENAI_BASE_URL: rawServer.baseUrl,
        OPENAI_API_KEY: 'sk-openai-utf8-split',
      },
    });

    try {
      mode = 'utf8_split';
      const utf8Res = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'openai', '--model', 'gpt-6-sol', '-x', 'utf8 split'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(utf8Res.code, 0, utf8Res.stderr);
      assert.ok(utf8Res.stdout.includes('Emoji 🚀 and CJK 中文'), utf8Res.stdout);
      assert.equal(utf8Res.stdout.includes('\ufffd'), false, 'UTF-8 split must not produce replacement char');

      mode = 'malformed';
      const badRes = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'openai', '--model', 'gpt-6-sol', '-x', 'malformed sse'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.notEqual(badRes.code, 0);
      assert.equal(badRes.signal, null);
    } finally {
      await rawServer.close();
      sandbox.cleanup();
    }
  });

  test('F4: OpenAI Responses unknown model fallback and capability bounds', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockOpenAiResponsesServer([
      {
        status: 404,
        type: 'invalid_request_error',
        code: 'model_not_found',
        message: 'The model gpt-custom-unknown-99 does not exist',
      },
    ]);
    const sandbox = createSandbox({
      name: 'f4-unknown-model',
      extraEnv: {
        OPENAI_BASE_URL: server.baseUrl,
        OPENAI_API_KEY: 'sk-openai-unknown-model',
      },
    });

    try {
      const res = await execCmd(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'openai',
          '--model',
          'gpt-custom-unknown-99',
          '--output-per-request',
          '4096',
          '-x',
          'unknown model test',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.notEqual(res.code, 0);
      assert.equal(server.requests.length, 1);
      assert.equal(server.requests[0].body.model, 'gpt-custom-unknown-99');
      assert.equal(server.requests[0].body.max_output_tokens, 4096);
      assert.equal(server.requests[0].body.stream, true);
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F4: OpenAI cross-provider replay drops foreign opaque and thinking blocks cleanly', async () => {
    const recodeBin = await resolveRecodeBin();
    const anthropicServer = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [
          { type: 'thinking', deltas: ['PRIVATE_THOUGHT_99'], signature: 'sig_foreign_opaque_99' },
          { type: 'redacted_thinking', data: 'opaque_redacted_blob_99' },
          { type: 'text', deltas: ['VISIBLE_REPLAY_TEXT_88'] },
        ],
      },
    ]);
    const openaiServer = await startMockOpenAiResponsesServer([
      (reqCtx) => {
        const serialized = JSON.stringify(reqCtx.body.input);
        assert.ok(serialized.includes('VISIBLE_REPLAY_TEXT_88'), `Missing visible text in ${serialized}`);
        assert.equal(serialized.includes('sig_foreign_opaque_99'), false, 'Foreign signature leaked into OpenAI input');
        assert.equal(serialized.includes('opaque_redacted_blob_99'), false, 'Foreign opaque blob leaked into OpenAI input');
        assert.equal(serialized.includes('redacted_thinking'), false);
        return {
          model: 'gpt-6-sol',
          text: 'CLEAN_FOREIGN_REPLAY_OK',
        };
      },
    ]);
    const sandbox = createSandbox({
      name: 'f4-drop-foreign',
      extraEnv: {
        ANTHROPIC_BASE_URL: anthropicServer.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-foreign-drop',
        OPENAI_BASE_URL: openaiServer.baseUrl,
        OPENAI_API_KEY: 'sk-openai-foreign-drop',
      },
    });

    try {
      const t1 = await execCmd(
        recodeBin,
        ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '--stream-json', '-x', 'Turn 1'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(t1.code, 0, t1.stderr);
      const initLine = t1.stdout
        .trim()
        .split('\n')
        .map((l) => JSON.parse(l))
        .find((m) => m.type === 'system' && m.subtype === 'init');
      assert.ok(initLine?.session_id);

      const t2 = await execCmd(
        recodeBin,
        ['--provider', 'openai', '--model', 'gpt-6-sol', '--resume', initLine.session_id, '--stream-json', '-x', 'Turn 2'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(t2.code, 0, t2.stderr);
      assert.ok(t2.stdout.includes('CLEAN_FOREIGN_REPLAY_OK'));
    } finally {
      await anthropicServer.close();
      await openaiServer.close();
      sandbox.cleanup();
    }
  });

  test('F4: OpenAI HTTP 429/5xx retry vs 401 rejection without leaking API key', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockOpenAiResponsesServer([
      { status: 429, shouldRetry: true, retryAfterMs: 20, message: 'openai rate limit' },
      { status: 500, shouldRetry: true, retryAfterMs: 20, message: 'openai transient 500' },
      { model: 'gpt-6-sol', text: 'OPENAI_RETRY_OK' },
      { status: 401, type: 'authentication_error', message: 'invalid api key' },
    ]);
    const secretKey = 'sk-openai-secret-leak-guard-99999';
    const sandbox = createSandbox({
      name: 'f4-retry-401',
      extraEnv: {
        OPENAI_BASE_URL: server.baseUrl,
        OPENAI_API_KEY: secretKey,
      },
    });

    try {
      const retryRes = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'openai', '--model', 'gpt-6-sol', '-x', 'retry openai'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(retryRes.code, 0, retryRes.stderr);
      assert.equal(server.requests.length, 3);
      assert.ok(retryRes.stdout.includes('OPENAI_RETRY_OK'));

      const authRes = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'openai', '--model', 'gpt-6-sol', '-x', 'auth fail'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.notEqual(authRes.code, 0);
      assert.equal(server.requests.length, 4, 'HTTP 401 must not retry');
      assert.equal((authRes.stdout + authRes.stderr).includes(secretKey), false, 'API key leaked in output');
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });
});

describe('F5: End-to-end incremental streaming', () => {
  test('F5: incremental secret redaction splits across delta chunks without leaking', async () => {
    const recodeBin = await resolveRecodeBin();
    const secret = SYNTHETIC_SECRETS.anthropicKey; // sk-ant-api03-TEST0123456789abcdefghij
    const secretChunks = ['prefix ', 'sk-ant-', 'api03-TEST', '0123456789', 'abcdefghij', ' suffix'];
    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [
          { type: 'thinking', deltas: secretChunks, signature: 'sig_sec' },
          { type: 'text', deltas: secretChunks },
        ],
      },
    ]);
    const sandbox = createSandbox({
      name: 'f5-redact-split',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-driver-key',
      },
    });

    try {
      const client = spawnLineClient(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'anthropic',
          '--model',
          'claude-sonnet-5-5',
          '--stream-json',
          '--partial-messages',
          '--thinking',
          '-x',
          'redact streamed secret',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      try {
        const result = await client.waitForResult(6000);
        assert.equal(result.data.subtype, 'success');
        const exit = await client.waitForExit(5000);
        assert.equal(exit.code, 0);

        const allRaw = client.events.map((e) => e.raw).join('\n') + '\n' + client.stderr();
        assert.equal(allRaw.includes(secret), false, 'Full secret leaked in streamed output');
        assert.equal(allRaw.includes('TEST0123456789abcdefghij'), false, 'Secret body leaked across deltas');
        assert.ok(client.events.some((e) => e.data.type === 'stream_event'), 'Expected partial stream_event lines');
      } finally {
        await client.close();
      }
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F5: terminal control-char, ANSI CSI, and bidi override sanitization on streamed deltas', async () => {
    const recodeBin = await resolveRecodeBin();
    const unsafeDeltas = ['\x1b[31mRED', '\x1b[0m ', '\u202eBIDI', '\x07BELL'];
    const server = await startMockAnthropicServer([
      { model: 'claude-sonnet-5-5', blocks: [{ type: 'text', deltas: unsafeDeltas }] },
      { model: 'claude-sonnet-5-5', blocks: [{ type: 'text', deltas: unsafeDeltas }] },
    ]);
    const sandbox = createSandbox({
      name: 'f5-sanitize',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-sanitize-key',
      },
    });

    try {
      // 1. JSON stream mode: raw ESC/BEL/bidi must be escaped or replaced, never raw control bytes
      const jsonRes = await execCmd(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'anthropic',
          '--model',
          'claude-sonnet-5-5',
          '--stream-json',
          '--partial-messages',
          '-x',
          'sanitize json',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(jsonRes.code, 0, jsonRes.stderr);
      assert.equal(/[\x1b\x07\u202e]/.test(jsonRes.stdout), false, `Raw control/bidi char in JSON stream: ${jsonRes.stdout}`);
      assert.ok(jsonRes.stdout.includes('"stream_event"'));

      // 2. Plain terminal text mode: raw ESC/BEL/bidi must be replaced cleanly
      const textRes = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '-x', 'sanitize text'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(textRes.code, 0, textRes.stderr);
      assert.equal(/[\x1b\x07\u202e]/.test(textRes.stdout), false, `Raw control/bidi char in text stdout: ${textRes.stdout}`);
      assert.ok(textRes.stdout.includes('RED'));
      assert.ok(textRes.stdout.includes('BIDI'));
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F5: omitting --partial-messages suppresses stream_event deltas cleanly', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [
          { type: 'thinking', deltas: ['Hidden ', 'thought'], signature: 'sig_no_partial' },
          { type: 'text', deltas: ['Part A ', 'Part B'] },
        ],
      },
    ]);
    const sandbox = createSandbox({
      name: 'f5-no-partial',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-no-partial',
      },
    });

    try {
      const client = spawnLineClient(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '--stream-json', '-x', 'no partials'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      try {
        const result = await client.waitForResult(6000);
        assert.equal(result.data.subtype, 'success');
        assert.ok(result.data.result.includes('Part A Part B'));
        const exit = await client.waitForExit(5000);
        assert.equal(exit.code, 0);

        const streamEvents = client.events.filter((e) => e.data.type === 'stream_event');
        assert.equal(streamEvents.length, 0, 'stream_event must not be emitted without --partial-messages');
        assert.ok(client.events.some((e) => e.data.type === 'assistant'));
      } finally {
        await client.close();
      }
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F5: mid-stream SSE connection drop and live-input cut emit clean termination without hanging', async () => {
    const recodeBin = await resolveRecodeBin();
    const gateCut = createChunkGate({ initiallyOpen: 3 });
    const server = await startMockAnthropicServer([
      // 1. Mid-stream TCP drop at frame 3
      {
        model: 'claude-sonnet-5-5',
        blocks: [{ type: 'text', deltas: ['PARTIAL_BEFORE_DROP ', 'NEVER_SENT'] }],
        gate: async (idx, _frame, { res }) => {
          if (idx === 3) {
            res.destroy();
          }
        },
      },
      // 2. Gated stream interrupted by live-input cut
      {
        model: 'claude-sonnet-5-5',
        blocks: [{ type: 'text', deltas: ['BEFORE_CUT ', 'AFTER_CUT'] }],
        gate: gateCut,
      },
    ]);
    const sandbox = createSandbox({
      name: 'f5-drop-cut',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-drop-cut',
      },
    });

    try {
      // Subcase A: abrupt mid-stream SSE drop
      const dropClient = spawnLineClient(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'anthropic',
          '--model',
          'claude-sonnet-5-5',
          '--stream-json',
          '--partial-messages',
          '-x',
          'drop stream',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      try {
        const dropExit = await dropClient.waitForExit(5000);
        assert.notEqual(dropExit.code, 0);
        assert.equal(server.requests.length, 1, 'Mid-stream drop must not auto-retry');
        const hasPartial = dropClient.events.some(
          (e) =>
            e.data.type === 'stream_event' &&
            e.data.event?.delta?.text?.includes('PARTIAL_BEFORE_DROP'),
        );
        assert.equal(hasPartial, true, 'Expected partial delta before TCP drop');
      } finally {
        await dropClient.close();
      }

      // Subcase B: live-input cut while gated mid-stream
      const cutClient = spawnLineClient(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'anthropic',
          '--model',
          'claude-sonnet-5-5',
          '--stream-json',
          '--partial-messages',
          '--live-input',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      try {
        cutClient.sendUser('Cancel mid-stream');
        await waitForGateOrExit(gateCut, 3, cutClient.waitForExit(5000), 'F5 cut');
        cutClient.sendCut();
        const result = await cutClient.waitForResult(5000);
        assert.equal(result.data.subtype, 'error_cancelled');
        const cutExit = await cutClient.waitForExit(5000);
        assert.notEqual(cutExit.code, 0);
      } finally {
        gateCut.releaseAll();
        await cutClient.close();
      }
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F5: high-frequency small-chunk burst (120 1-char deltas) arrives in exact order without loss', async () => {
    const recodeBin = await resolveRecodeBin();
    const payload = Array.from({ length: 12 }, (_, i) => `SEG_${String(i).padStart(2, '0')}__`).join('');
    assert.equal(payload.length, 96);
    const fullPayload = payload + 'END_BURST_120_CHARS_DONE';
    assert.equal(fullPayload.length, 120);
    const deltas = Array.from(fullPayload);

    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [{ type: 'text', deltas }],
      },
    ]);
    const sandbox = createSandbox({
      name: 'f5-burst-120',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-burst-120',
      },
    });

    try {
      const client = spawnLineClient(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'anthropic',
          '--model',
          'claude-sonnet-5-5',
          '--stream-json',
          '--partial-messages',
          '-x',
          'burst 120 chars',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      try {
        const result = await client.waitForResult(8000);
        assert.equal(result.data.subtype, 'success');
        const exit = await client.waitForExit(5000);
        assert.equal(exit.code, 0);

        const deltaTexts = client.events
          .filter(
            (e) =>
              e.data.type === 'stream_event' &&
              e.data.event?.type === 'content_block_delta' &&
              e.data.event?.delta?.type === 'text_delta',
          )
          .map((e) => e.data.event.delta.text);

        assert.ok(deltaTexts.length >= 20, `Expected incremental burst deltas, got ${deltaTexts.length}`);
        assert.equal(deltaTexts.join(''), fullPayload);
      } finally {
        await client.close();
      }
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });
});
