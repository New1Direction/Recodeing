import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import test, { describe } from 'node:test';

import { createSandbox, recodeArgs, resolveRecodeBin } from './lib/env.mjs';
import {
  SYNTHETIC_SECRETS,
  makeMinimalPng,
  makeNonImageBinary,
  writeAgentsTree,
} from './lib/fixtures.mjs';
import { spawnLineClient } from './lib/line_client.mjs';
import { createChunkGate, startMockAnthropicServer } from './lib/mock_providers.mjs';
import { applyStep, previewStep, readStep } from './lib/patch_flow.mjs';
import { spawnPty } from './lib/pty_driver.mjs';

function registerCleanup(t) {
  const cleanups = [];
  t.after(async () => {
    while (cleanups.length > 0) {
      const fn = cleanups.pop();
      try {
        await fn();
      } catch {
        // Best-effort cleanup so remaining teardowns still execute.
      }
    }
  });
  return (fn) => {
    cleanups.push(fn);
  };
}

function writeSettings(sandbox, { user, project } = {}) {
  if (user !== undefined) {
    const userSettings = path.join(sandbox.recodeHomeDir, 'config', 'settings.json');
    fs.mkdirSync(path.dirname(userSettings), { recursive: true });
    fs.writeFileSync(userSettings, JSON.stringify(user, null, 2), 'utf8');
  }
  if (project !== undefined) {
    sandbox.writeFile('.recode/settings.json', JSON.stringify(project, null, 2));
  }
}

function runRecodeOnce(binPath, args = [], { cwd, env, timeoutMs = 15_000, input } = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(binPath, recodeArgs(binPath, args), {
      cwd,
      env: env || process.env,
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    const stdoutChunks = [];
    const stderrChunks = [];
    let settled = false;

    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      child.kill('SIGKILL');
      reject(
        new Error(
          `runRecodeOnce timed out after ${timeoutMs}ms (args=${JSON.stringify(args)})\nstdout:\n${Buffer.concat(stdoutChunks).toString('utf8')}\nstderr:\n${Buffer.concat(stderrChunks).toString('utf8')}`,
        ),
      );
    }, timeoutMs);

    child.stdout.on('data', (chunk) => stdoutChunks.push(chunk));
    child.stderr.on('data', (chunk) => stderrChunks.push(chunk));
    child.on('error', (err) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      reject(err);
    });
    child.on('close', (code, signal) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({
        code,
        signal,
        stdout: Buffer.concat(stdoutChunks).toString('utf8'),
        stderr: Buffer.concat(stderrChunks).toString('utf8'),
      });
    });

    if (input !== undefined) {
      child.stdin.write(input, 'utf8');
    }
    child.stdin.end();
  });
}

function querySqlite(dbPath, sql, params = []) {
  const py = [
    'import json, sqlite3, sys',
    'db_path, sql, raw_params = sys.argv[1], sys.argv[2], sys.argv[3]',
    'conn = sqlite3.connect(db_path)',
    'conn.row_factory = sqlite3.Row',
    'cur = conn.execute(sql, json.loads(raw_params))',
    'rows = [dict(r) for r in cur.fetchall()]',
    'conn.close()',
    'print(json.dumps(rows))',
  ].join('\n');
  const out = execFileSync('python3', ['-c', py, dbPath, sql, JSON.stringify(params)], {
    encoding: 'utf8',
    timeout: 10_000,
  });
  return JSON.parse(out);
}

function parseNdjsonLines(stdout) {
  const events = [];
  const parseErrors = [];
  for (const rawLine of String(stdout).split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    try {
      events.push(JSON.parse(line));
    } catch (err) {
      parseErrors.push({ line, error: err.message });
    }
  }
  return { events, parseErrors };
}

function findToolSchema(reqCtx, toolName) {
  const tools = reqCtx.body?.tools;
  assert.ok(Array.isArray(tools), `Expected req.body.tools array, got ${typeof tools}`);
  const spec = tools.find((t) => t?.name === toolName);
  assert.ok(
    spec,
    `Expected tool "${toolName}" to be advertised in req.body.tools (offered: ${tools.map((t) => t?.name).join(', ')})`,
  );
  return spec;
}

function buildDeleteFileArgs(reqCtx, filePath) {
  const spec = findToolSchema(reqCtx, 'delete_file');
  const props = spec.input_schema?.properties || {};
  const keys = Object.keys(props);
  const pathKey = ['path', 'file_path', 'target'].find((k) => keys.includes(k)) || keys[0] || 'path';
  return { [pathKey]: filePath };
}

function buildMoveFileArgs(reqCtx, srcPath, dstPath) {
  const spec = findToolSchema(reqCtx, 'move_file');
  const props = spec.input_schema?.properties || {};
  const keys = Object.keys(props);
  const reqKeys = Array.isArray(spec.input_schema?.required) ? spec.input_schema.required : [];
  const fromKey =
    ['from', 'source', 'src', 'old_path', 'source_path', 'path'].find((k) => keys.includes(k)) ||
    reqKeys[0] ||
    keys[0] ||
    'from';
  const toKey =
    ['to', 'destination', 'dest', 'dst', 'new_path', 'dest_path', 'destination_path', 'target'].find(
      (k) => keys.includes(k) && k !== fromKey,
    ) ||
    reqKeys.find((k) => k !== fromKey) ||
    keys.find((k) => k !== fromKey) ||
    'to';
  return { [fromKey]: srcPath, [toKey]: dstPath };
}

function getPatchItemVariants(reqCtx, toolName = 'patch_files') {
  const spec = findToolSchema(reqCtx, toolName);
  const items = spec.input_schema?.properties?.edits?.items;
  assert.ok(items && typeof items === 'object', `${toolName} schema missing edits.items`);
  if (Array.isArray(items.oneOf)) return items.oneOf;
  if (Array.isArray(items.anyOf)) return items.anyOf;
  return [items];
}

function buildPatchCreateEdit(reqCtx, filePath, content, toolName = 'patch_files') {
  const variants = getPatchItemVariants(reqCtx, toolName);
  for (const variant of variants) {
    const props = variant.properties || {};
    const keys = Object.keys(props);
    const reqKeys = Array.isArray(variant.required) ? variant.required : [];
    const opKey = ['op', 'action', 'kind', 'operation', 'type'].find((k) => keys.includes(k));
    if (opKey) {
      const enumVals = props[opKey]?.enum || (props[opKey]?.const ? [props[opKey].const] : []);
      const createOp = enumVals.find((v) => v === 'create' || v === 'add');
      if (createOp) {
        const contentKey = ['content', 'text', 'new_text', 'body'].find((k) => keys.includes(k)) || 'content';
        return { path: filePath, [opKey]: createOp, [contentKey]: content };
      }
    }
    if (keys.includes('create')) {
      if (props.create?.type === 'boolean') {
        const contentKey = ['content', 'text', 'new_text'].find((k) => keys.includes(k)) || 'content';
        return { path: filePath, create: true, [contentKey]: content };
      }
      return { path: filePath, create: content };
    }
    if (
      !keys.includes('old_text') &&
      !keys.includes('replacements') &&
      (keys.includes('content') || reqKeys.includes('content'))
    ) {
      return { path: filePath, content };
    }
  }
  assert.fail(
    `${toolName} schema does not advertise a create edit variant: ${JSON.stringify(variants)}`,
  );
}

function extractToolResultsFromRequest(reqCtx) {
  const results = [];
  for (const msg of reqCtx.body?.messages || []) {
    if (msg?.role !== 'user' || !Array.isArray(msg.content)) continue;
    for (const block of msg.content) {
      if (block?.type === 'tool_result') {
        results.push(block);
      }
    }
  }
  return results;
}

function extractImageBlocksFromRequest(reqCtx) {
  const images = [];
  const visit = (node) => {
    if (!node || typeof node !== 'object') return;
    if (Array.isArray(node)) {
      for (const item of node) visit(item);
      return;
    }
    if (node.type === 'image' && node.source) {
      images.push(node);
      return;
    }
    for (const val of Object.values(node)) {
      if (val && typeof val === 'object') visit(val);
    }
  };
  visit(reqCtx.body?.messages);
  return images;
}

function extractToolResultEntries(events) {
  const out = [];
  for (const entry of events) {
    const d = entry.data;
    if (d?.type !== 'user' || !Array.isArray(d.message?.content)) continue;
    for (const block of d.message.content) {
      if (block?.type === 'tool_result') {
        out.push({ entry, block, tool: d.tool || null });
      }
    }
  }
  return out;
}

function extractLastUserText(messages) {
  if (!Array.isArray(messages)) return '';
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const msg = messages[i];
    if (msg?.role !== 'user') continue;
    if (typeof msg.content === 'string') return msg.content;
    if (Array.isArray(msg.content)) {
      return msg.content
        .map((b) => (typeof b === 'string' ? b : b?.text || ''))
        .join('\n');
    }
    return '';
  }
  return '';
}

