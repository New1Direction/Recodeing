import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';

import { cargoCheck, cargoRun, cargoTest } from './lib/cargo_driver.mjs';
import {
  REPO_ROOT,
  createSandbox,
  needsCargo,
  recodeArgs,
  resolveOrbdBin,
  resolveRecodeBin,
} from './lib/env.mjs';
import { makeMinimalPdf, makeMinimalPng } from './lib/fixtures.mjs';
import { spawnLineClient } from './lib/line_client.mjs';
import {
  createChunkGate,
  startMockAnthropicServer,
  startMockOpenAiResponsesServer,
} from './lib/mock_providers.mjs';
import { spawnPty } from './lib/pty_driver.mjs';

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

describe('F1: orbd macOS build & parity', () => {
  test('F1: cargo check -p orbd -p orbd-runner --all-targets parity', { skip: needsCargo() }, async () => {
    const res = await cargoCheck({
      pkg: 'orbd',
      allTargets: true,
      extraArgs: ['-p', 'orbd-runner'],
      cwd: REPO_ROOT,
      timeoutMs: 55_000,
    });
    assert.equal(res.timedOut, false, `cargo check timed out:\n${res.log}`);
    assert.equal(res.ok, true, `cargo check failed:\n${res.stderr}\n${res.log}`);
    assert.equal(res.code, 0);
  });

  test('F1: orbd and orbd-runner CLI help, crash-points, and probe output', async () => {
    const orbdBin = await resolveOrbdBin();
    const runnerBin = await resolveOrbdRunnerBin();
    const sandbox = createSandbox({ name: 'f1-help' });

    try {
      const helpTop = await execCmd(orbdBin, ['--help'], { cwd: sandbox.projectDir, env: sandbox.env });
      assert.equal(helpTop.code, 0, helpTop.stderr);
      assert.ok(helpTop.stdout.includes('host'));
      assert.ok(helpTop.stdout.includes('task'));
      assert.ok(helpTop.stdout.includes('crash-points'));

      const helpHost = await execCmd(orbdBin, ['host', '--help'], { cwd: sandbox.projectDir, env: sandbox.env });
      assert.equal(helpHost.code, 0, helpHost.stderr);
      for (const sub of ['init', 'create', 'list', 'status', 'credential']) {
        assert.ok(helpHost.stdout.includes(sub), `Missing host subcommand ${sub}`);
      }

      const helpTask = await execCmd(orbdBin, ['task', '--help'], { cwd: sandbox.projectDir, env: sandbox.env });
      assert.equal(helpTask.code, 0, helpTask.stderr);
      for (const sub of ['requeue', 'abandon', 'events']) {
        assert.ok(helpTask.stdout.includes(sub), `Missing task subcommand ${sub}`);
      }

      const crashPts = await execCmd(orbdBin, ['crash-points'], { cwd: sandbox.projectDir, env: sandbox.env });
      assert.equal(crashPts.code, 0, crashPts.stderr);
      const points = crashPts.stdout.trim().split('\n').filter(Boolean);
      assert.ok(points.length >= 30, `Expected >= 30 crash points, got ${points.length}`);
      assert.ok(points.includes('claim.before_commit'));
      assert.ok(points.includes('dispatch.after_inbox'));

      const probe = await execCmd(runnerBin, ['probe'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
        timeoutMs: PROBE_TIMEOUT_MS,
      });
      assert.equal(probe.code, 0, probe.stderr);
      const probeJson = JSON.parse(probe.stdout);
      assert.equal(probeJson.os, process.platform === 'darwin' ? 'macos' : process.platform);
      assert.ok(probeJson.toolchains && typeof probeJson.toolchains === 'object');
      assert.equal(probeJson.max_concurrent, 1);
    } finally {
      sandbox.cleanup();
    }
  });

  test('F1: orbd isolated --orb and --home host lifecycle (list, credentials, projects, goals)', async () => {
    const orbdBin = await resolveOrbdBin();
    const sandbox = createSandbox({ name: 'f1-host-lifecycle' });
    const hostHome = path.join(sandbox.root, 'orbd-home');
    fs.mkdirSync(hostHome, { recursive: true });

    try {
      const list1 = await execCmd(
        orbdBin,
        ['--orb', sandbox.orbDir, 'host', '--home', hostHome, 'list', '--json'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(list1.code, 0, list1.stderr);
      assert.deepEqual(JSON.parse(list1.stdout), []);
      assert.ok(fs.existsSync(path.join(hostHome, 'host.db')), 'host.db should be created in isolated home');

      const credSet = await execCmd(
        orbdBin,
        ['host', '--home', hostHome, 'credential', 'set', 'ANTHROPIC_API_KEY'],
        { cwd: sandbox.projectDir, env: sandbox.env, stdin: 'sk-ant-host-test-value\n' },
      );
      assert.equal(credSet.code, 0, credSet.stderr);

      const credList = await execCmd(
        orbdBin,
        ['host', '--home', hostHome, 'credential', 'list'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(credList.code, 0, credList.stderr);
      assert.ok(credList.stdout.includes('ANTHROPIC_API_KEY'));
      assert.equal(credList.stdout.includes('sk-ant-host-test-value'), false);

      const credUnset = await execCmd(
        orbdBin,
        ['host', '--home', hostHome, 'credential', 'unset', 'ANTHROPIC_API_KEY'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(credUnset.code, 0, credUnset.stderr);

      const projList = await execCmd(
        orbdBin,
        ['host', '--home', hostHome, 'project', 'list'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(projList.code, 0, projList.stderr);
      assert.deepEqual(JSON.parse(projList.stdout), []);

      const goalList = await execCmd(
        orbdBin,
        ['host', '--home', hostHome, 'goal', 'list'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(goalList.code, 0, goalList.stderr);
      assert.deepEqual(JSON.parse(goalList.stdout), []);
    } finally {
      sandbox.cleanup();
    }
  });

  test('F1: orbd crash-points and ORBD_BOOT_ID_FILE override handling', { skip: needsCargo() }, async () => {
    const orbdBin = await resolveOrbdBin();
    const sandbox = createSandbox({ name: 'f1-boot-crash' });

    try {
      const pts = await execCmd(orbdBin, ['crash-points'], { cwd: sandbox.projectDir, env: sandbox.env });
      assert.equal(pts.code, 0, pts.stderr);
      assert.ok(pts.stdout.includes('host.after_provision'));
      assert.ok(pts.stdout.includes('agent.model.before_upstream'));
      assert.ok(pts.stdout.includes('goal.after_admission'));

      const bootRes = await cargoTest({
        pkg: 'orbd',
        lib: true,
        filter: 'boot_id_supports_native_and_override_file',
        cwd: REPO_ROOT,
        timeoutMs: 50_000,
      });
      assert.equal(bootRes.timedOut, false);
      assert.equal(bootRes.ok, true, `boot_id test failed:\n${bootRes.stdout}\n${bootRes.stderr}`);
      assert.ok(bootRes.stdout.includes('1 passed'));
    } finally {
      sandbox.cleanup();
    }
  });

  test('F1: cargo test -p orbd --lib and cargo test -p orbd-runner pass on macOS', { skip: needsCargo() }, async () => {
    const r1 = await cargoTest({ pkg: 'orbd', lib: true, cwd: REPO_ROOT, timeoutMs: 50_000 });
    const r2 = await cargoTest({ pkg: 'orbd-runner', cwd: REPO_ROOT, timeoutMs: 50_000 });

    assert.equal(r1.timedOut, false);
    assert.equal(r1.ok, true, `cargo test -p orbd --lib failed:\n${r1.stdout}\n${r1.stderr}`);
    assert.ok(r1.stdout.includes('test result: ok.'));

    assert.equal(r2.timedOut, false);
    assert.equal(r2.ok, true, `cargo test -p orbd-runner failed:\n${r2.stdout}\n${r2.stderr}`);
    assert.ok(r2.stdout.includes('test result: ok.'));
  });
});

describe('F2: Native xattrs & macOS test parity', () => {
  test('F2: cargo test -p recode-tools file_tools and patch_files pass on macOS', { skip: needsCargo() }, async () => {
    const res = await cargoRun({
      args: ['test', '-p', 'recode-tools', '--test', 'file_tools', '--test', 'patch_files'],
      cwd: REPO_ROOT,
      timeoutMs: 45_000,
    });

    assert.equal(res.timedOut, false);
    assert.equal(res.ok, true, `recode-tools file_tools/patch_files failed:\n${res.stdout}\n${res.stderr}`);
  });

  test('F2: cargo test -p recode-agent --lib swarm::handoff passes on macOS', { skip: needsCargo() }, async () => {
    const res = await cargoTest({
      pkg: 'recode-agent',
      lib: true,
      filter: 'swarm::handoff',
      cwd: REPO_ROOT,
      timeoutMs: 45_000,
    });
    assert.equal(res.timedOut, false);
    assert.equal(res.ok, true, `swarm::handoff failed:\n${res.stdout}\n${res.stderr}`);
    assert.ok(res.stdout.includes('test result: ok.'));
  });

  test('F2: cargo test -p recode --test cli four swarm handoff tests run and pass on macOS', { skip: needsCargo() }, async () => {
    const handoffTests = [
      'swarm_can_review_and_apply_a_change_to_a_large_file',
      'swarm_json_handoff_describes_the_reviewed_plan_and_rejects_changes',
      'swarm_plan_does_not_print_a_misleading_command_for_a_directional_path',
      'strict_swarm_apply_rechecks_synthetic_check_evidence_end_to_end',
    ];

    const results = [];
    for (const name of handoffTests) {
      const res = await cargoTest({
        pkg: 'recode',
        testTarget: 'cli',
        filter: name,
        cwd: REPO_ROOT,
        timeoutMs: 45_000,
      });
      results.push({ name, res });
    }

    for (const { name, res } of results) {
      assert.equal(res.timedOut, false, `${name} timed out`);
      assert.equal(res.ok, true, `${name} failed:\n${res.stdout}\n${res.stderr}`);
      assert.ok(
        res.stdout.includes('1 passed; 0 failed'),
        `${name} must not be #[cfg(target_os = "linux")] gated on macOS:\n${res.stdout}`,
      );
    }
  });

  test('F2: recode patch preview succeeds on clean macOS temp workspace file without false xattr rejection', async () => {
    const recodeBin = await resolveRecodeBin();
    const sandbox = createSandbox({ name: 'f2-patch-preview' });

    try {
      sandbox.writeFile('src/app.txt', 'alpha\nbeta\ngamma\n');
      const payload = JSON.stringify({
        edits: [{ path: 'src/app.txt', old_text: 'beta', new_text: 'BETA_UPDATED' }],
      });

      const res = await execCmd(recodeBin, ['patch', 'preview', '--json'], {
        cwd: sandbox.projectDir,
        env: sandbox.env,
        stdin: payload,
      });

      assert.equal(res.code, 0, `patch preview failed:\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
      const parsed = JSON.parse(res.stdout);
      assert.equal(parsed.ok, true, res.stdout);
      assert.ok(parsed.preview.review_id);
      assert.ok(parsed.message.includes('-beta') && parsed.message.includes('+BETA_UPDATED'));
      assert.equal(sandbox.readFile('src/app.txt'), 'alpha\nbeta\ngamma\n');
    } finally {
      sandbox.cleanup();
    }
  });

  test('F2: cargo test -p recode skills_cli, imorb, and dashboard_cli pass on macOS', { skip: needsCargo() }, async () => {
    const res = await cargoRun({
      args: ['test', '-p', 'recode', '--test', 'skills_cli', '--test', 'imorb', '--test', 'dashboard_cli'],
      cwd: REPO_ROOT,
      timeoutMs: 45_000,
    });

    assert.equal(res.timedOut, false);
    assert.equal(res.ok, true, `skills_cli/imorb/dashboard_cli failed:\n${res.stdout}\n${res.stderr}`);
  });
});

describe('F3: Configurable Anthropic version & thinking', () => {
  test('F3: default anthropic-version header sent by recode --provider anthropic', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [{ type: 'text', deltas: ['DEFAULT_VER_OK'] }],
      },
    ]);
    const sandbox = createSandbox({
      name: 'f3-default-ver',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-default-ver-key',
      },
    });

    try {
      const res = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '-x', 'ping'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      assert.equal(res.code, 0, `recode failed:\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
      assert.equal(server.requests.length, 1);
      assert.match(server.requests[0].headers['anthropic-version'] || '', /^\d{4}-\d{2}-\d{2}$/);
      assert.equal(server.requests[0].headers['x-api-key'], 'sk-ant-default-ver-key');
      assert.equal(server.requests[0].body.stream, true);
      assert.ok(res.stdout.includes('DEFAULT_VER_OK'));
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F3: custom anthropic-version config override sent in request header', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [{ type: 'text', deltas: ['CUSTOM_VER_OK'] }],
      },
    ]);
    const sandbox = createSandbox({
      name: 'f3-custom-ver',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-custom-ver-key',
        ANTHROPIC_API_VERSION: '2024-06-20',
      },
    });

    try {
      writeSettings(sandbox, {
        routing: {
          connections: {
            anthropic: {
              kind: 'anthropic',
              headers: { 'anthropic-version': '2024-06-20' },
            },
          },
        },
      });

      const res = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '-x', 'custom version'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      assert.equal(res.code, 0, `recode failed:\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
      assert.equal(server.requests.length, 1);
      assert.equal(server.requests[0].headers['anthropic-version'], '2024-06-20');
      assert.ok(res.stdout.includes('CUSTOM_VER_OK'));
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F3: thinking mode adaptive sent in Anthropic request body', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [
          { type: 'thinking', deltas: ['Adaptive thought'], signature: 'sig_adapt' },
          { type: 'text', deltas: ['ADAPTIVE_OK'] },
        ],
      },
    ]);
    const sandbox = createSandbox({
      name: 'f3-think-adaptive',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-adaptive-key',
      },
    });

    try {
      writeSettings(sandbox, {
        ui: { show_thinking: true },
        anthropic: { thinking: { mode: 'adaptive' } },
      });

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
          'think adaptively',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      try {
        const result = await client.waitForResult(8000);
        assert.equal(result.data.subtype, 'success');
        const exit = await client.waitForExit(5000);
        assert.equal(exit.code, 0);
        assert.equal(server.requests.length, 1);
        assert.equal(server.requests[0].body.thinking?.type, 'adaptive');
      } finally {
        await client.close();
      }
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F3: thinking mode budget_tokens with explicit budget sent in Anthropic request body', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [
          { type: 'thinking', deltas: ['Budgeted thought'], signature: 'sig_budget' },
          { type: 'text', deltas: ['BUDGET_OK'] },
        ],
      },
    ]);
    const sandbox = createSandbox({
      name: 'f3-think-budget',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-budget-key',
        RECODE_ANTHROPIC_THINKING: 'budget_tokens',
        RECODE_THINKING_BUDGET: '2048',
        ANTHROPIC_THINKING_BUDGET: '2048',
      },
    });

    try {
      writeSettings(sandbox, {
        ui: { show_thinking: true },
        anthropic: { thinking: { mode: 'budget_tokens', budget_tokens: 2048 } },
      });

      const res = await execCmd(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'anthropic',
          '--model',
          'claude-sonnet-5-5',
          '--output-per-request',
          '8192',
          '-x',
          'think with budget',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      assert.equal(res.code, 0, `recode failed:\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
      assert.equal(server.requests.length, 1);
      assert.deepEqual(server.requests[0].body.thinking, {
        type: 'enabled',
        budget_tokens: 2048,
      });
      assert.ok(res.stdout.includes('BUDGET_OK'));
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F3: thinking disabled (off) mode omits or disables thinking in Anthropic request body', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [{ type: 'text', deltas: ['NO_THINK_OK'] }],
      },
    ]);
    const sandbox = createSandbox({
      name: 'f3-think-off',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-nothink-key',
        RECODE_ANTHROPIC_THINKING: 'off',
        RECODE_THINKING: 'off',
      },
    });

    try {
      writeSettings(sandbox, {
        ui: { show_thinking: false },
        anthropic: { thinking: { mode: 'off' } },
      });

      const res = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '-x', 'no thinking'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      assert.equal(res.code, 0, `recode failed:\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
      assert.equal(server.requests.length, 1);
      const thinking = server.requests[0].body.thinking;
      assert.ok(
        thinking === undefined || thinking === null || thinking?.type === 'disabled',
        `Expected thinking omitted or disabled, got ${JSON.stringify(thinking)}`,
      );
      assert.ok(res.stdout.includes('NO_THINK_OK'));
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });
});

describe('F4: OpenAI Responses SSE & parity', () => {
  test('F4: recode --provider openai sends stream: true to POST /v1/responses and parses SSE', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockOpenAiResponsesServer([
      {
        model: 'gpt-6-sol',
        text: 'OPENAI_SSE_OK',
        textDeltas: ['OPENAI_', 'SSE_OK'],
      },
    ]);
    const sandbox = createSandbox({
      name: 'f4-sse',
      extraEnv: {
        OPENAI_BASE_URL: server.baseUrl,
        OPENAI_API_KEY: 'sk-openai-sse-key',
      },
    });

    try {
      const res = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'openai', '--model', 'gpt-6-sol', '-x', 'hello openai'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      assert.equal(res.code, 0, `recode failed:\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
      assert.equal(server.requests.length, 1);
      assert.equal(server.requests[0].path, '/v1/responses');
      assert.equal(server.requests[0].headers.authorization, 'Bearer sk-openai-sse-key');
      assert.equal(server.requests[0].body.stream, true);
      assert.equal(server.requests[0].body.model, 'gpt-6-sol');
      assert.ok(res.stdout.includes('OPENAI_SSE_OK'));
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F4: OpenAI Responses multi-turn function tool calling (delta -> tool exec -> function_call_output)', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockOpenAiResponsesServer([
      {
        model: 'gpt-6-sol',
        toolCalls: [
          {
            id: 'fc_1',
            callId: 'call_read_target',
            name: 'read_file',
            input: { path: 'target.txt' },
          },
        ],
      },
      (reqCtx) => {
        const items = reqCtx.body?.input || [];
        const toolOut = items.find(
          (item) => item.type === 'function_call_output' && item.call_id === 'call_read_target',
        );
        assert.ok(toolOut, `Expected function_call_output in input: ${JSON.stringify(items)}`);
        assert.ok(String(toolOut.output).includes('OPENAI_TOOL_TARGET_42'));
        return {
          model: 'gpt-6-sol',
          text: 'Verified OPENAI_TOOL_TARGET_42',
          textDeltas: ['Verified ', 'OPENAI_TOOL_TARGET_42'],
        };
      },
    ]);
    const sandbox = createSandbox({
      name: 'f4-tool-call',
      extraEnv: {
        OPENAI_BASE_URL: server.baseUrl,
        OPENAI_API_KEY: 'sk-openai-tool-key',
      },
    });

    try {
      sandbox.writeFile('target.txt', 'OPENAI_TOOL_TARGET_42\n');
      const res = await execCmd(
        recodeBin,
        ['--no-save', '--provider', 'openai', '--model', 'gpt-6-sol', '-x', 'Read target.txt'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      assert.equal(res.code, 0, `recode failed:\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
      assert.equal(server.requests.length, 2);
      assert.ok(res.stdout.includes('Verified OPENAI_TOOL_TARGET_42'));
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F4: OpenAI Responses image and PDF inputs sent via live-input multimodal user message', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockOpenAiResponsesServer([
      {
        model: 'gpt-6-sol',
        text: 'MEDIA_RECEIVED_OK',
      },
    ]);
    const sandbox = createSandbox({
      name: 'f4-media',
      extraEnv: {
        OPENAI_BASE_URL: server.baseUrl,
        OPENAI_API_KEY: 'sk-openai-media-key',
      },
    });

    try {
      const pngB64 = makeMinimalPng([10, 20, 30, 255]).toString('base64');
      const pdfB64 = makeMinimalPdf('PDF Parity Check').toString('base64');
      const client = spawnLineClient(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'openai',
          '--model',
          'gpt-6-sol',
          '--stream-json',
          '--live-input',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      try {
        client.sendJson({
          type: 'user',
          message: {
            role: 'user',
            content: [
              { type: 'text', text: 'Inspect PNG and PDF' },
              {
                type: 'image',
                source: { type: 'base64', media_type: 'image/png', data: pngB64 },
              },
              {
                type: 'document',
                name: 'spec.pdf',
                source: { type: 'base64', media_type: 'application/pdf', data: pdfB64 },
              },
            ],
          },
        });
        await client.waitForInit(6000);
        const assistant = await client.waitForEvent((e) => e.type === 'assistant', 6000);
        assert.ok(JSON.stringify(assistant.data).includes('MEDIA_RECEIVED_OK'));
        await client.waitForIdle(6000);
        client.sendShutdown();
        const result = await client.waitForResult(6000);
        assert.equal(result.data.subtype, 'success');
        const exit = await client.waitForExit(5000);
        assert.equal(exit.code, 0);

        assert.equal(server.requests.length, 1);
        const serializedInput = JSON.stringify(server.requests[0].body.input);
        assert.ok(serializedInput.includes('input_image'), `Expected input_image in ${serializedInput}`);
        assert.ok(serializedInput.includes('input_file'), `Expected input_file in ${serializedInput}`);
      } finally {
        await client.close();
      }
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F4: OpenAI Responses reasoning.summary and web_search tool config in request body', async () => {
    const recodeBin = await resolveRecodeBin();
    const server = await startMockOpenAiResponsesServer([
      {
        model: 'gpt-6-sol',
        reasoningSummary: 'Reviewed web search results.',
        reasoningDeltas: ['Reviewed ', 'web search results.'],
        text: 'SEARCH_AND_REASON_OK',
      },
    ]);
    const sandbox = createSandbox({
      name: 'f4-reasoning-web',
      extraEnv: {
        OPENAI_BASE_URL: server.baseUrl,
        OPENAI_API_KEY: 'sk-openai-web-key',
      },
    });

    try {
      writeSettings(sandbox, {
        ui: { show_thinking: true },
        web: { search: 'provider' },
      });

      const res = await execCmd(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'openai',
          '--model',
          'gpt-6-sol',
          '--stream-json',
          '--partial-messages',
          '--thinking',
          '-x',
          'Check web search and reasoning summary',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      assert.equal(res.code, 0, `recode failed:\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
      assert.equal(server.requests.length, 1);
      const body = server.requests[0].body;
      assert.ok(body.reasoning && body.reasoning.summary, `Expected reasoning.summary in ${JSON.stringify(body)}`);
      assert.ok(
        Array.isArray(body.tools) &&
          body.tools.some((t) => t.type === 'web_search' || t.type === 'web_search_preview'),
        `Expected web_search server tool in ${JSON.stringify(body.tools)}`,
      );
      assert.ok(res.stdout.includes('SEARCH_AND_REASON_OK'));
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F4: Cross-provider replay Anthropic -> OpenAI -> Anthropic via --resume', async () => {
    const recodeBin = await resolveRecodeBin();
    const anthropicServer = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [
          { type: 'thinking', deltas: ['Thinking on turn 1'], signature: 'sig_cross_1' },
          { type: 'text', deltas: ['Remembered CROSS_TOKEN_77.'] },
        ],
      },
      (reqCtx) => {
        const serialized = JSON.stringify(reqCtx.body.messages);
        assert.ok(serialized.includes('CROSS_TOKEN_77'), `Anthropic resume missing turn 1 text: ${serialized}`);
        assert.ok(serialized.includes('OPENAI_CONFIRMED_77'), `Anthropic resume missing turn 2 text: ${serialized}`);
        return {
          model: 'claude-sonnet-5-5',
          blocks: [{ type: 'text', deltas: ['ROUNDTRIP_OK'] }],
        };
      },
    ]);
    const openaiServer = await startMockOpenAiResponsesServer([
      (reqCtx) => {
        const serialized = JSON.stringify(reqCtx.body.input);
        assert.ok(serialized.includes('CROSS_TOKEN_77'), `OpenAI resume missing Anthropic text: ${serialized}`);
        return {
          model: 'gpt-6-sol',
          text: 'OPENAI_CONFIRMED_77',
        };
      },
    ]);
    const sandbox = createSandbox({
      name: 'f4-cross-replay',
      extraEnv: {
        ANTHROPIC_BASE_URL: anthropicServer.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-cross-key',
        OPENAI_BASE_URL: openaiServer.baseUrl,
        OPENAI_API_KEY: 'sk-openai-cross-key',
      },
    });

    try {
      // Turn 1: Anthropic
      const t1 = await execCmd(
        recodeBin,
        ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '--stream-json', '-x', 'Save CROSS_TOKEN_77'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(t1.code, 0, `Turn 1 failed:\n${t1.stderr}`);
      const initLine = t1.stdout
        .trim()
        .split('\n')
        .map((l) => JSON.parse(l))
        .find((m) => m.type === 'system' && m.subtype === 'init');
      assert.ok(initLine?.session_id, 'Turn 1 must create a saved take session_id');
      const takeId = initLine.session_id;

      // Turn 2: OpenAI resuming Anthropic take
      const t2 = await execCmd(
        recodeBin,
        ['--provider', 'openai', '--model', 'gpt-6-sol', '--resume', takeId, '--stream-json', '-x', 'Repeat token'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(t2.code, 0, `Turn 2 failed:\n${t2.stderr}`);
      assert.ok(t2.stdout.includes('OPENAI_CONFIRMED_77'));

      // Turn 3: Anthropic resuming OpenAI turn
      const t3 = await execCmd(
        recodeBin,
        ['--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '--resume', takeId, '--stream-json', '-x', 'Final check'],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );
      assert.equal(t3.code, 0, `Turn 3 failed:\n${t3.stderr}`);
      assert.ok(t3.stdout.includes('ROUNDTRIP_OK'));
      assert.equal(anthropicServer.requests.length, 2);
      assert.equal(openaiServer.requests.length, 1);
    } finally {
      await anthropicServer.close();
      await openaiServer.close();
      sandbox.cleanup();
    }
  });
});

describe('F5: End-to-end incremental streaming', () => {
  test('F5: recode --stream-json --partial-messages emits text_delta before mock Anthropic message_stop', async () => {
    const recodeBin = await resolveRecodeBin();
    // 0: message_start, 1: content_block_start, 2: delta1, 3: delta2 (blocked)
    const gate = createChunkGate({ initiallyOpen: 3 });
    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [{ type: 'text', deltas: ['STREAM_PART_1 ', 'STREAM_PART_2'] }],
        gate,
      },
    ]);
    const sandbox = createSandbox({
      name: 'f5-text-delta',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-stream-text',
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
          'Stream text incrementally',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      try {
        await waitForGateOrExit(gate, 3, client.waitForExit(5000), 'F5 text_delta');
        const delta = await client.waitForEvent(
          (e) =>
            e.type === 'stream_event' &&
            e.event?.type === 'content_block_delta' &&
            e.event?.delta?.type === 'text_delta' &&
            e.event.delta.text.includes('STREAM_PART_1'),
          4000,
        );
        assert.ok(delta);
        assert.equal(
          client.events.some((e) => e.data.type === 'assistant' || e.data.type === 'result'),
          false,
          'assistant/result must not arrive before message_stop gate release',
        );

        gate.releaseAll();
        const result = await client.waitForResult(5000);
        assert.equal(result.data.subtype, 'success');
        assert.ok(result.data.result.includes('STREAM_PART_1 STREAM_PART_2'));
        const exit = await client.waitForExit(5000);
        assert.equal(exit.code, 0);
      } finally {
        gate.releaseAll();
        await client.close();
      }
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F5: recode --stream-json --partial-messages --thinking emits thinking_delta before message_stop', async () => {
    const recodeBin = await resolveRecodeBin();
    // 0: message_start, 1: thinking block_start, 2: thinking delta1, 3: thinking delta2 (blocked)
    const gate = createChunkGate({ initiallyOpen: 3 });
    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [
          { type: 'thinking', deltas: ['THINK_STEP_1 ', 'THINK_STEP_2'], signature: 'sig_t1' },
          { type: 'text', deltas: ['FINAL_ANSWER'] },
        ],
        gate,
      },
    ]);
    const sandbox = createSandbox({
      name: 'f5-think-delta',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-stream-think',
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
          'Stream thinking incrementally',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      try {
        await waitForGateOrExit(gate, 3, client.waitForExit(5000), 'F5 thinking_delta');
        const thinkDelta = await client.waitForEvent(
          (e) =>
            e.type === 'stream_event' &&
            e.event?.type === 'content_block_delta' &&
            e.event?.delta?.type === 'thinking_delta' &&
            e.event.delta.thinking.includes('THINK_STEP_1'),
          4000,
        );
        assert.ok(thinkDelta);
        assert.equal(
          client.events.some((e) => e.data.type === 'assistant' || e.data.type === 'result'),
          false,
          'assistant/result must not arrive before gate release',
        );

        gate.releaseAll();
        const result = await client.waitForResult(5000);
        assert.equal(result.data.subtype, 'success');
        assert.ok(result.data.result.includes('FINAL_ANSWER'));
        const exit = await client.waitForExit(5000);
        assert.equal(exit.code, 0);
      } finally {
        gate.releaseAll();
        await client.close();
      }
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F5: OpenAI Responses text_delta and reasoning_summary delta emitted before response.completed', async () => {
    const recodeBin = await resolveRecodeBin();
    // 0:created, 1:r.added, 2:r.delta1, 3:r.delta2, 4:r.done, 5:msg.added, 6:part.added, 7:txt.delta1, 8:txt.delta2(blocked)
    const gate = createChunkGate({ initiallyOpen: 8 });
    const server = await startMockOpenAiResponsesServer([
      {
        model: 'gpt-6-sol',
        reasoningSummary: 'Reason1 Reason2',
        reasoningDeltas: ['Reason1 ', 'Reason2'],
        text: 'Reply1 Reply2',
        textDeltas: ['Reply1 ', 'Reply2'],
        gate,
      },
    ]);
    const sandbox = createSandbox({
      name: 'f5-openai-deltas',
      extraEnv: {
        OPENAI_BASE_URL: server.baseUrl,
        OPENAI_API_KEY: 'sk-openai-stream-deltas',
      },
    });

    try {
      const client = spawnLineClient(
        recodeBin,
        [
          '--no-save',
          '--provider',
          'openai',
          '--model',
          'gpt-6-sol',
          '--stream-json',
          '--partial-messages',
          '--thinking',
          '-x',
          'Stream OpenAI deltas',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      try {
        await waitForGateOrExit(gate, 8, client.waitForExit(5000), 'F5 OpenAI deltas');
        const reasonEv = await client.waitForEvent(
          (e) =>
            e.type === 'stream_event' &&
            e.event?.type === 'content_block_delta' &&
            e.event?.delta?.type === 'thinking_delta' &&
            e.event.delta.thinking.includes('Reason1'),
          4000,
        );
        const textEv = await client.waitForEvent(
          (e) =>
            e.type === 'stream_event' &&
            e.event?.type === 'content_block_delta' &&
            e.event?.delta?.type === 'text_delta' &&
            e.event.delta.text.includes('Reply1'),
          4000,
        );
        assert.ok(reasonEv);
        assert.ok(textEv);
        assert.equal(
          client.events.some((e) => e.data.type === 'assistant' || e.data.type === 'result'),
          false,
        );

        gate.releaseAll();
        const result = await client.waitForResult(5000);
        assert.equal(result.data.subtype, 'success');
        const exit = await client.waitForExit(5000);
        assert.equal(exit.code, 0);
      } finally {
        gate.releaseAll();
        await client.close();
      }
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F5: ToolCallDraft / content_block_start emitted before tool execution completes', async () => {
    const recodeBin = await resolveRecodeBin();
    // 0: message_start, 1: tool_use block_start, 2: input_json_delta chunk1, 3: chunk2 (blocked)
    const gate = createChunkGate({ initiallyOpen: 3 });
    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [
          {
            type: 'tool_use',
            id: 'toolu_draft_1',
            name: 'read_file',
            chunks: ['{"path":', '"note.txt"}'],
          },
        ],
        gate,
      },
      {
        model: 'claude-sonnet-5-5',
        blocks: [{ type: 'text', deltas: ['TOOL_DONE_OK'] }],
      },
    ]);
    const sandbox = createSandbox({
      name: 'f5-tool-draft',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-tool-draft',
      },
    });

    try {
      sandbox.writeFile('note.txt', 'hello draft\n');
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
          'Read note.txt',
        ],
        { cwd: sandbox.projectDir, env: sandbox.env },
      );

      try {
        await waitForGateOrExit(gate, 3, client.waitForExit(5000), 'F5 tool draft');
        const toolStart = await client.waitForEvent(
          (e) =>
            e.type === 'stream_event' &&
            e.event?.type === 'content_block_start' &&
            e.event?.content_block?.type === 'tool_use' &&
            e.event?.content_block?.name === 'read_file',
          4000,
        );
        assert.ok(toolStart);
        assert.equal(
          client.events.some(
            (e) =>
              (e.data.type === 'system' && e.data.subtype === 'tool_started') ||
              (e.data.type === 'user' &&
                Array.isArray(e.data.message?.content) &&
                e.data.message.content.some((b) => b.type === 'tool_result')) ||
              e.data.type === 'result',
          ),
          false,
          'tool execution must not have completed before draft gate release',
        );

        gate.releaseAll();
        const result = await client.waitForResult(6000);
        assert.equal(result.data.subtype, 'success');
        assert.ok(result.data.result.includes('TOOL_DONE_OK'));
        const exit = await client.waitForExit(5000);
        assert.equal(exit.code, 0);
      } finally {
        gate.releaseAll();
        await client.close();
      }
    } finally {
      await server.close();
      sandbox.cleanup();
    }
  });

  test('F5: CLI output streams incrementally on PTY stdout before stream close', async () => {
    const recodeBin = await resolveRecodeBin();
    const gate = createChunkGate({ initiallyOpen: 3 });
    const server = await startMockAnthropicServer([
      {
        model: 'claude-sonnet-5-5',
        blocks: [{ type: 'text', deltas: ['FIRST_PTY_TOKEN ', 'SECOND_PTY_TOKEN'] }],
        gate,
      },
    ]);
    const sandbox = createSandbox({
      name: 'f5-pty-stream',
      extraEnv: {
        ANTHROPIC_BASE_URL: server.baseUrl,
        ANTHROPIC_API_KEY: 'sk-ant-pty-stream',
      },
    });

    let pty;
    try {
      pty = await spawnPty(
        recodeBin,
        ['--no-save', '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', '-x', 'Stream to PTY'],
        { cwd: sandbox.projectDir, env: sandbox.env, rows: 30, cols: 100 },
      );

      await waitForGateOrExit(gate, 3, pty.waitForExit(5000), 'F5 PTY stream');
      await pty.waitFor('FIRST_PTY_TOKEN', { timeoutMs: 4000 });
      assert.equal(
        pty.read({ strip: true }).includes('SECOND_PTY_TOKEN'),
        false,
        'Second token must not appear before gate release',
      );

      gate.releaseAll();
      await pty.waitFor('SECOND_PTY_TOKEN', { timeoutMs: 4000 });
      const exit = await pty.waitForExit(5000);
      assert.equal(exit.code, 0);
    } finally {
      gate.releaseAll();
      await pty?.close();
      await server.close();
      sandbox.cleanup();
    }
  });
});