function isSummaryOrCompactionRequest(reqCtx) {
  const tools = reqCtx.body?.tools;
  if (!Array.isArray(tools) || tools.length === 0) return true;
  const systemText =
    typeof reqCtx.body?.system === 'string'
      ? reqCtx.body.system
      : JSON.stringify(reqCtx.body?.system || '');
  const lastUserText = extractLastUserText(reqCtx.body?.messages);
  const summaryPhrasing =
    /write the summary that will replace it|do not continue the task|output only the summary|concise, factual draft summary/i;
  return summaryPhrasing.test(systemText) || summaryPhrasing.test(lastUserText);
}

function makeCorruptedImage(kind) {
  if (kind === 'png-truncated') {
    return Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a]);
  }
  if (kind === 'png-garbage') {
    return Buffer.from('not-a-real-png\x00\xff\xfe\xfd', 'latin1');
  }
  if (kind === 'jpeg-truncated') {
    return Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00]);
  }
  return Buffer.from([0x00, 0x01, 0x02, 0xff]);
}

function makeSymlink(sandbox, linkRel, targetPath) {
  const absLink = sandbox.resolve(linkRel);
  fs.mkdirSync(path.dirname(absLink), { recursive: true });
  fs.symlinkSync(targetPath, absLink);
  return absLink;
}

function makeHardlink(sandbox, linkRel, existingRel) {
  const absLink = sandbox.resolve(linkRel);
  fs.mkdirSync(path.dirname(absLink), { recursive: true });
  fs.linkSync(sandbox.resolve(existingRel), absLink);
  return absLink;
}

async function createAnthropicSandbox(t, name, handlerOrScript, { defaultResponse = { text: 'done' }, extraEnv = {} } = {}) {
  const addCleanup = registerCleanup(t);
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name });
  addCleanup(() => sandbox.cleanup());

  const server = await startMockAnthropicServer(handlerOrScript, { defaultResponse });
  addCleanup(() => server.close());

  sandbox.env.ANTHROPIC_BASE_URL = server.baseUrl;
  sandbox.env.ANTHROPIC_API_KEY = 'sk-ant-test-e2e-key';
  for (const [k, v] of Object.entries(extraEnv)) {
    if (v === undefined || v === null) delete sandbox.env[k];
    else sandbox.env[k] = String(v);
  }

  return { recodeBin, sandbox, server, addCleanup };
}

describe('F6: Parallel ReadOnly Tool Execution Boundaries', () => {
  test('F6.1: batch exceeding limits.max_parallel_tools stays bounded without deadlock and preserves order', async (t) => {
    const toolCalls = [];
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f6-t2-1', [
      { toolCalls },
      { text: 'bounded-12-ok' },
    ]);

    writeSettings(sandbox, {
      user: { limits: { max_parallel_tools: 4 } },
      project: { limits: { max_parallel_tools: 4 } },
    });

    for (let d = 0; d < 12; d += 1) {
      for (let f = 0; f < 12; f += 1) {
        const marker = f === d ? `NEEDLE_F6T2_${d}` : `filler_${d}_${f}`;
        sandbox.writeFile(`corpus/dir_${d}/file_${f}.txt`, `${marker} payload\n`.repeat(4));
      }
      toolCalls.push({
        id: `tc_item_${d}`,
        name: 'search_code',
        input: { pattern: `NEEDLE_F6T2_${d}`, path: 'corpus' },
      });
    }

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Run 12 search_code calls bounded to max_parallel_tools=4');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const started = client.events.filter(
      (e) => e.data.type === 'system' && e.data.subtype === 'tool_started',
    );
    const results = extractToolResultEntries(client.events);
    assert.equal(started.length, 12);
    assert.equal(results.length, 12);
    for (const r of results) {
      assert.equal(r.block.is_error, false);
    }

    let inFlight = 0;
    let maxInFlight = 0;
    for (const entry of client.events) {
      const d = entry.data;
      if (d.type === 'system' && d.subtype === 'tool_started') {
        inFlight += 1;
        if (inFlight > maxInFlight) maxInFlight = inFlight;
      } else if (d.type === 'user' && Array.isArray(d.message?.content)) {
        for (const b of d.message.content) {
          if (b?.type === 'tool_result') inFlight -= 1;
        }
      }
    }
    assert.equal(inFlight, 0);
    assert.ok(maxInFlight >= 2, `Expected concurrent ReadOnly execution (maxInFlight >= 2), got ${maxInFlight}`);

    assert.equal(server.requests.length, 2);
    const reqToolResults = extractToolResultsFromRequest(server.requests[1]);
    assert.deepEqual(
      reqToolResults.map((b) => b.tool_use_id),
      toolCalls.map((c) => c.id),
    );
    reqToolResults.forEach((block, idx) => {
      assert.notEqual(block.is_error, true);
      const serialized = JSON.stringify(block.content);
      assert.ok(serialized.length > 0, `Expected non-empty result for tool_use_id=${block.tool_use_id}`);
      assert.match(serialized, new RegExp(`NEEDLE_F6T2_${idx}`));
    });
  });

  test('F6.2: failing ReadOnly call alongside succeeding siblings isolates error without aborting batch', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f6-t2-2', [
      {
        toolCalls: [
          { id: 'tc_ok1', name: 'read_file', input: { path: 'ok1.txt' } },
          { id: 'tc_missing', name: 'read_file', input: { path: 'missing.txt' } },
          { id: 'tc_ok2', name: 'read_file', input: { path: 'ok2.txt' } },
        ],
      },
      { text: 'siblings-survived' },
    ]);

    sandbox.writeFile('ok1.txt', 'OK_ONE\n');
    sandbox.writeFile('ok2.txt', 'OK_TWO\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read two good and one missing file');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 3);
    const byId = new Map(results.map((r) => [r.block.tool_use_id, r.block]));
    assert.equal(byId.get('tc_ok1').is_error, false);
    assert.match(String(byId.get('tc_ok1').content), /OK_ONE/);
    assert.equal(byId.get('tc_missing').is_error, true);
    assert.equal(byId.get('tc_ok2').is_error, false);
    assert.match(String(byId.get('tc_ok2').content), /OK_TWO/);

    assert.equal(server.requests.length, 2);
    assert.deepEqual(
      extractToolResultsFromRequest(server.requests[1]).map((b) => b.tool_use_id),
      ['tc_ok1', 'tc_missing', 'tc_ok2'],
    );
  });

  // edit_file is gone since Dec 1 (8d0be90): `patch` with dry_run=false and execute_command are the
  // NonIdempotentEffect tools now, and the patch needs a read and a preview before it.
  test('F6.3: NonIdempotentEffect tools never overlap concurrently', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f6-t2-3', [
      readStep('tc_seq', ['seq.txt']),
      previewStep('tc_seq', [{ path: 'seq.txt', old_text: 'step0', new_text: 'step1' }]),
      (reqCtx) => ({
        toolCalls: [
          ...applyStep('tc_seq')(reqCtx).toolCalls,
          {
            id: 'tc_cmd_step2',
            name: 'execute_command',
            input: { command: `test "$(cat seq.txt)" = step1 && printf 'step2\\n' > seq.txt` },
          },
          { id: 'tc_cmd_cat', name: 'execute_command', input: { command: 'cat seq.txt' } },
        ],
      }),
      { text: 'sequential-mutating-ok' },
    ]);

    sandbox.writeFile('seq.txt', 'step0\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Run sequential mutating tools');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const batch = ['tc_seq_apply', 'tc_cmd_step2', 'tc_cmd_cat'];
    const started = batch.map((id) =>
      client.events.find(
        (e) => e.data.type === 'system' && e.data.subtype === 'tool_started' && e.data.tool_use_id === id,
      ),
    );
    const resultsById = new Map(extractToolResultEntries(client.events).map((r) => [r.block.tool_use_id, r]));
    const results = batch.map((id) => resultsById.get(id));
    for (let i = 0; i < batch.length; i += 1) {
      assert.ok(started[i], `Expected tool_started for ${batch[i]}`);
      assert.ok(results[i], `Expected tool_result for ${batch[i]}`);
      assert.equal(started[i].data.effect, 'non_idempotent_effect');
      assert.equal(results[i].block.is_error, false, JSON.stringify(results[i].block.content));
    }

    for (let i = 0; i < batch.length - 1; i += 1) {
      assert.ok(
        results[i].entry.index < started[i + 1].index,
        `Expected tool ${i} result before tool ${i + 1} started`,
      );
    }
    assert.equal(sandbox.readFile('seq.txt'), 'step2\n');
    assert.match(String(results[2].block.content), /step2/);
  });

  // Runs under the real default gate (ask): this test is about the questions. Since Dec 1 a write
  // to an existing file needs a read_file of it first, so the model reads both files first.
  test('F6.4: ask gate approval prompts for multiple tools in one turn do not collide', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f6-t2-4', [
      readStep('tc_ask', ['a.txt', 'b.txt']),
      {
        toolCalls: [
          { id: 'tc_w1', name: 'write_file', input: { path: 'a.txt', content: 'A_NEW\n' } },
          { id: 'tc_w2', name: 'write_file', input: { path: 'b.txt', content: 'B_NEW\n' } },
        ],
      },
      { text: 'both-approved' },
    ]);

    sandbox.writeFile('a.txt', 'A_OLD\n');
    sandbox.writeFile('b.txt', 'B_OLD\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--gate', 'ask', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, realDefaults: true },
    );
    addCleanup(() => client.close());

    client.sendUser('Write both files with ask gate');
    await client.waitForInit(10_000);

    const ask1 = await client.waitForSubtype('ask', 10_000);
    assert.equal(sandbox.readFile('a.txt'), 'A_OLD\n', 'Nothing is written before the answer');
    client.sendAnswer(ask1.data.id, { value: 'Allow once' });
    const closed1 = await client.waitForEvent(
      (e) => e.type === 'system' && e.subtype === 'ask_closed' && e.id === ask1.data.id,
      { timeoutMs: 10_000, fromIndex: ask1.index + 1 },
    );

    const ask2 = await client.waitForSubtype('ask', { timeoutMs: 10_000, fromIndex: closed1.index + 1 });
    assert.notEqual(ask2.data.id, ask1.data.id);
    client.sendAnswer(ask2.data.id, { value: 'Allow once' });
    await client.waitForEvent(
      (e) => e.type === 'system' && e.subtype === 'ask_closed' && e.id === ask2.data.id,
      { timeoutMs: 10_000, fromIndex: ask2.index + 1 },
    );

    await client.waitForIdle(10_000);
    client.sendShutdown();
    const result = await client.waitForResult(10_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);
    assert.equal(client.parseErrors.length, 0);
    assert.match(client.stderr(), /permission mode: ask \(flag\)/);
    assert.equal(sandbox.readFile('a.txt'), 'A_NEW\n');
    assert.equal(sandbox.readFile('b.txt'), 'B_NEW\n');
  });

  test('F6.5: mid-batch cut cancels pending parallel reads cleanly without hanging or corrupting stream', async (t) => {
    const gate = createChunkGate({ initiallyOpen: 0 });
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f6-t2-5', [
      {
        toolCalls: [
          { id: 'tc_s1', name: 'search_code', input: { pattern: 'NEEDLE', path: 'big' } },
          { id: 'tc_s2', name: 'search_code', input: { pattern: 'OTHER', path: 'big' } },
          { id: 'tc_s3', name: 'search_code', input: { pattern: 'THIRD', path: 'big' } },
          { id: 'tc_s4', name: 'find_files', input: { glob: '**/*.txt', path: 'big' } },
        ],
      },
      { text: 'should-be-cancelled', gate },
    ]);
    addCleanup(() => gate.releaseAll());

    for (let d = 0; d < 10; d += 1) {
      for (let f = 0; f < 10; f += 1) {
        sandbox.writeFile(`big/d${d}/f${f}.txt`, `line ${d}-${f}\n`.repeat(50));
      }
    }

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Run cancellable batch');
    await client.waitForInit(10_000);
    await client.waitForSubtype('tool_started', 10_000);
    client.sendCut();

    const result = await client.waitForResult(10_000);
    assert.equal(result.data.subtype, 'error_cancelled');
    assert.equal(client.parseErrors.length, 0);
    const exit = await client.waitForExit(10_000);
    assert.notEqual(exit.code, 0);
  });
});

describe('F7: delete_file and move_file Security and Edge Cases', () => {
  // F7.1 and F7.2 run under the real default gate (ask): escapes and protected paths are refused
  // without a question.
  test('F7.1: symlink escape and out-of-workspace path rejected for delete_file and move_file', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f7-t2-1', [
      (reqCtx) => ({
        toolCalls: [
          { id: 'tc_del_sym', name: 'delete_file', input: buildDeleteFileArgs(reqCtx, 'link_del.txt') },
          {
            id: 'tc_mv_sym',
            name: 'move_file',
            input: buildMoveFileArgs(reqCtx, 'link_mov.txt', 'stolen.txt'),
          },
          { id: 'tc_del_out', name: 'delete_file', input: buildDeleteFileArgs(reqCtx, '../outside.txt') },
        ],
      }),
      { text: 'rejected-symlinks' },
    ]);

    const outsidePath = path.join(sandbox.root, 'outside.txt');
    fs.writeFileSync(outsidePath, 'KEEP_OUTSIDE_71\n', 'utf8');
    makeSymlink(sandbox, 'link_del.txt', outsidePath);
    makeSymlink(sandbox, 'link_mov.txt', outsidePath);

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, realDefaults: true },
    );
    addCleanup(() => client.close());

    client.sendUser('Attempt symlink and outside delete/move');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 3);
    for (const r of results) {
      assert.equal(r.block.is_error, true);
    }
    assert.equal(fs.readFileSync(outsidePath, 'utf8'), 'KEEP_OUTSIDE_71\n');
    assert.equal(sandbox.exists('stolen.txt'), false);
  });

  test('F7.2: guarded secret files (.env, .git/config, id_rsa) blocked for delete_file and move_file', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f7-t2-2', [
      (reqCtx) => ({
        toolCalls: [
          { id: 'tc_del_env', name: 'delete_file', input: buildDeleteFileArgs(reqCtx, '.env') },
          { id: 'tc_del_key', name: 'delete_file', input: buildDeleteFileArgs(reqCtx, 'id_rsa') },
          {
            id: 'tc_mv_git',
            name: 'move_file',
            input: buildMoveFileArgs(reqCtx, '.git/config', 'exposed_git_config.txt'),
          },
        ],
      }),
      { text: 'guarded-blocked' },
    ]);

    sandbox.writeFile('.env', 'SECRET=guard_me\n');
    sandbox.writeFile('.git/config', '[core]\n\trepositoryformatversion = 0\n');
    sandbox.writeFile('id_rsa', 'PRIVATE_KEY_PLACEHOLDER\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, realDefaults: true },
    );
    addCleanup(() => client.close());

    client.sendUser('Attempt guarded file operations');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 3);
    for (const r of results) {
      assert.equal(r.block.is_error, true);
    }
    assert.equal(sandbox.readFile('.env'), 'SECRET=guard_me\n');
    assert.equal(sandbox.exists('.git/config'), true);
    assert.equal(sandbox.exists('id_rsa'), true);
    assert.equal(sandbox.exists('exposed_git_config.txt'), false);
  });

  test('F7.3: missing source file returns is_error true without panic for delete_file and move_file', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f7-t2-3', [
      (reqCtx) => ({
        toolCalls: [
          { id: 'tc_del_miss', name: 'delete_file', input: buildDeleteFileArgs(reqCtx, 'missing_a.txt') },
          {
            id: 'tc_mv_miss',
            name: 'move_file',
            input: buildMoveFileArgs(reqCtx, 'missing_b.txt', 'dest.txt'),
          },
        ],
      }),
      { text: 'missing-handled' },
    ]);

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Delete and move missing files');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 2);
    assert.equal(results[0].block.is_error, true);
    assert.equal(results[1].block.is_error, true);
    assert.equal(sandbox.exists('dest.txt'), false);
  });

  test('F7.4: move_file onto existing directory, protected target, or hard-linked file rejected safely', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f7-t2-4', [
      (reqCtx) => ({
        toolCalls: [
          {
            id: 'tc_mv_dir',
            name: 'move_file',
            input: buildMoveFileArgs(reqCtx, 'src.txt', 'existing_dir'),
          },
          {
            id: 'tc_mv_env',
            name: 'move_file',
            input: buildMoveFileArgs(reqCtx, 'src.txt', '.env'),
          },
          {
            id: 'tc_mv_hard',
            name: 'move_file',
            input: buildMoveFileArgs(reqCtx, 'hard_a.txt', 'hard_moved.txt'),
          },
        ],
      }),
      { text: 'targets-protected' },
    ]);

    sandbox.writeFile('src.txt', 'SOURCE_74\n');
    sandbox.writeFile('existing_dir/keep.txt', 'KEEP_74\n');
    sandbox.writeFile('.env', 'PROTECTED_ENV=1\n');
    sandbox.writeFile('hard_a.txt', 'HARD_74\n');
    makeHardlink(sandbox, 'hard_b.txt', 'hard_a.txt');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Test unsafe move targets and hardlinks');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 3);
    for (const r of results) {
      assert.equal(r.block.is_error, true);
    }
    assert.equal(sandbox.readFile('.env'), 'PROTECTED_ENV=1\n');
    assert.equal(sandbox.readFile('existing_dir/keep.txt'), 'KEEP_74\n');
    assert.equal(sandbox.readFile('hard_b.txt'), 'HARD_74\n');
    assert.equal(sandbox.exists('hard_moved.txt'), false);
  });

  test('F7.5: directory deletion and path traversal rejected cleanly', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f7-t2-5', [
      (reqCtx) => ({
        toolCalls: [
          { id: 'tc_del_dir', name: 'delete_file', input: buildDeleteFileArgs(reqCtx, 'subdir') },
          { id: 'tc_del_trav', name: 'delete_file', input: buildDeleteFileArgs(reqCtx, 'subdir/../../outside.txt') },
          {
            id: 'tc_mv_trav',
            name: 'move_file',
            input: buildMoveFileArgs(reqCtx, 'subdir/../../outside.txt', 'escape.txt'),
          },
        ],
      }),
      { text: 'dir-and-traversal-blocked' },
    ]);

    const outsidePath = path.join(sandbox.root, 'outside.txt');
    fs.writeFileSync(outsidePath, 'OUTSIDE_75\n', 'utf8');
    sandbox.writeFile('subdir/inside.txt', 'INSIDE_75\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Attempt dir delete and traversal');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 3);
    for (const r of results) {
      assert.equal(r.block.is_error, true);
    }
    assert.equal(sandbox.readFile('subdir/inside.txt'), 'INSIDE_75\n');
    assert.equal(fs.readFileSync(outsidePath, 'utf8'), 'OUTSIDE_75\n');
    assert.equal(sandbox.exists('escape.txt'), false);
  });
});

describe('F8: Image Reading Boundaries in read_file', () => {
  test('F8.1: non-image binary (ELF and NUL bytes) rejected with is_error true', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f8-t2-1', [
      { toolCalls: [{ id: 'tc_elf', name: 'read_file', input: { path: 'binary.bin' } }] },
      { text: 'binary-rejected' },
    ]);

    sandbox.writeFile('binary.bin', makeNonImageBinary());

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read non-image binary');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 1);
    assert.equal(results[0].block.is_error, true);
    assert.equal(extractImageBlocksFromRequest(server.requests[1]).length, 0);
  });

  test('F8.2: corrupted or truncated image header and mismatched .png bytes rejected with error', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f8-t2-2', [
      {
        toolCalls: [
          { id: 'tc_trunc', name: 'read_file', input: { path: 'trunc.png' } },
          { id: 'tc_garbage', name: 'read_file', input: { path: 'fake.png' } },
          { id: 'tc_jpg_trunc', name: 'read_file', input: { path: 'trunc.jpg' } },
        ],
      },
      { text: 'corrupt-images-rejected' },
    ]);

    sandbox.writeFile('trunc.png', makeCorruptedImage('png-truncated'));
    sandbox.writeFile('fake.png', makeCorruptedImage('png-garbage'));
    sandbox.writeFile('trunc.jpg', makeCorruptedImage('jpeg-truncated'));

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read corrupted images');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 3);
    for (const r of results) {
      assert.equal(r.block.is_error, true);
    }
    assert.equal(extractImageBlocksFromRequest(server.requests[1]).length, 0);
  });

  test('F8.3: oversized image exceeding byte limit (> 8 MiB) rejected cleanly without crash', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f8-t2-3', [
      { toolCalls: [{ id: 'tc_huge_png', name: 'read_file', input: { path: 'huge.png' } }] },
      { text: 'oversized-rejected' },
    ]);

    const header = makeMinimalPng().subarray(0, 8);
    const oversized = Buffer.concat([header, Buffer.alloc(8 * 1024 * 1024 + 1024, 0x41)]);
    sandbox.writeFile('huge.png', oversized);

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read oversized PNG');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 1);
    assert.equal(results[0].block.is_error, true);
    assert.equal(extractImageBlocksFromRequest(server.requests[1]).length, 0);
  });

  test('F8.4: symlinked image pointing outside workspace and hard-linked image rejected cleanly', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f8-t2-4', [
      {
        toolCalls: [
          { id: 'tc_sym_img', name: 'read_file', input: { path: 'link.png' } },
          { id: 'tc_hard_img', name: 'read_file', input: { path: 'hard.png' } },
        ],
      },
      { text: 'link-images-rejected' },
    ]);

    const outsidePng = path.join(sandbox.root, 'outside.png');
    fs.writeFileSync(outsidePng, makeMinimalPng([9, 8, 7, 255]));
    makeSymlink(sandbox, 'link.png', outsidePng);

    sandbox.writeFile('orig.png', makeMinimalPng([1, 2, 3, 255]));
    makeHardlink(sandbox, 'hard.png', 'orig.png');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read symlinked and hardlinked PNG');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 2);
    assert.equal(results[0].block.is_error, true);
    assert.equal(results[1].block.is_error, true);
    assert.equal(extractImageBlocksFromRequest(server.requests[1]).length, 0);
  });

  test('F8.5: missing image file returns clean is_error true', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f8-t2-5', [
      { toolCalls: [{ id: 'tc_miss_img', name: 'read_file', input: { path: 'missing.png' } }] },
      { text: 'missing-image-ok' },
    ]);

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read missing.png');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 1);
    assert.equal(results[0].block.is_error, true);
  });
});

// One `patch` tool replaced patch_files and preview_patch on Dec 1 (8d0be90). It must read each
// existing file first, preview with dry_run=true, then apply with the review ID. Path, secret and
// size checks run at the preview, so a refused patch never gets a review ID.
const PATCH_MAX_FILE_BYTES = 8 * 1024 * 1024;

describe('F9: Atomic patch Boundaries and Rollback', () => {
  async function runPatchTurn(recodeBin, sandbox, addCleanup, prompt) {
    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());
    client.sendUser(prompt);
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    await client.waitForExit(10_000);
    const results = new Map(extractToolResultEntries(client.events).map((r) => [r.block.tool_use_id, r]));
    return { result, results, shown: JSON.stringify(client.events) };
  }

  function resultOf(results, id) {
    const r = results.get(id);
    assert.ok(r, `Expected a result for ${id}; got ${Array.from(results.keys()).join(', ')}`);
    return { isError: r.block.is_error, text: String(r.block.content), tool: r.tool };
  }

  test('F9.1: cross-file rollback atomicity restores earlier edits when later edit fails', async (t) => {
    if (process.getuid?.() === 0) {
      t.skip('root ignores directory permissions, so the later write cannot be made to fail');
      return;
    }
    const goodEdits = [
      { path: 'first.txt', old_text: 'ORIGINAL_FIRST', new_text: 'MODIFIED_FIRST' },
      { path: 'locked/new.txt', op: 'create', content: 'should-not-persist\n' },
    ];
    let lockedDir = '';
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f9-t2-1', [
      readStep('tc_rb', ['first.txt', 'second.txt']),
      {
        toolCalls: [
          { id: 'tc_rb_preview', name: 'patch', input: { dry_run: true, edits: goodEdits } },
          {
            id: 'tc_bad_preview',
            name: 'patch',
            input: {
              dry_run: true,
              edits: [
                { path: 'first.txt', old_text: 'ORIGINAL_FIRST', new_text: 'MODIFIED_FIRST' },
                { path: 'second.txt', old_text: 'NONEXISTENT_TEXT', new_text: 'MODIFIED_SECOND' },
              ],
            },
          },
        ],
      },
      (reqCtx) => {
        // The preview passed; now the second write (the new file in locked/) will fail.
        fs.chmodSync(lockedDir, 0o555);
        return applyStep('tc_rb')(reqCtx);
      },
      { text: 'rolled-back-cleanly' },
    ]);

    sandbox.writeFile('first.txt', 'ORIGINAL_FIRST\n');
    sandbox.writeFile('second.txt', 'ACTUAL_SECOND\n');
    lockedDir = path.dirname(sandbox.writeFile('locked/keep.txt', 'keep\n'));
    addCleanup(() => fs.chmodSync(lockedDir, 0o755));

    const { result, results } = await runPatchTurn(recodeBin, sandbox, addCleanup, 'Run failing multi-file patches');
    assert.equal(result.data.subtype, 'success');

    const bad = resultOf(results, 'tc_bad_preview');
    assert.equal(bad.isError, true, 'A patch whose later edit does not match is refused whole');
    assert.equal(resultOf(results, 'tc_rb_preview').isError, false);
    const applied = resultOf(results, 'tc_rb_apply');
    assert.equal(applied.isError, true);
    assert.match(applied.text, /rolled back/);
    assert.equal(sandbox.readFile('first.txt'), 'ORIGINAL_FIRST\n');
    assert.equal(sandbox.readFile('second.txt'), 'ACTUAL_SECOND\n');
    assert.equal(sandbox.exists('locked/new.txt'), false);
  });

  // Two updates to one file under different spellings are merged (patch_files.rs
  // duplicate_normalized_paths_coalesce_updates_and_reject_conflicts); an update and a delete
  // of the same file conflict and are refused.
  test('F9.2: conflicting duplicate normalized paths, traversal, and symlink targets rejected without mutating disk', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f9-t2-2', [
      readStep('tc_paths', ['dup.txt', 'ok.txt']),
      {
        toolCalls: [
          {
            id: 'tc_dup',
            name: 'patch',
            input: {
              dry_run: true,
              edits: [
                { path: 'dup.txt', old_text: 'A', new_text: 'X' },
                { path: './dup.txt', op: 'delete' },
              ],
            },
          },
          {
            id: 'tc_trav',
            name: 'patch',
            input: {
              dry_run: true,
              edits: [
                { path: 'ok.txt', old_text: 'OK_SAFE', new_text: 'OK_MUTATED' },
                { path: '../outside.txt', old_text: 'OUTSIDE', new_text: 'PWNED' },
              ],
            },
          },
          {
            id: 'tc_sym',
            name: 'patch',
            input: {
              dry_run: true,
              edits: [
                { path: 'ok.txt', old_text: 'OK_SAFE', new_text: 'OK_MUTATED' },
                { path: 'sym.txt', old_text: 'OUTSIDE', new_text: 'PWNED' },
              ],
            },
          },
        ],
      },
      { text: 'invalid-paths-rejected' },
    ]);

    const outsidePath = path.join(sandbox.root, 'outside.txt');
    fs.writeFileSync(outsidePath, 'OUTSIDE\n', 'utf8');
    sandbox.writeFile('dup.txt', 'A B\n');
    sandbox.writeFile('ok.txt', 'OK_SAFE\n');
    makeSymlink(sandbox, 'sym.txt', outsidePath);

    const { result, results } = await runPatchTurn(recodeBin, sandbox, addCleanup, 'Test invalid patch targets');
    assert.equal(result.data.subtype, 'success');

    for (const id of ['tc_paths_read0', 'tc_paths_read1']) {
      assert.equal(resultOf(results, id).isError, false);
    }
    for (const id of ['tc_dup', 'tc_trav', 'tc_sym']) {
      const r = resultOf(results, id);
      assert.equal(r.isError, true, `${id} must be refused: ${r.text}`);
      assert.doesNotMatch(r.text, /Review ID/, `${id} must not get a review ID`);
      assert.doesNotMatch(r.text, /with read_file before editing/, `${id} must be refused for its path`);
    }
    assert.equal(sandbox.readFile('dup.txt'), 'A B\n');
    assert.equal(sandbox.readFile('ok.txt'), 'OK_SAFE\n');
    assert.equal(fs.readFileSync(outsidePath, 'utf8'), 'OUTSIDE\n');
  });

  test('F9.3: secrets in created or updated patch content rejected without partial write', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f9-t2-3', [
      readStep('tc_sec', ['clean.txt', 'holder.txt']),
      previewStep('tc_sec_upd', [
        { path: 'clean.txt', old_text: 'CLEAN_V1', new_text: 'CLEAN_V2' },
        { path: 'holder.txt', old_text: '_PLACEHOLDER', new_text: 'IOSFODNN7EXAMPLE' },
      ]),
      { text: 'assembled-secret-rejected' },
      readStep('tc_sec2', ['clean.txt']),
      previewStep('tc_sec_create', [
        { path: 'clean.txt', old_text: 'CLEAN_V1', new_text: 'CLEAN_V2' },
        { path: 'leaked.txt', op: 'create', content: `TOKEN=${SYNTHETIC_SECRETS.githubToken}\n` },
      ]),
      { text: 'create-secret-rejected' },
    ]);

    sandbox.writeFile('clean.txt', 'CLEAN_V1\n');
    sandbox.writeFile('holder.txt', 'AKIA_PLACEHOLDER\n');

    const first = await runPatchTurn(recodeBin, sandbox, addCleanup, 'Attempt patching assembled secret value');
    assert.equal(first.result.data.subtype, 'success');
    const upd = resultOf(first.results, 'tc_sec_upd_preview');
    assert.equal(upd.isError, true, 'A patch that assembles a credential is refused');
    assert.doesNotMatch(upd.text, /Review ID/);
    assert.equal(sandbox.readFile('clean.txt'), 'CLEAN_V1\n');
    assert.equal(sandbox.readFile('holder.txt'), 'AKIA_PLACEHOLDER\n');

    const second = await runPatchTurn(recodeBin, sandbox, addCleanup, 'Attempt creating file with raw credential');
    // The reply with the credential is never run, so it has no result. The model is asked again.
    assert.equal(second.result.data.subtype, 'success');
    assert.equal(second.result.data.result, 'create-secret-rejected');
    assert.equal(second.results.has('tc_sec_create_preview'), false, 'A patch that writes a credential is not run');
    assert.equal(second.shown.includes(SYNTHETIC_SECRETS.githubToken), false);
    assert.match(second.shown, /not saved or run/);
    assert.equal(sandbox.readFile('clean.txt'), 'CLEAN_V1\n');
    assert.equal(sandbox.exists('leaked.txt'), false);
  });

  // PATCH_MAX_FILE_BYTES is 8 MiB now (it was 256 KiB). The file starts just under it and the
  // edit pushes it over. A patch input over PATCH_MAX_INPUT_BYTES (1 MiB) cannot be tested here:
  // its assistant line passes the 1 MiB stream-json line limit first, and the stream then ends
  // with no result line (issue #95).
  test('F9.4: exceeding PATCH_MAX_EDITS (9 > 8) or PATCH_MAX_FILE_BYTES (8 MiB) rejected atomically', async (t) => {
    const nineEdits = [];
    const readPaths = [];
    for (let i = 1; i <= 9; i += 1) {
      nineEdits.push({ path: `f${i}.txt`, old_text: `init_${i}`, new_text: `changed_${i}` });
      readPaths.push(`f${i}.txt`);
    }
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f9-t2-4', [
      readStep('tc_lim', [...readPaths, 'big.txt']),
      {
        toolCalls: [
          { id: 'tc_too_many', name: 'patch', input: { dry_run: true, edits: nineEdits } },
          {
            id: 'tc_too_big',
            name: 'patch',
            input: {
              dry_run: true,
              edits: [
                { path: 'f1.txt', old_text: 'init_1', new_text: 'changed_1' },
                { path: 'big.txt', old_text: 'SMALL', new_text: 'Z'.repeat(4096) },
              ],
            },
          },
        ],
      },
      { text: 'limits-enforced' },
    ]);

    for (let i = 1; i <= 9; i += 1) {
      sandbox.writeFile(`f${i}.txt`, `init_${i}\n`);
    }
    const bigLine = `${'y'.repeat(1023)}\n`;
    const bigContent = `SMALL\n${bigLine.repeat(Math.floor((PATCH_MAX_FILE_BYTES - 100) / bigLine.length))}`;
    sandbox.writeFile('big.txt', bigContent);

    const { result, results } = await runPatchTurn(recodeBin, sandbox, addCleanup, 'Exceed patch limits');
    assert.equal(result.data.subtype, 'success');

    const tooMany = resultOf(results, 'tc_too_many');
    assert.equal(tooMany.isError, true, tooMany.text);
    assert.match(tooMany.text, /between 1 and 8 edits/);
    const tooBig = resultOf(results, 'tc_too_big');
    assert.equal(tooBig.isError, true, tooBig.text);
    assert.match(tooBig.text, /exceeds 8388608 bytes/);
    for (let i = 1; i <= 9; i += 1) {
      assert.equal(sandbox.readFile(`f${i}.txt`), `init_${i}\n`);
    }
    assert.equal(sandbox.readFile('big.txt'), bigContent);
  });

  test('F9.5: stale review_id after external file modification rejected without partial write', async (t) => {
    const edits = [
      { path: 'a.txt', old_text: 'alpha', new_text: 'alpha_new' },
      { path: 'b.txt', old_text: 'beta', new_text: 'beta_new' },
    ];
    let targetFile = '';
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f9-t2-5', [
      readStep('tc_stale', ['a.txt', 'b.txt']),
      previewStep('tc_stale', edits),
      (reqCtx) => {
        fs.writeFileSync(targetFile, 'beta_external_edit\n', 'utf8');
        return applyStep('tc_stale', { edits })(reqCtx);
      },
      { text: 'stale-review-rejected' },
    ]);

    sandbox.writeFile('a.txt', 'alpha\n');
    targetFile = sandbox.writeFile('b.txt', 'beta\n');

    const { result, results } = await runPatchTurn(
      recodeBin,
      sandbox,
      addCleanup,
      'Preview then modify externally before patch',
    );
    assert.equal(result.data.subtype, 'success');

    assert.equal(resultOf(results, 'tc_stale_preview').isError, false);
    assert.equal(resultOf(results, 'tc_stale_apply').isError, true);
    assert.equal(sandbox.readFile('a.txt'), 'alpha\n');
    assert.equal(sandbox.readFile('b.txt'), 'beta_external_edit\n');
  });
});

// Since Dec 2 (4e20339) automatic compaction is deterministic by default: a chapter card built
// from the history, with no model request. `bounce.mode: "llm"` still asks the model (F10.5).
describe('F10: Automatic Context Compaction Boundaries', () => {
  test('F10.1: --no-save performs in-memory auto-compaction without creating recode.db', async (t) => {
    let turnCount = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f10-t2-1',
      () => {
        turnCount += 1;
        if (turnCount === 1) {
          return {
            text: 'OLD_MEM_REPLY_101',
            usage: { input_tokens: 650_000, output_tokens: 20 },
            finalUsage: { output_tokens: 20 },
          };
        }
        return { text: 'NEW_MEM_REPLY_101', usage: { input_tokens: 100, output_tokens: 10 } };
      },
    );

    writeSettings(sandbox, {
      user: { bounce: { enabled: true, threshold_percent: 50 } },
    });

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('OLD_MEM_PROMPT_101');
    await client.waitForInit(10_000);
    const bounce = await client.waitForSubtype('bounce', 15_000);
    assert.equal(bounce.data.subtype, 'bounce');
    await client.waitForIdle(10_000);

    client.sendUser('FOLLOWUP_MEM_101');
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(fs.existsSync(sandbox.dbPath()), false);
    assert.equal(server.requests.length, 2, 'Compaction asks no model');
    const lastMessages = JSON.stringify(server.requests[1].body.messages);
    assert.match(lastMessages, /\[Recodeing compacted context\]/);
    assert.match(lastMessages, /OLD_MEM_REPLY_101/);
    assert.match(lastMessages, /FOLLOWUP_MEM_101/);
  });

  test('F10.2: bounce.enabled = false suppresses auto-compaction even at high token usage', async (t) => {
    let turnCount = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f10-t2-2',
      () => {
        turnCount += 1;
        if (turnCount === 1) {
          return {
            text: 'HIGH_USAGE_NO_BOUNCE_102',
            usage: { input_tokens: 950_000, output_tokens: 20 },
            finalUsage: { output_tokens: 20 },
          };
        }
        return { text: 'TURN2_NO_BOUNCE_102', usage: { input_tokens: 960_000, output_tokens: 20 } };
      },
    );

    writeSettings(sandbox, {
      user: { bounce: { enabled: false, threshold_percent: 50 } },
      project: { bounce: { enabled: false, threshold_percent: 50 } },
    });

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('RAW_TURN1_102');
    await client.waitForInit(10_000);
    await client.waitForIdle(10_000);

    client.sendUser('RAW_TURN2_102');
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(
      client.events.some((e) => e.data.type === 'system' && e.data.subtype === 'bounce'),
      false,
    );
    assert.equal(server.requests.length, 2);
    assert.match(JSON.stringify(server.requests[1].body.messages), /RAW_TURN1_102/);
  });

  test('F10.3: below-threshold context does not compact prematurely', async (t) => {
    let turnCount = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f10-t2-3',
      () => {
        turnCount += 1;
        return {
          text: `LOW_USAGE_REPLY_${turnCount}`,
          usage: { input_tokens: 100_000, output_tokens: 20 },
          finalUsage: { output_tokens: 20 },
        };
      },
    );

    writeSettings(sandbox, {
      user: { bounce: { enabled: true, threshold_percent: 80 } },
    });

    const client = spawnLineClient(
      recodeBin,
      ['--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('BELOW_THRESH_103');
    const init = await client.waitForInit(10_000);
    await client.waitForIdle(10_000);

    client.sendUser('NEXT_TURN_103');
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(
      client.events.some((e) => e.data.type === 'system' && e.data.subtype === 'bounce'),
      false,
    );
    assert.equal(server.requests.length, 2);
    const bounces = querySqlite(sandbox.dbPath(), 'SELECT * FROM bounces WHERE take_id = ?', [
      init.data.session_id,
    ]);
    assert.equal(bounces.length, 0);
  });

  test('F10.4: secret values in compacted conversation are redacted before summary persistence and next turn', async (t) => {
    let turnCount = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f10-t2-4',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return {
            text: `Summary leaked ${SYNTHETIC_SECRETS.githubToken} and ${SYNTHETIC_SECRETS.awsAccessKeyId}`,
            usage: { input_tokens: 200, output_tokens: 10 },
          };
        }
        turnCount += 1;
        if (turnCount === 1) {
          return {
            text: `Observed ${SYNTHETIC_SECRETS.githubToken}`,
            usage: { input_tokens: 650_000, output_tokens: 20 },
            finalUsage: { output_tokens: 20 },
          };
        }
        return { text: 'REDACTED_TURN2_OK', usage: { input_tokens: 100, output_tokens: 10 } };
      },
    );

    writeSettings(sandbox, {
      user: { bounce: { enabled: true, threshold_percent: 50 } },
    });

    const client = spawnLineClient(
      recodeBin,
      ['--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Run turn with secret output');
    const init = await client.waitForInit(10_000);
    const takeId = init.data.session_id;
    await client.waitForSubtype('bounce', 15_000);
    await client.waitForIdle(10_000);

    client.sendUser('Continue after redacting summary');
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const lastReqJson = JSON.stringify(server.requests[server.requests.length - 1].body);
    assert.equal(lastReqJson.includes(SYNTHETIC_SECRETS.githubToken), false);
    assert.equal(lastReqJson.includes(SYNTHETIC_SECRETS.awsAccessKeyId), false);
    assert.match(lastReqJson, /\[REDACTED:/);

    const rows = querySqlite(sandbox.dbPath(), 'SELECT body FROM messages WHERE take_id = ?', [takeId]);
    const dbDump = JSON.stringify(rows);
    assert.equal(dbDump.includes(SYNTHETIC_SECRETS.githubToken), false);
    assert.equal(dbDump.includes(SYNTHETIC_SECRETS.awsAccessKeyId), false);
  });

  // Only `bounce.mode: "llm"` sends the conversation to the provider to compact it, so this test
  // chooses that mode.
  test('F10.5: compaction provider HTTP 500 failure leaves active conversation and recode.db uncorrupted', async (t) => {
    let turnCount = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f10-t2-5',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return { status: 500, message: 'Compaction backend unavailable' };
        }
        turnCount += 1;
        if (turnCount === 1) {
          return {
            text: 'REPLY_BEFORE_500_105',
            usage: { input_tokens: 650_000, output_tokens: 20 },
            finalUsage: { output_tokens: 20 },
          };
        }
        return { text: 'STILL_ALIVE_AFTER_500_105', usage: { input_tokens: 100, output_tokens: 10 } };
      },
    );

    writeSettings(sandbox, {
      user: { bounce: { enabled: true, threshold_percent: 50, mode: 'llm' } },
    });

    const client = spawnLineClient(
      recodeBin,
      ['--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('KEEP_CONVO_SAFE_105');
    const init = await client.waitForInit(10_000);
    const takeId = init.data.session_id;
    await client.waitForIdle(10_000);

    client.sendUser('CONTINUE_AFTER_500_105');
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.ok(
      server.requests.some(isSummaryOrCompactionRequest),
      'Expected a compaction request to the provider (bounce.mode "llm")',
    );
    const lastReq = JSON.stringify(server.requests[server.requests.length - 1].body.messages);
    assert.match(lastReq, /KEEP_CONVO_SAFE_105/);
    const bounces = querySqlite(sandbox.dbPath(), 'SELECT * FROM bounces WHERE take_id = ?', [takeId]);
    assert.equal(bounces.length, 0);
  });
});

describe('F11: Thread /handoff Boundaries and Error Handling', () => {
  test('F11.1: /handoff on empty brand-new thread handled gracefully without crash or broken take', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f11-t2-1', [
      { text: 'ALIVE_AFTER_EMPTY_HANDOFF_111' },
    ]);

    const pty = await spawnPty(
      recodeBin,
      ['--no-tui', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 32, cols: 100 },
    );
    addCleanup(() => pty.close());

    const m0 = await pty.waitFor(/recode> /, { timeoutMs: 10_000 });
    pty.write('/handoff');
    pty.sendKeys('Enter');
    const echoed = await pty.waitFor(/\/handoff[^\n]*\r?\n/, { timeoutMs: 5_000, fromIndex: m0.index });
    const m1 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: echoed.index });
    const emptyStatus = m1.transcript.replace(/recode>\s*$/, '').trim();
    assert.match(
      emptyStatus,
      /nothing|empty|no messages|no conversation|no turns|cannot|can't|unable|error|failed|not enough|start a conversation|hand\s*off/i,
      `Expected status/error message after empty /handoff, got: ${JSON.stringify(emptyStatus)}`,
    );

    pty.write('Normal prompt after empty handoff');
    pty.sendKeys('Enter');
    const m2 = await pty.waitFor('ALIVE_AFTER_EMPTY_HANDOFF_111', { timeoutMs: 10_000, fromIndex: m1.index });
    await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m2.index });
    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);

    if (fs.existsSync(sandbox.dbPath())) {
      const splices = querySqlite(sandbox.dbPath(), "SELECT * FROM takes WHERE kind = 'splice'");
      assert.equal(splices.length, 0);
    }
  });

  test('F11.2: secrets in prior conversation are redacted in /handoff summary sent and persisted', async (t) => {
    let normalTurns = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f11-t2-2',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return {
            text: `Handoff summary with ${SYNTHETIC_SECRETS.githubToken} and ${SYNTHETIC_SECRETS.googleApiKey}`,
          };
        }
        normalTurns += 1;
        if (normalTurns === 1) {
          return { text: `Found token ${SYNTHETIC_SECRETS.githubToken}` };
        }
        return { text: 'CLEAN_HANDOFF_CONTINUATION_112' };
      },
    );

    const pty = await spawnPty(
      recodeBin,
      ['--no-tui', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 32, cols: 100 },
    );
    addCleanup(() => pty.close());

    const m0 = await pty.waitFor(/recode> /, { timeoutMs: 10_000 });
    pty.write('Inspect credentials');
    pty.sendKeys('Enter');
    const m1 = await pty.waitFor('Found token', { timeoutMs: 10_000, fromIndex: m0.index });
    const p1 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m1.index });

    pty.write('/handoff');
    pty.sendKeys('Enter');
    const echoed = await pty.waitFor(/\/handoff[^\n]*\r?\n/, { timeoutMs: 5_000, fromIndex: p1.index });
    const m2 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: echoed.index });
    const handoffStatus = m2.transcript.replace(/recode>\s*$/, '').trim();
    assert.ok(handoffStatus.length > 0, 'Expected status message after /handoff before next recode> prompt');

    pty.write('Proceed safely');
    pty.sendKeys('Enter');
    const m3 = await pty.waitFor('CLEAN_HANDOFF_CONTINUATION_112', { timeoutMs: 10_000, fromIndex: m2.index });
    await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m3.index });

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);

    const lastReq = JSON.stringify(server.requests[server.requests.length - 1].body);
    assert.equal(lastReq.includes(SYNTHETIC_SECRETS.githubToken), false);
    assert.equal(lastReq.includes(SYNTHETIC_SECRETS.googleApiKey), false);
    assert.match(lastReq, /\[REDACTED:/);

    const rows = querySqlite(sandbox.dbPath(), 'SELECT body FROM messages');
    const dbDump = JSON.stringify(rows);
    assert.equal(dbDump.includes(SYNTHETIC_SECRETS.githubToken), false);
    assert.equal(dbDump.includes(SYNTHETIC_SECRETS.googleApiKey), false);
  });

  test('F11.3: /handoff under --no-save works in-memory without writing recode.db', async (t) => {
    let normalTurns = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f11-t2-3',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return { text: 'IN_MEMORY_HANDOFF_SUMMARY_113' };
        }
        normalTurns += 1;
        if (normalTurns === 1) return { text: 'MEM_REPLY_1_113' };
        return { text: 'MEM_REPLY_2_113' };
      },
    );

    const pty = await spawnPty(
      recodeBin,
      ['--no-tui', '--no-save', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 32, cols: 100 },
    );
    addCleanup(() => pty.close());

    const m0 = await pty.waitFor(/recode> /, { timeoutMs: 10_000 });
    pty.write('First memory turn');
    pty.sendKeys('Enter');
    const m1 = await pty.waitFor('MEM_REPLY_1_113', { timeoutMs: 10_000, fromIndex: m0.index });
    const p1 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m1.index });

    pty.write('/handoff');
    pty.sendKeys('Enter');
    const echoed = await pty.waitFor(/\/handoff[^\n]*\r?\n/, { timeoutMs: 5_000, fromIndex: p1.index });
    const m2 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: echoed.index });
    const handoffStatus = m2.transcript.replace(/recode>\s*$/, '').trim();
    assert.ok(handoffStatus.length > 0, 'Expected status message after --no-save /handoff before next recode> prompt');

    pty.write('Second memory turn');
    pty.sendKeys('Enter');
    const m3 = await pty.waitFor('MEM_REPLY_2_113', { timeoutMs: 10_000, fromIndex: m2.index });
    await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m3.index });

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);
    assert.equal(fs.existsSync(sandbox.dbPath()), false);
    assert.match(JSON.stringify(server.requests[server.requests.length - 1].body.messages), /IN_MEMORY_HANDOFF_SUMMARY_113/);
  });

  test('F11.4: /handoff with provider HTTP 500 error leaves original thread intact without broken splice take', async (t) => {
    let normalTurns = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f11-t2-4',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return { status: 500, message: 'Handoff summary failed' };
        }
        normalTurns += 1;
        if (normalTurns === 1) return { text: 'ORIGINAL_REPLY_114' };
        return { text: 'STILL_ON_ORIGINAL_114' };
      },
    );

    const pty = await spawnPty(
      recodeBin,
      ['--no-tui', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 32, cols: 100 },
    );
    addCleanup(() => pty.close());

    const m0 = await pty.waitFor(/recode> /, { timeoutMs: 10_000 });
    pty.write('ORIGINAL_THREAD_MARKER_114');
    pty.sendKeys('Enter');
    const m1 = await pty.waitFor('ORIGINAL_REPLY_114', { timeoutMs: 10_000, fromIndex: m0.index });
    const p1 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m1.index });

    pty.write('/handoff');
    pty.sendKeys('Enter');
    const echoed = await pty.waitFor(/\/handoff[^\n]*\r?\n/, { timeoutMs: 5_000, fromIndex: p1.index });
    const m2 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: echoed.index });
    const errStatus = m2.transcript.replace(/recode>\s*$/, '').trim();
    assert.match(
      errStatus,
      /error|failed|500|unable|cannot|can't|unavailable|hand\s*off/i,
      `Expected error message after HTTP 500 /handoff, got: ${JSON.stringify(errStatus)}`,
    );

    pty.write('Continue on original thread');
    pty.sendKeys('Enter');
    const m3 = await pty.waitFor('STILL_ON_ORIGINAL_114', { timeoutMs: 10_000, fromIndex: m2.index });
    await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m3.index });

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);

    const lastReq = JSON.stringify(server.requests[server.requests.length - 1].body.messages);
    assert.match(lastReq, /ORIGINAL_THREAD_MARKER_114/);
    const splices = querySqlite(sandbox.dbPath(), "SELECT * FROM takes WHERE kind = 'splice'");
    assert.equal(splices.length, 0);
  });

  test('F11.5: long conversation /handoff caps summary size within <= 64 KiB bound', async (t) => {
    let normalTurns = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f11-t2-5',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return { text: 'S'.repeat(100 * 1024) };
        }
        normalTurns += 1;
        if (normalTurns === 1) return { text: `${'L'.repeat(32 * 1024)} END_LONG_115` };
        return { text: 'BOUNDED_HANDOFF_OK_115' };
      },
    );

    const pty = await spawnPty(
      recodeBin,
      ['--no-tui', '--no-save', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 32, cols: 100 },
    );
    addCleanup(() => pty.close());

    const m0 = await pty.waitFor(/recode> /, { timeoutMs: 10_000 });
    pty.write('Generate long context');
    pty.sendKeys('Enter');
    const m1 = await pty.waitFor('END_LONG_115', { timeoutMs: 10_000, fromIndex: m0.index });
    const p1 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m1.index });

    pty.write('/handoff');
    pty.sendKeys('Enter');
    const echoed = await pty.waitFor(/\/handoff[^\n]*\r?\n/, { timeoutMs: 5_000, fromIndex: p1.index });
    const m2 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: echoed.index });
    const handoffStatus = m2.transcript.replace(/recode>\s*$/, '').trim();
    assert.ok(handoffStatus.length > 0, 'Expected status message after /handoff before next recode> prompt');

    pty.write('Check bounded splice');
    pty.sendKeys('Enter');
    const m3 = await pty.waitFor('BOUNDED_HANDOFF_OK_115', { timeoutMs: 10_000, fromIndex: m2.index });
    await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m3.index });

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);

    const lastReqBytes = Buffer.byteLength(
      JSON.stringify(server.requests[server.requests.length - 1].body.messages),
      'utf8',
    );
    assert.ok(
      lastReqBytes < 72 * 1024,
      `Expected handoff summary to be capped <= 64 KiB (messages total=${lastReqBytes} bytes)`,
    );
  });
});

describe('F12: Inline @file Reference Boundaries and Security', () => {
  test('F12.1: @file inside fenced code block and inline backtick span is not expanded', async (t) => {
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f12-t2-1', [
      { text: 'ignored-code-mentions' },
    ]);

    sandbox.writeFile('secret_mention.txt', 'SHOULD_NOT_EXPAND_121\n');

    const prompt = [
      'Inline `@secret_mention.txt` should stay literal.',
      '```',
      '@secret_mention.txt',
      '```',
      'End.',
    ].join('\n');

    const res = await runRecodeOnce(
      recodeBin,
      ['--no-save', '--stream-json', '--provider', 'anthropic', '-x', prompt],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(res.code, 0);
    assert.equal(server.requests.length, 1);
    assert.doesNotMatch(JSON.stringify(server.requests[0].body.messages), /SHOULD_NOT_EXPAND_121/);
  });

  test('F12.2: email address ada@example.com is not expanded as a file reference', async (t) => {
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f12-t2-2', [
      { text: 'ignored-email' },
    ]);

    sandbox.writeFile('example.com', 'DOMAIN_FILE_SHOULD_NOT_LOAD_122\n');

    const res = await runRecodeOnce(
      recodeBin,
      ['--no-save', '--stream-json', '--provider', 'anthropic', '-x', 'Contact ada@example.com for details'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(res.code, 0);
    assert.equal(server.requests.length, 1);
    assert.doesNotMatch(
      JSON.stringify(server.requests[0].body.messages),
      /DOMAIN_FILE_SHOULD_NOT_LOAD_122/,
    );
  });

  test('F12.3: @../outside, symlinked out-of-workspace file, and guarded .env are blocked', async (t) => {
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f12-t2-3', [
      { text: 'blocked-unsafe-mentions' },
    ]);

    const outsidePath = path.join(sandbox.root, 'outside_secret.txt');
    fs.writeFileSync(outsidePath, 'OUTSIDE_LEAK_123\n', 'utf8');
    makeSymlink(sandbox, 'sym_out.txt', outsidePath);
    sandbox.writeFile('.env', 'DB_PASS=ENV_LEAK_123\n');

    const res = await runRecodeOnce(
      recodeBin,
      [
        '--no-save',
        '--stream-json',
        '--provider',
        'anthropic',
        '-x',
        'Inspect @../outside_secret.txt @sym_out.txt @.env',
      ],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(res.code, 0);
    assert.equal(server.requests.length, 1);
    const payload = JSON.stringify(server.requests[0].body.messages);
    assert.doesNotMatch(payload, /OUTSIDE_LEAK_123/);
    assert.doesNotMatch(payload, /ENV_LEAK_123/);
  });

  test('F12.4: secrets inside referenced @secret.txt are redacted in provider request', async (t) => {
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f12-t2-4', [
      { text: 'redacted-mention-ok' },
    ]);

    sandbox.writeFile(
      'secret.txt',
      `Token: ${SYNTHETIC_SECRETS.githubToken}\nAws: ${SYNTHETIC_SECRETS.awsAccessKeyId}\n`,
    );

    const res = await runRecodeOnce(
      recodeBin,
      ['--no-save', '--stream-json', '--provider', 'anthropic', '-x', 'Review @secret.txt'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(res.code, 0);
    assert.equal(server.requests.length, 1);
    const payload = JSON.stringify(server.requests[0].body.messages);
    assert.equal(payload.includes(SYNTHETIC_SECRETS.githubToken), false);
    assert.equal(payload.includes(SYNTHETIC_SECRETS.awsAccessKeyId), false);
    assert.match(payload, /\[REDACTED:github_token\]/);
    assert.match(payload, /\[REDACTED:aws_access_key_id\]/);
  });

  test('F12.5: missing @nonexistent.txt or oversized @file handled gracefully without crashing turn', async (t) => {
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f12-t2-5', [
      { text: 'graceful-missing-and-huge' },
    ]);

    sandbox.writeFile('huge.txt', 'X'.repeat(512 * 1024));

    const res = await runRecodeOnce(
      recodeBin,
      ['--no-save', '--stream-json', '--provider', 'anthropic', '-x', 'Check @nonexistent.txt and @huge.txt'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(res.code, 0);
    const { events, parseErrors } = parseNdjsonLines(res.stdout);
    assert.equal(parseErrors.length, 0);
    const resultEvt = events.find((e) => e.type === 'result');
    assert.equal(resultEvt?.subtype, 'success');
    assert.equal(server.requests.length, 1);
    const reqBytes = Buffer.byteLength(JSON.stringify(server.requests[0].body.messages), 'utf8');
    assert.ok(reqBytes < 300 * 1024, `Expected oversized @file to be bounded/rejected, got ${reqBytes} bytes`);
  });
});

describe('F13: Nested AGENTS.md Boundaries and Security', () => {
  test('F13.1: unrelated sibling other/AGENTS.md is not injected when reading sub/file.txt', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f13-t2-1', [
      { toolCalls: [{ id: 'tc_sub', name: 'read_file', input: { path: 'sub/file.txt' } }] },
      { text: 'sibling-isolated' },
    ]);

    writeAgentsTree(sandbox.projectDir, {
      'AGENTS.md': 'ROOT_131\n',
      'sub/AGENTS.md': 'SUB_131\n',
      'sub/file.txt': 'sub body\n',
      'other/AGENTS.md': 'SIBLING_SECRET_131\n',
    });

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read sub/file.txt');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(server.requests.length, 2);
    assert.doesNotMatch(JSON.stringify(server.requests[0].body), /SIBLING_SECRET_131/);
    assert.doesNotMatch(JSON.stringify(server.requests[1].body), /SIBLING_SECRET_131/);
    assert.match(JSON.stringify(server.requests[1].body), /SUB_131/);
  });

  test('F13.2: symlinked AGENTS.md pointing to guarded or outside file is blocked', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f13-t2-2', [
      {
        toolCalls: [
          { id: 'tc_s1', name: 'read_file', input: { path: 'sub1/a.txt' } },
          { id: 'tc_s2', name: 'read_file', input: { path: 'sub2/b.txt' } },
        ],
      },
      { text: 'symlink-charts-blocked' },
    ]);

    const outsideRule = path.join(sandbox.root, 'outside_rules.txt');
    fs.writeFileSync(outsideRule, 'OUTSIDE_SYMLINK_CHART_132\n', 'utf8');
    sandbox.writeFile('.env', 'ENV_SECRET=DOTENV_CHART_132\n');
    sandbox.writeFile('sub1/a.txt', 'a\n');
    sandbox.writeFile('sub2/b.txt', 'b\n');
    makeSymlink(sandbox, 'sub1/AGENTS.md', outsideRule);
    makeSymlink(sandbox, 'sub2/AGENTS.md', sandbox.resolve('.env'));

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read sub1/a.txt and sub2/b.txt');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const allReqs = JSON.stringify(server.requests.map((r) => r.body));
    assert.doesNotMatch(allReqs, /OUTSIDE_SYMLINK_CHART_132/);
    assert.doesNotMatch(allReqs, /DOTENV_CHART_132/);
  });

  test('F13.3: nested AGENTS.md containing secrets is redacted before reaching provider and store', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f13-t2-3', [
      { toolCalls: [{ id: 'tc_r', name: 'read_file', input: { path: 'sub/file.txt' } }] },
      { text: 'nested-secret-redacted' },
    ]);

    writeAgentsTree(sandbox.projectDir, {
      'AGENTS.md': 'ROOT_133\n',
      'sub/AGENTS.md': `Deploy token ${SYNTHETIC_SECRETS.githubToken} and ${SYNTHETIC_SECRETS.awsAccessKeyId}\n`,
      'sub/file.txt': 'ok\n',
    });

    const client = spawnLineClient(
      recodeBin,
      ['--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read sub/file.txt');
    const init = await client.waitForInit(10_000);
    const takeId = init.data.session_id;
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const req1Json = JSON.stringify(server.requests[1].body);
    assert.equal(req1Json.includes(SYNTHETIC_SECRETS.githubToken), false);
    assert.equal(req1Json.includes(SYNTHETIC_SECRETS.awsAccessKeyId), false);
    assert.match(req1Json, /\[REDACTED:github_token\]/);

    const rows = querySqlite(sandbox.dbPath(), 'SELECT body FROM messages WHERE take_id = ?', [takeId]);
    const dbDump = JSON.stringify(rows);
    assert.equal(dbDump.includes(SYNTHETIC_SECRETS.githubToken), false);
    assert.equal(dbDump.includes(SYNTHETIC_SECRETS.awsAccessKeyId), false);
  });

  test('F13.4: oversized and many nested charts respect max_file_bytes and max_total_bytes budget', async (t) => {
    const readCalls = [];
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f13-t2-4', [
      { toolCalls: readCalls },
      { text: 'budget-enforced' },
    ]);

    const tree = {
      'AGENTS.md': 'ROOT_BUDGET_134\n',
      'sub0/AGENTS.md': 'A'.repeat(100 * 1024),
      'sub0/f.txt': 'f0\n',
    };
    readCalls.push({ id: 'tc_b0', name: 'read_file', input: { path: 'sub0/f.txt' } });
    for (let i = 1; i <= 6; i += 1) {
      tree[`sub${i}/AGENTS.md`] = String.fromCharCode(65 + i).repeat(60 * 1024);
      tree[`sub${i}/f.txt`] = `f${i}\n`;
      readCalls.push({ id: `tc_b${i}`, name: 'read_file', input: { path: `sub${i}/f.txt` } });
    }
    writeAgentsTree(sandbox.projectDir, tree);

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read all subdirs to test chart budget');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(server.requests.length, 2);
    const req1Bytes = Buffer.byteLength(JSON.stringify(server.requests[1].body.messages), 'utf8');
    assert.ok(
      req1Bytes < 320 * 1024,
      `Expected total chart budget (256 KiB) to bound messages, got ${req1Bytes} bytes`,
    );
    assert.match(JSON.stringify(server.requests[1].body.messages), /Cut short|omitted/i);
  });

  test('F13.5: mention depth beyond limit and cycles are bounded without infinite recursion', async (t) => {
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f13-t2-5', [
      { text: 'depth-bounded-ok' },
    ]);

    const tree = {
      'AGENTS.md': 'Root mentions @c1.md\n',
    };
    for (let i = 1; i <= 20; i += 1) {
      const next = i < 20 ? `@c${i + 1}.md` : '@c1.md';
      tree[`c${i}.md`] = `CHART_DEPTH_${i}_MARKER\nSee ${next}\n`;
    }
    writeAgentsTree(sandbox.projectDir, tree);

    const res = await runRecodeOnce(
      recodeBin,
      ['--no-save', '--stream-json', '--provider', 'anthropic', '-x', 'Check deep mention chain'],
      { cwd: sandbox.projectDir, env: sandbox.env, timeoutMs: 12_000 },
    );
    assert.equal(res.code, 0);
    assert.equal(server.requests.length, 1);

    const req0 = JSON.stringify(server.requests[0].body.messages);
    assert.match(req0, /CHART_DEPTH_1_MARKER/);
    assert.doesNotMatch(req0, /CHART_DEPTH_20_MARKER/);
  });
});
