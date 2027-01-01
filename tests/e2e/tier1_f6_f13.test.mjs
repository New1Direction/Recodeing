import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import test, { describe } from 'node:test';

import { createSandbox, recodeArgs, resolveRecodeBin } from './lib/env.mjs';
import {
  makeMinimalGif,
  makeMinimalJpeg,
  makeMinimalPng,
  makeMinimalWebp,
  writeAgentsTree,
} from './lib/fixtures.mjs';
import { spawnLineClient } from './lib/line_client.mjs';
import { startMockAnthropicServer } from './lib/mock_providers.mjs';
import { patchSteps, readStep, reviewIdFrom } from './lib/patch_flow.mjs';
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

function buildPatchDeleteEdit(reqCtx, filePath, toolName = 'patch_files') {
  const variants = getPatchItemVariants(reqCtx, toolName);
  for (const variant of variants) {
    const props = variant.properties || {};
    const keys = Object.keys(props);
    const opKey = ['op', 'action', 'kind', 'operation', 'type'].find((k) => keys.includes(k));
    if (opKey) {
      const enumVals = props[opKey]?.enum || (props[opKey]?.const ? [props[opKey].const] : []);
      const deleteOp = enumVals.find((v) => v === 'delete' || v === 'remove');
      if (deleteOp) {
        return { path: filePath, [opKey]: deleteOp };
      }
    }
    if (keys.includes('delete')) {
      return { path: filePath, delete: true };
    }
  }
  assert.fail(
    `${toolName} schema does not advertise a delete edit variant: ${JSON.stringify(variants)}`,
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

describe('F6: Parallel ReadOnly Tool Execution', () => {
  test('F6.1: multiple ReadOnly tools in one turn emit overlapping tool_started before tool_result', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f6-1', [
      {
        toolCalls: [
          { id: 'tc_search', name: 'search_code', input: { pattern: 'NEEDLE_F6_1', path: 'tree' } },
          { id: 'tc_find', name: 'find_files', input: { glob: '**/*.txt', path: 'tree' } },
          { id: 'tc_list', name: 'list_files', input: { path: 'tree' } },
          { id: 'tc_read', name: 'read_file', input: { path: 'alpha.txt' } },
        ],
      },
      { text: 'parallel-batch-complete' },
    ]);

    for (let d = 0; d < 10; d += 1) {
      for (let f = 0; f < 15; f += 1) {
        sandbox.writeFile(
          `tree/dir_${d}/file_${f}.txt`,
          f === 7 && d === 5 ? 'match NEEDLE_F6_1 here\n' : `filler line ${d}-${f}\n`.repeat(10),
        );
      }
    }
    sandbox.writeFile('alpha.txt', 'alpha-content-f6\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Run parallel read tools');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    const exit = await client.waitForExit(10_000);
    assert.equal(exit.code, 0);
    assert.equal(client.parseErrors.length, 0);

    const started = client.events.filter(
      (e) => e.data.type === 'system' && e.data.subtype === 'tool_started',
    );
    const results = extractToolResultEntries(client.events);
    assert.equal(started.length, 4);
    assert.equal(results.length, 4);
    for (const r of results) {
      assert.equal(r.block.is_error, false);
    }

    const firstResultIdx = results[0].entry.index;
    const startedBeforeFirstResult = started.filter((e) => e.index < firstResultIdx).length;
    assert.ok(
      startedBeforeFirstResult >= 2,
      `Expected >= 2 overlapping system/tool_started events before first tool_result, got ${startedBeforeFirstResult}`,
    );
  });

  test('F6.2: ToolResult order in next provider request preserves assistant tool-call order', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f6-2', [
      {
        toolCalls: [
          { id: 'tc_heavy_search', name: 'search_code', input: { pattern: 'TARGET_TOKEN_62', path: 'corpus' } },
          { id: 'tc_find_all', name: 'find_files', input: { glob: '**/*.txt', path: 'corpus' } },
          { id: 'tc_fast_read', name: 'read_file', input: { path: 'tiny.txt' } },
        ],
      },
      { text: 'ordered-results-ok' },
    ]);

    for (let d = 0; d < 15; d += 1) {
      for (let f = 0; f < 20; f += 1) {
        sandbox.writeFile(
          `corpus/d${d}/f${f}.txt`,
          d === 14 && f === 19 ? 'found TARGET_TOKEN_62\n' : `padding ${d} ${f}\n`.repeat(20),
        );
      }
    }
    sandbox.writeFile('tiny.txt', 'tiny-fast\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Order check');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(server.requests.length, 2);
    const toolResults = extractToolResultsFromRequest(server.requests[1]);
    assert.deepEqual(
      toolResults.map((b) => b.tool_use_id),
      ['tc_heavy_search', 'tc_find_all', 'tc_fast_read'],
    );
    for (const b of toolResults) {
      assert.notEqual(b.is_error, true);
    }
  });

  test('F6.3: mixed ReadOnly -> mutating write_file -> trailing ReadOnly enforces safe barriers', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f6-3', [
      {
        toolCalls: [
          { id: 'tc_r1', name: 'read_file', input: { path: 'a.txt' } },
          { id: 'tc_r2', name: 'read_file', input: { path: 'b.txt' } },
          { id: 'tc_w1', name: 'write_file', input: { path: 'b.txt', content: 'AFTER_BARRIER\n' } },
          { id: 'tc_r3', name: 'read_file', input: { path: 'b.txt' } },
        ],
      },
      { text: 'barrier-verified' },
    ]);

    sandbox.writeFile('a.txt', 'ALPHA_CONTENT\n');
    sandbox.writeFile('b.txt', 'BEFORE_BARRIER\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Run mixed barrier batch');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const startedById = new Map();
    for (const e of client.events) {
      if (e.data.type === 'system' && e.data.subtype === 'tool_started') {
        startedById.set(e.data.tool_use_id, e);
      }
    }
    const resultById = new Map();
    for (const r of extractToolResultEntries(client.events)) {
      resultById.set(r.block.tool_use_id, r);
    }

    assert.ok(resultById.get('tc_r1').entry.index < startedById.get('tc_w1').index);
    assert.ok(resultById.get('tc_r2').entry.index < startedById.get('tc_w1').index);
    assert.ok(resultById.get('tc_w1').entry.index < startedById.get('tc_r3').index);

    assert.match(String(resultById.get('tc_r2').block.content), /BEFORE_BARRIER/);
    assert.match(String(resultById.get('tc_r3').block.content), /AFTER_BARRIER/);

    assert.equal(server.requests.length, 2);
    assert.deepEqual(
      extractToolResultsFromRequest(server.requests[1]).map((b) => b.tool_use_id),
      ['tc_r1', 'tc_r2', 'tc_w1', 'tc_r3'],
    );
  });

  // `patch` with dry_run=true replaced preview_patch on Dec 1 (8d0be90); it needs target.txt read first.
  test('F6.4: patch dry_run and read_file in one batch run concurrently as ReadOnly tools', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f6-4', [
      readStep('tc_first', ['target.txt']),
      {
        toolCalls: [
          {
            id: 'tc_preview',
            name: 'patch',
            input: { dry_run: true, edits: [{ path: 'target.txt', old_text: 'before', new_text: 'after' }] },
          },
          { id: 'tc_read', name: 'read_file', input: { path: 'notes.txt' } },
          { id: 'tc_search', name: 'search_code', input: { pattern: 'needle', path: 'tree' } },
        ],
      },
      { text: 'preview-and-read-done' },
    ]);

    sandbox.writeFile('target.txt', 'before\n');
    sandbox.writeFile('notes.txt', 'note line\n');
    for (let i = 0; i < 40; i += 1) {
      sandbox.writeFile(`tree/f${i}.txt`, i === 39 ? 'needle here\n' : 'haystack\n'.repeat(10));
    }

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Preview and read');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const batchIds = new Set(['tc_preview', 'tc_read', 'tc_search']);
    const started = client.events.filter(
      (e) => e.data.type === 'system' && e.data.subtype === 'tool_started' && batchIds.has(e.data.tool_use_id),
    );
    const results = extractToolResultEntries(client.events).filter((r) => batchIds.has(r.block.tool_use_id));
    assert.equal(started.length, 3);
    assert.equal(results.length, 3);
    for (const s of started) {
      assert.equal(s.data.effect, 'read_only');
    }
    const firstResultIdx = results[0].entry.index;
    assert.ok(started.filter((e) => e.index < firstResultIdx).length >= 2);
    assert.equal(sandbox.readFile('target.txt'), 'before\n');
    const previewRes = results.find((r) => r.block.tool_use_id === 'tc_preview');
    assert.equal(previewRes.block.is_error, false, JSON.stringify(previewRes.block.content));
    assert.match(previewRes?.tool?.data?.review_id || '', /^[0-9a-f]{64}$/);
  });

  test('F6.5: parallel ReadOnly tools emit well-formed recode-line@v1 started and result events', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f6-5', [
      {
        toolCalls: [
          { id: 'tc_1', name: 'list_files', input: {} },
          { id: 'tc_2', name: 'read_file', input: { path: 'a.txt' } },
          { id: 'tc_3', name: 'find_files', input: { glob: '*.txt' } },
        ],
      },
      { text: 'wire-events-valid' },
    ]);

    sandbox.writeFile('a.txt', 'hello\n');
    sandbox.writeFile('b.txt', 'world\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Verify wire schema');
    const init = await client.waitForInit(10_000);
    assert.equal(init.data.protocol, 'recode-line@v1');
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);
    assert.equal(client.parseErrors.length, 0);

    const started = client.events.filter(
      (e) => e.data.type === 'system' && e.data.subtype === 'tool_started',
    );
    assert.equal(started.length, 3);
    for (const s of started) {
      assert.equal(s.data.effect, 'read_only');
      assert.equal(typeof s.data.tool_use_id, 'string');
      assert.equal(typeof s.data.name, 'string');
      assert.equal(typeof s.data.input, 'object');
    }

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 3);
    for (const r of results) {
      assert.equal(r.entry.data.message.role, 'user');
      assert.equal(r.block.is_error, false);
      assert.ok(started.some((s) => s.data.tool_use_id === r.block.tool_use_id));
      assert.equal(typeof r.tool?.name, 'string');
      assert.equal(typeof r.tool?.duration_ms, 'number');
    }
  });
});

describe('F7: delete_file and move_file Tools', () => {
  test('F7.1: delete_file removes a project file on disk and returns non-error tool_result', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f7-1', [
      (reqCtx) => ({
        toolCalls: [
          {
            id: 'tc_del',
            name: 'delete_file',
            input: buildDeleteFileArgs(reqCtx, 'obsolete.txt'),
          },
        ],
      }),
      { text: 'deleted' },
    ]);

    sandbox.writeFile('obsolete.txt', 'remove me\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Delete obsolete.txt');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 1);
    assert.equal(results[0].block.is_error, false);
    assert.equal(sandbox.exists('obsolete.txt'), false);
  });

  test('F7.2: move_file renames a file within the same directory', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f7-2', [
      (reqCtx) => ({
        toolCalls: [
          {
            id: 'tc_mv',
            name: 'move_file',
            input: buildMoveFileArgs(reqCtx, 'old_name.txt', 'new_name.txt'),
          },
        ],
      }),
      { text: 'renamed' },
    ]);

    sandbox.writeFile('old_name.txt', 'same-dir-payload\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Rename file');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 1);
    assert.equal(results[0].block.is_error, false);
    assert.equal(sandbox.exists('old_name.txt'), false);
    assert.equal(sandbox.readFile('new_name.txt'), 'same-dir-payload\n');
  });

  test('F7.3: move_file moves a file across subdirectories', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f7-3', [
      (reqCtx) => ({
        toolCalls: [
          {
            id: 'tc_mv_dir',
            name: 'move_file',
            input: buildMoveFileArgs(reqCtx, 'src/item.txt', 'nested/sub/item.txt'),
          },
        ],
      }),
      { text: 'moved-across-dirs' },
    ]);

    sandbox.writeFile('src/item.txt', 'cross-subdir-payload\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Move across subdirectories');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 1);
    assert.equal(results[0].block.is_error, false);
    assert.equal(sandbox.exists('src/item.txt'), false);
    assert.equal(sandbox.readFile('nested/sub/item.txt'), 'cross-subdir-payload\n');
  });

  // Runs with the gate it names and the real default booth (required); nothing else is added.
  test('F7.4: delete_file and move_file succeed inside workspace under --gate workspace', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f7-4', [
      (reqCtx) => ({
        toolCalls: [
          { id: 'tc_del', name: 'delete_file', input: buildDeleteFileArgs(reqCtx, 'trash.txt') },
          { id: 'tc_mv', name: 'move_file', input: buildMoveFileArgs(reqCtx, 'keep.txt', 'moved.txt') },
        ],
      }),
      { text: 'workspace-gate-ok' },
    ]);

    sandbox.writeFile('trash.txt', 'bye\n');
    sandbox.writeFile('keep.txt', 'stay\n');

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--gate', 'workspace', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, realDefaults: true },
    );
    addCleanup(() => client.close());

    client.sendUser('Run under workspace gate');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(
      client.events.some((e) => e.data.type === 'system' && e.data.subtype === 'ask'),
      false,
    );
    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 2);
    assert.equal(results[0].block.is_error, false);
    assert.equal(results[1].block.is_error, false);
    assert.equal(sandbox.exists('trash.txt'), false);
    assert.equal(sandbox.readFile('moved.txt'), 'stay\n');
  });

  test('F7.5: move_file preserves exact multi-line UTF-8 contents and removes source path', async (t) => {
    const payload = 'Line 1: café ☕\nLine 2: 日本語テスト\nLine 3: 🚀 end\n';
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f7-5', [
      (reqCtx) => ({
        toolCalls: [
          {
            id: 'tc_utf8',
            name: 'move_file',
            input: buildMoveFileArgs(reqCtx, 'utf8.txt', 'dest/utf8_copy.txt'),
          },
        ],
      }),
      { text: 'utf8-preserved' },
    ]);

    sandbox.writeFile('utf8.txt', payload);

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Move UTF-8 file');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(sandbox.exists('utf8.txt'), false);
    assert.equal(sandbox.readFile('dest/utf8_copy.txt'), payload);
  });
});

describe('F8: Image Reading in read_file', () => {
  test('F8.1: read_file reads valid PNG and sends image/png base64 block to provider', async (t) => {
    const pngBytes = makeMinimalPng([12, 34, 56, 255]);
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f8-1', [
      { toolCalls: [{ id: 'tc_png', name: 'read_file', input: { path: 'sample.png' } }] },
      { text: 'saw-png' },
    ]);

    sandbox.writeFile('sample.png', pngBytes);

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read sample.png');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 1);
    assert.equal(results[0].block.is_error, false);

    assert.equal(server.requests.length, 2);
    const images = extractImageBlocksFromRequest(server.requests[1]);
    assert.ok(images.length >= 1, 'Expected at least one image block in next provider request');
    const img = images[0];
    assert.equal(img.source.type, 'base64');
    assert.equal(img.source.media_type, 'image/png');
    assert.ok(Buffer.from(img.source.data, 'base64').equals(pngBytes));
  });

  test('F8.2: read_file reads valid JPEG and sends image/jpeg base64 block to provider', async (t) => {
    const jpegBytes = makeMinimalJpeg();
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f8-2', [
      { toolCalls: [{ id: 'tc_jpg', name: 'read_file', input: { path: 'sample.jpg' } }] },
      { text: 'saw-jpeg' },
    ]);

    sandbox.writeFile('sample.jpg', jpegBytes);

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read sample.jpg');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results[0].block.is_error, false);
    const images = extractImageBlocksFromRequest(server.requests[1]);
    assert.ok(images.length >= 1);
    assert.equal(images[0].source.type, 'base64');
    assert.equal(images[0].source.media_type, 'image/jpeg');
    assert.ok(Buffer.from(images[0].source.data, 'base64').equals(jpegBytes));
  });

  test('F8.3: read_file reads valid GIF and sends image/gif base64 block to provider', async (t) => {
    const gifBytes = makeMinimalGif();
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f8-3', [
      { toolCalls: [{ id: 'tc_gif', name: 'read_file', input: { path: 'sample.gif' } }] },
      { text: 'saw-gif' },
    ]);

    sandbox.writeFile('sample.gif', gifBytes);

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read sample.gif');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results[0].block.is_error, false);
    const images = extractImageBlocksFromRequest(server.requests[1]);
    assert.ok(images.length >= 1);
    assert.equal(images[0].source.type, 'base64');
    assert.equal(images[0].source.media_type, 'image/gif');
    assert.ok(Buffer.from(images[0].source.data, 'base64').equals(gifBytes));
  });

  test('F8.4: read_file reads valid WebP and sends image/webp base64 block to provider', async (t) => {
    const webpBytes = makeMinimalWebp();
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f8-4', [
      { toolCalls: [{ id: 'tc_webp', name: 'read_file', input: { path: 'sample.webp' } }] },
      { text: 'saw-webp' },
    ]);

    sandbox.writeFile('sample.webp', webpBytes);

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read sample.webp');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results[0].block.is_error, false);
    const images = extractImageBlocksFromRequest(server.requests[1]);
    assert.ok(images.length >= 1);
    assert.equal(images[0].source.type, 'base64');
    assert.equal(images[0].source.media_type, 'image/webp');
    assert.ok(Buffer.from(images[0].source.data, 'base64').equals(webpBytes));
  });

  test('F8.5: read_file continues reading UTF-8 text files with offset and limit pagination', async (t) => {
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(t, 'f8-5', [
      {
        toolCalls: [
          { id: 'tc_page', name: 'read_file', input: { path: 'lines.txt', offset: 3, limit: 4 } },
        ],
      },
      { text: 'paged-ok' },
    ]);

    const lines = Array.from({ length: 10 }, (_, i) => `line-${i + 1}`).join('\n') + '\n';
    sandbox.writeFile('lines.txt', lines);

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read paginated lines');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const results = extractToolResultEntries(client.events);
    assert.equal(results.length, 1);
    assert.equal(results[0].block.is_error, false);
    const text = String(results[0].block.content);
    assert.match(text, /3: line-3/);
    assert.match(text, /6: line-6/);
    assert.doesNotMatch(text, /2: line-2/);
    assert.doesNotMatch(text, /7: line-7/);
    assert.match(text, /offset=7/);
  });
});

// One `patch` tool replaced patch_files and preview_patch on Dec 1 (8d0be90). It must read each
// existing file first, preview with dry_run=true, then apply with the review ID.
describe('F9: Atomic Multi-File patch and Display::Diff', () => {
  async function runPatchTurn(t, name, steps, prompt) {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, name, steps);
    return {
      sandbox,
      server,
      async run(setup) {
        setup(sandbox);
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
        assert.equal(result.data.subtype, 'success');
        await client.waitForExit(10_000);
        return new Map(extractToolResultEntries(client.events).map((r) => [r.block.tool_use_id, r]));
      },
    };
  }

  function assertOk(results, id) {
    const r = results.get(id);
    assert.ok(r, `Expected a result for ${id}`);
    assert.equal(r.block.is_error, false, `${id} failed: ${JSON.stringify(r.block.content)}`);
    return r;
  }

  test('F9.1: patch updates multiple existing files in one call', async (t) => {
    const edits = [
      { path: 'a.txt', old_text: 'foo = 1', new_text: 'foo = 10' },
      { path: 'b.txt', old_text: 'bar = 2', new_text: 'bar = 20' },
    ];
    const turn = await runPatchTurn(
      t,
      'f9-1',
      [...patchSteps('tc_multi', { reads: ['a.txt', 'b.txt'], edits }), { text: 'multi-updated' }],
      'Update a.txt and b.txt',
    );
    const results = await turn.run((sandbox) => {
      sandbox.writeFile('a.txt', 'foo = 1\n');
      sandbox.writeFile('b.txt', 'bar = 2\n');
    });

    assertOk(results, 'tc_multi_preview');
    assertOk(results, 'tc_multi_apply');
    assert.equal(turn.sandbox.readFile('a.txt'), 'foo = 10\n');
    assert.equal(turn.sandbox.readFile('b.txt'), 'bar = 20\n');
  });

  test('F9.2: patch creates a new file on disk with expected contents', async (t) => {
    const edits = [{ path: 'created/hello.txt', op: 'create', content: 'hello created\n' }];
    const turn = await runPatchTurn(
      t,
      'f9-2',
      [...patchSteps('tc_create', { edits }), { text: 'created-via-patch' }],
      'Create file with patch',
    );
    const results = await turn.run(() => {});

    assertOk(results, 'tc_create_preview');
    assertOk(results, 'tc_create_apply');
    assert.equal(turn.sandbox.readFile('created/hello.txt'), 'hello created\n');
  });

  test('F9.3: patch deletes an existing file from disk', async (t) => {
    const edits = [{ path: 'remove_me.txt', op: 'delete' }];
    const turn = await runPatchTurn(
      t,
      'f9-3',
      [...patchSteps('tc_delete', { reads: ['remove_me.txt'], edits }), { text: 'deleted-via-patch' }],
      'Delete file with patch',
    );
    const results = await turn.run((sandbox) => {
      sandbox.writeFile('remove_me.txt', 'old content\n');
    });

    assertOk(results, 'tc_delete_apply');
    assert.equal(turn.sandbox.exists('remove_me.txt'), false);
  });

  test('F9.4: combined create + update + delete in one patch call succeeds and emits Display::Diff', async (t) => {
    const edits = [
      { path: 'new.txt', op: 'create', content: 'created-line\n' },
      { path: 'upd.txt', old_text: 'v1', new_text: 'v2' },
      { path: 'del.txt', op: 'delete' },
    ];
    const turn = await runPatchTurn(
      t,
      'f9-4',
      [...patchSteps('tc_combo', { reads: ['upd.txt', 'del.txt'], edits }), { text: 'combo-ok' }],
      'Run atomic combo patch',
    );
    const results = await turn.run((sandbox) => {
      sandbox.writeFile('upd.txt', 'v1\n');
      sandbox.writeFile('del.txt', 'bye\n');
    });

    const applied = assertOk(results, 'tc_combo_apply');
    assert.equal(turn.sandbox.readFile('new.txt'), 'created-line\n');
    assert.equal(turn.sandbox.readFile('upd.txt'), 'v2\n');
    assert.equal(turn.sandbox.exists('del.txt'), false);

    const display = applied.tool?.display;
    assert.ok(display && typeof display === 'object', 'Expected tool.display to be populated');
    assert.equal(display.kind, 'diff');
    assert.equal(typeof display.unified, 'string');
    assert.ok(display.unified.length > 0);
    assert.equal(typeof display.added, 'number');
    assert.equal(typeof display.removed, 'number');
  });

  test('F9.5: patch dry_run previews create/update/delete and emits 64-hex review_id accepted with the same edits', async (t) => {
    const edits = [
      { path: 'new.txt', op: 'create', content: 'brand-new\n' },
      { path: 'upd.txt', old_text: 'before', new_text: 'after' },
      { path: 'del.txt', op: 'delete' },
    ];
    const turn = await runPatchTurn(
      t,
      'f9-5',
      [
        ...patchSteps('tc_rev', { reads: ['upd.txt', 'del.txt'], edits, resendEdits: true }),
        { text: 'reviewed-and-applied' },
      ],
      'Preview then patch',
    );
    const results = await turn.run((sandbox) => {
      sandbox.writeFile('upd.txt', 'before\n');
      sandbox.writeFile('del.txt', 'gone\n');
    });
    // Requests: prompt, read results, preview result, apply result.
    const afterPreview = turn.server.requests[2];

    const preview = assertOk(results, 'tc_rev_preview');
    assert.match(preview.tool?.data?.review_id || '', /^[0-9a-f]{64}$/);
    assert.match(String(preview.block.content), /No file contents were written/);
    assert.equal(
      reviewIdFrom(afterPreview, 'tc_rev_preview'),
      preview.tool.data.review_id,
      'The model receives the same review ID the stream reports',
    );
    assertOk(results, 'tc_rev_apply');
    assert.equal(turn.sandbox.readFile('new.txt'), 'brand-new\n');
    assert.equal(turn.sandbox.readFile('upd.txt'), 'after\n');
    assert.equal(turn.sandbox.exists('del.txt'), false);
  });
});

// Since Dec 2 (4e20339) automatic compaction is deterministic by default: it writes a chapter card
// from the stored history and makes no model request. These tests check that default. The summary
// a model writes under `bounce.mode: "llm"` is covered by tier 2 F10.5.
// Matches the card in plain text and inside JSON, where the newline is written as \n.
const COMPACTED_CONTEXT = /\[Recodeing compacted context\](?:\n|\\n)Deterministic context rollover/;

describe('F10: Automatic Context Compaction', () => {
  test('F10.1: high usage approaching bounce.threshold_percent triggers automatic compaction', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f10-1',
      () => {
        if (server.requests.length === 1) {
          return {
            text: 'First reply near threshold',
            usage: { input_tokens: 600_000, output_tokens: 50 },
            finalUsage: { output_tokens: 50 },
          };
        }
        return { text: 'Second reply after auto bounce', usage: { input_tokens: 200, output_tokens: 10 } };
      },
    );

    writeSettings(sandbox, {
      user: { bounce: { enabled: true, threshold_percent: 50 } },
      project: { bounce: { enabled: true, threshold_percent: 50 } },
    });

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Initial prompt before bounce');
    await client.waitForInit(10_000);
    const bounce = await client.waitForSubtype('bounce', 15_000);
    assert.equal(bounce.data.type, 'system');
    assert.equal(bounce.data.subtype, 'bounce');
    await client.waitForIdle(10_000);

    client.sendUser('Followup after auto bounce');
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(server.requests.length, 2, 'Expected turn 1 and turn 2 only: compaction asks no model');
    assert.equal(server.requests.some(isSummaryOrCompactionRequest), false);
    assert.match(JSON.stringify(server.requests[1].body.messages), COMPACTED_CONTEXT);
  });

  test('F10.2: auto-compaction emits recode-line@v1 system/bounce with after_tokens < before_tokens', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f10-2',
      () => {
        return {
          text: 'Heavy reply '.repeat(40),
          usage: { input_tokens: 620_000, output_tokens: 200 },
          finalUsage: { output_tokens: 200 },
        };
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

    client.sendUser('Trigger bounce token accounting');
    await client.waitForInit(10_000);
    const bounce = await client.waitForSubtype('bounce', 15_000);
    assert.equal(bounce.data.type, 'system');
    assert.equal(bounce.data.subtype, 'bounce');
    assert.equal(typeof bounce.data.before_tokens, 'number');
    assert.equal(typeof bounce.data.after_tokens, 'number');
    assert.ok(
      bounce.data.after_tokens < bounce.data.before_tokens,
      `Expected after_tokens (${bounce.data.after_tokens}) < before_tokens (${bounce.data.before_tokens})`,
    );

    await client.waitForIdle(10_000);
    client.sendShutdown();
    const result = await client.waitForResult(10_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);
    assert.equal(server.requests.length, 1, 'Compaction asks no model');
  });

  test('F10.3: turn after auto-compaction receives the summary and the last answer word for word, and no older message', async (t) => {
    // Longer than what the card quotes of an answer, so that only the whole one can match.
    const lastAnswer = `LAST_REPLY_103 ${'The third point is the one to go on with. '.repeat(20)}END_OF_LAST_REPLY_103`;
    let turnCount = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f10-3',
      () => {
        turnCount += 1;
        if (turnCount === 1) {
          return { text: 'OLDER_REPLY_103', usage: { input_tokens: 150, output_tokens: 10 } };
        }
        if (turnCount === 2) {
          return {
            text: lastAnswer,
            usage: { input_tokens: 650_000, output_tokens: 40 },
            finalUsage: { output_tokens: 40 },
          };
        }
        return { text: 'POST_COMPACT_REPLY_103', usage: { input_tokens: 150, output_tokens: 10 } };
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

    client.sendUser('UNIQUE_OLD_USER_TURN_103');
    await client.waitForInit(10_000);
    const firstIdle = await client.waitForIdle(10_000);

    client.sendUser('SECOND_OLD_USER_TURN_103');
    await client.waitForSubtype('bounce', 15_000);
    await client.waitForIdle({ timeoutMs: 10_000, fromIndex: firstIdle.index + 1 });

    client.sendUser('FRESH_TURN_3_103');
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(server.requests.length, 3, 'Compaction asks no model');
    const textsOf = (m) => (typeof m.content === 'string' ? [m.content] : m.content.map((b) => b.text || ''));
    const beforeMessages = server.requests[1].body.messages;
    assert.deepEqual(
      beforeMessages.filter((m) => m.role === 'assistant').flatMap(textsOf),
      ['OLDER_REPLY_103'],
      'The older answer was in the conversation before the compaction',
    );
    const lastMessages = server.requests[2].body.messages;
    const lastReqText = JSON.stringify(lastMessages);
    assert.match(lastReqText, COMPACTED_CONTEXT);
    assert.match(lastReqText, /FRESH_TURN_3_103/);
    // The card quotes the old prompts; the old messages themselves are gone.
    assert.match(lastReqText, /Verbatim User Prompts[^"]*UNIQUE_OLD_USER_TURN_103[^"]*SECOND_OLD_USER_TURN_103/);
    const plainTexts = lastMessages.flatMap(textsOf);
    assert.equal(plainTexts.includes('UNIQUE_OLD_USER_TURN_103'), false);
    assert.equal(plainTexts.includes('SECOND_OLD_USER_TURN_103'), false);
    assert.equal(plainTexts.includes('OLDER_REPLY_103'), false);
    // What the next message may be about stays as it was written: the last answer, and nothing else of the agent.
    assert.deepEqual(lastMessages.filter((m) => m.role === 'assistant').flatMap(textsOf), [lastAnswer]);
  });

  test('F10.4: recode.db retains append-only history, BouncePoint, and BounceSummary across auto-compaction', async (t) => {
    let turnCount = 0;
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(
      t,
      'f10-4',
      () => {
        turnCount += 1;
        if (turnCount === 1) {
          return {
            text: 'OLD_DB_REPLY_104',
            usage: { input_tokens: 650_000, output_tokens: 30 },
            finalUsage: { output_tokens: 30 },
          };
        }
        return { text: 'FINAL_DB_REPLY_104', usage: { input_tokens: 100, output_tokens: 10 } };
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

    client.sendUser('OLD_DB_PROMPT_104');
    const init = await client.waitForInit(10_000);
    const takeId = init.data.session_id;
    assert.ok(takeId && takeId.startsWith('tk_'));

    await client.waitForSubtype('bounce', 15_000);
    await client.waitForIdle(10_000);

    client.sendUser('AFTER_DB_BOUNCE_104');
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const exported = await runRecodeOnce(recodeBin, ['--export-take', takeId], {
      cwd: sandbox.projectDir,
      env: sandbox.env,
    });
    assert.equal(exported.code, 0);
    assert.match(exported.stdout, /OLD_DB_PROMPT_104/);
    assert.match(exported.stdout, COMPACTED_CONTEXT);
    assert.match(exported.stdout, /AFTER_DB_BOUNCE_104/);

    const bounces = querySqlite(sandbox.dbPath(), 'SELECT * FROM bounces WHERE take_id = ?', [takeId]);
    assert.ok(bounces.length >= 1, 'Expected at least 1 row in bounces table');
    const msgs = querySqlite(
      sandbox.dbPath(),
      'SELECT seq, role, kind FROM messages WHERE take_id = ? ORDER BY seq',
      [takeId],
    );
    assert.ok(msgs.some((m) => m.kind === 'bounce_summary'));
    assert.ok(msgs.some((m) => m.kind === 'normal' && m.role === 'user'));
  });

  test('F10.5: MessageKind::Harness (AGENTS.md guidance) survives auto-compaction in subsequent requests', async (t) => {
    let turnCount = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f10-5',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return { text: 'SUMMARY_ONLY_105', usage: { input_tokens: 300, output_tokens: 10 } };
        }
        turnCount += 1;
        if (turnCount === 1) {
          return {
            text: 'TURN1_105',
            usage: { input_tokens: 650_000, output_tokens: 30 },
            finalUsage: { output_tokens: 30 },
          };
        }
        return { text: 'TURN2_105', usage: { input_tokens: 100, output_tokens: 10 } };
      },
    );

    sandbox.writeFile('AGENTS.md', 'HARNESS_INVARIANT_MARKER_F10_5\n');
    writeSettings(sandbox, {
      user: { bounce: { enabled: true, threshold_percent: 50 } },
    });

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('First prompt with guidance');
    await client.waitForInit(10_000);
    await client.waitForSubtype('bounce', 15_000);
    await client.waitForIdle(10_000);

    client.sendUser('Second prompt after bounce');
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const lastReq = server.requests[server.requests.length - 1];
    assert.match(JSON.stringify(lastReq.body), /HARNESS_INVARIANT_MARKER_F10_5/);
  });
});

describe('F11: Thread /handoff', () => {
  test('F11.1: interactive REPL (--no-tui) /handoff summarizes thread and starts a fresh session', async (t) => {
    let normalTurns = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f11-1',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return { text: 'HANDOFF_SUMMARY_ALPHA_111' };
        }
        normalTurns += 1;
        if (normalTurns === 1) return { text: 'REPLY_BEFORE_HANDOFF_111' };
        return { text: 'REPLY_AFTER_HANDOFF_111' };
      },
    );

    const pty = await spawnPty(
      recodeBin,
      ['--no-tui', '--no-save', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 32, cols: 100 },
    );
    addCleanup(() => pty.close());

    const m0 = await pty.waitFor(/recode> /, { timeoutMs: 10_000 });
    pty.write('FIRST_RAW_PROMPT_111');
    pty.sendKeys('Enter');
    const m1 = await pty.waitFor('REPLY_BEFORE_HANDOFF_111', { timeoutMs: 10_000, fromIndex: m0.index });
    const p1 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m1.index });

    pty.write('/handoff');
    pty.sendKeys('Enter');
    const echoed = await pty.waitFor(/\/handoff[^\n]*\r?\n/, { timeoutMs: 5_000, fromIndex: p1.index });
    const m2 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: echoed.index });
    const handoffStatus = m2.transcript.replace(/recode>\s*$/, '').trim();
    assert.ok(handoffStatus.length > 0, 'Expected status message after /handoff before next recode> prompt');

    pty.write('SECOND_FRESH_PROMPT_111');
    pty.sendKeys('Enter');
    const m3 = await pty.waitFor('REPLY_AFTER_HANDOFF_111', { timeoutMs: 10_000, fromIndex: m2.index });
    await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m3.index });

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);
    assert.ok(m3.index > m2.index);

    assert.ok(server.requests.length >= 3);
    const lastMessages = JSON.stringify(server.requests[server.requests.length - 1].body.messages);
    assert.match(lastMessages, /HANDOFF_SUMMARY_ALPHA_111/);
    assert.match(lastMessages, /SECOND_FRESH_PROMPT_111/);
    assert.doesNotMatch(lastMessages, /FIRST_RAW_PROMPT_111/);
  });

  test('F11.2: /handoff <goal> incorporates explicit goal into the new session context', async (t) => {
    let normalTurns = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f11-2',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return { text: 'HANDOFF_SUMMARY_GOAL_112' };
        }
        normalTurns += 1;
        if (normalTurns === 1) return { text: 'INITIAL_DONE_112' };
        return { text: 'CONTINUED_WITH_GOAL_112' };
      },
    );

    const pty = await spawnPty(
      recodeBin,
      ['--no-tui', '--no-save', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 32, cols: 100 },
    );
    addCleanup(() => pty.close());

    const m0 = await pty.waitFor(/recode> /, { timeoutMs: 10_000 });
    pty.write('Analyze module A');
    pty.sendKeys('Enter');
    const m1 = await pty.waitFor('INITIAL_DONE_112', { timeoutMs: 10_000, fromIndex: m0.index });
    const p1 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m1.index });

    pty.write('/handoff Implement module B tests');
    pty.sendKeys('Enter');
    const echoed = await pty.waitFor(/\/handoff[^\n]*\r?\n/, { timeoutMs: 5_000, fromIndex: p1.index });
    const m2 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: echoed.index });
    const handoffStatus = m2.transcript.replace(/recode>\s*$/, '').trim();
    assert.ok(handoffStatus.length > 0, 'Expected status message after /handoff <goal> before next recode> prompt');

    pty.write('Proceed now');
    pty.sendKeys('Enter');
    const m3 = await pty.waitFor('CONTINUED_WITH_GOAL_112', { timeoutMs: 10_000, fromIndex: m2.index });
    await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m3.index });

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);

    const lastBody = JSON.stringify(server.requests[server.requests.length - 1].body);
    assert.match(lastBody, /Implement module B tests/);
    assert.match(lastBody, /HANDOFF_SUMMARY_GOAL_112/);
  });

  test('F11.3: persisted /handoff creates TakeKind::Splice child take in --list-takes and recode.db', async (t) => {
    let normalTurns = 0;
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(
      t,
      'f11-3',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return { text: 'PERSISTED_HANDOFF_SUMMARY_113' };
        }
        normalTurns += 1;
        if (normalTurns === 1) return { text: 'FIRST_PERSISTED_113' };
        return { text: 'SECOND_PERSISTED_113' };
      },
    );

    const pty = await spawnPty(
      recodeBin,
      ['--no-tui', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 32, cols: 100 },
    );
    addCleanup(() => pty.close());

    const m0 = await pty.waitFor(/recode> /, { timeoutMs: 10_000 });
    pty.write('Start persisted thread');
    pty.sendKeys('Enter');
    const m1 = await pty.waitFor('FIRST_PERSISTED_113', { timeoutMs: 10_000, fromIndex: m0.index });
    const p1 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m1.index });

    pty.write('/handoff');
    pty.sendKeys('Enter');
    const echoed = await pty.waitFor(/\/handoff[^\n]*\r?\n/, { timeoutMs: 5_000, fromIndex: p1.index });
    const m2 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: echoed.index });
    const handoffStatus = m2.transcript.replace(/recode>\s*$/, '').trim();
    assert.ok(handoffStatus.length > 0, 'Expected status message after persisted /handoff before next recode> prompt');

    pty.write('Continue in child take');
    pty.sendKeys('Enter');
    const m3 = await pty.waitFor('SECOND_PERSISTED_113', { timeoutMs: 10_000, fromIndex: m2.index });
    await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m3.index });

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);

    const listed = await runRecodeOnce(recodeBin, ['--list-takes'], {
      cwd: sandbox.projectDir,
      env: sandbox.env,
    });
    assert.equal(listed.code, 0);
    const takeLines = listed.stdout
      .split(/\r?\n/)
      .filter((l) => l.trim().startsWith('tk_'));
    assert.ok(takeLines.length >= 2, `Expected >= 2 takes in --list-takes, got:\n${listed.stdout}`);

    const takes = querySqlite(
      sandbox.dbPath(),
      'SELECT id, kind, parent_id FROM takes ORDER BY created_ms ASC',
    );
    assert.ok(takes.length >= 2);
    const parent = takes[0];
    const splice = takes.find((row) => row.kind === 'splice');
    assert.ok(splice, `Expected TakeKind::Splice ('splice') row in takes: ${JSON.stringify(takes)}`);
    assert.equal(splice.parent_id, parent.id);
  });

  test('F11.4: /handoff emits new session_id (system/init via AgentEvent::TakeOpened)', async (t) => {
    let normalTurns = 0;
    const { recodeBin, sandbox, addCleanup } = await createAnthropicSandbox(
      t,
      'f11-4',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return { text: 'LINE_HANDOFF_SUMMARY_114' };
        }
        normalTurns += 1;
        if (normalTurns === 1) return { text: 'TURN1_114' };
        return { text: 'TURN2_114' };
      },
    );

    const client = spawnLineClient(
      recodeBin,
      ['--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Initial turn alpha');
    const init1 = await client.waitForInit(10_000);
    assert.ok(init1.data.session_id);
    await client.waitForIdle(10_000);

    client.sendUser('/handoff');
    const init2 = await client.waitForEvent(
      (e) => e.type === 'system' && e.subtype === 'init' && e.session_id !== init1.data.session_id,
      { timeoutMs: 15_000, fromIndex: init1.index + 1 },
    );
    assert.ok(init2.data.session_id && init2.data.session_id !== init1.data.session_id);
    await client.waitForIdle({ timeoutMs: 10_000, fromIndex: init2.index });

    client.sendUser('After new TakeOpened');
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    const postHandoffText = [
      ...client.events
        .filter((e) => e.index > init2.index && e.data.type === 'assistant')
        .map((e) => JSON.stringify(e.data.message?.content || [])),
      String(result.data.result || ''),
    ].join('\n');
    assert.match(
      postHandoffText,
      /TURN2_114/,
      'Expected TURN2_114 in Turn 2 assistant message or result output after /handoff',
    );
  });

  test('F11.5: continuing conversation after /handoff retains summary without old raw turn bloat', async (t) => {
    let normalTurns = 0;
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(
      t,
      'f11-5',
      (reqCtx) => {
        if (isSummaryOrCompactionRequest(reqCtx)) {
          return { text: 'HANDOFF_SUMMARY_CONTINUITY_115' };
        }
        normalTurns += 1;
        if (normalTurns === 1) return { text: 'BLOAT_RAW_OUTPUT_1_115' };
        if (normalTurns === 2) return { text: 'BLOAT_RAW_OUTPUT_2_115' };
        if (normalTurns === 3) return { text: 'NEW_THREAD_REPLY_1_115' };
        return { text: 'NEW_THREAD_REPLY_2_115' };
      },
    );

    const pty = await spawnPty(
      recodeBin,
      ['--no-tui', '--no-save', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 32, cols: 100 },
    );
    addCleanup(() => pty.close());

    const m0 = await pty.waitFor(/recode> /, { timeoutMs: 10_000 });
    pty.write('BLOAT_RAW_INPUT_1_115');
    pty.sendKeys('Enter');
    const m1 = await pty.waitFor('BLOAT_RAW_OUTPUT_1_115', { timeoutMs: 10_000, fromIndex: m0.index });
    const p1 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m1.index });

    pty.write('BLOAT_RAW_INPUT_2_115');
    pty.sendKeys('Enter');
    const m2 = await pty.waitFor('BLOAT_RAW_OUTPUT_2_115', { timeoutMs: 10_000, fromIndex: p1.index });
    const p2 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m2.index });

    pty.write('/handoff');
    pty.sendKeys('Enter');
    const echoed = await pty.waitFor(/\/handoff[^\n]*\r?\n/, { timeoutMs: 5_000, fromIndex: p2.index });
    const m3 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: echoed.index });
    const handoffStatus = m3.transcript.replace(/recode>\s*$/, '').trim();
    assert.ok(handoffStatus.length > 0, 'Expected status message after /handoff before next recode> prompt');

    pty.write('FRESH_TURN_1_115');
    pty.sendKeys('Enter');
    const m4 = await pty.waitFor('NEW_THREAD_REPLY_1_115', { timeoutMs: 10_000, fromIndex: m3.index });
    const p4 = await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m4.index });

    pty.write('FRESH_TURN_2_115');
    pty.sendKeys('Enter');
    const m5 = await pty.waitFor('NEW_THREAD_REPLY_2_115', { timeoutMs: 10_000, fromIndex: p4.index });
    await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m5.index });

    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);

    const finalMessages = JSON.stringify(server.requests[server.requests.length - 1].body.messages);
    assert.match(finalMessages, /HANDOFF_SUMMARY_CONTINUITY_115/);
    assert.match(finalMessages, /FRESH_TURN_1_115/);
    assert.match(finalMessages, /FRESH_TURN_2_115/);
    assert.doesNotMatch(finalMessages, /BLOAT_RAW_INPUT_1_115/);
    assert.doesNotMatch(finalMessages, /BLOAT_RAW_OUTPUT_2_115/);
  });
});

describe('F12: Inline @file References', () => {
  test('F12.1: @src/main.txt in user prompt expands file content into provider request', async (t) => {
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f12-1', [
      { text: 'inspected-main' },
    ]);

    sandbox.writeFile('src/main.txt', 'FN_MAIN_CONTENT_121\n');

    const res = await runRecodeOnce(
      recodeBin,
      ['--no-save', '--stream-json', '--provider', 'anthropic', '-x', 'Please inspect @src/main.txt'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(res.code, 0);
    const { parseErrors } = parseNdjsonLines(res.stdout);
    assert.equal(parseErrors.length, 0);

    assert.equal(server.requests.length, 1);
    assert.match(JSON.stringify(server.requests[0].body.messages), /FN_MAIN_CONTENT_121/);
  });

  test('F12.2: multiple @a.txt @b.txt references in one prompt expand both files', async (t) => {
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f12-2', [
      { text: 'compared-both' },
    ]);

    sandbox.writeFile('a.txt', 'CONTENT_ALPHA_122\n');
    sandbox.writeFile('b.txt', 'CONTENT_BETA_122\n');

    const res = await runRecodeOnce(
      recodeBin,
      ['--no-save', '--stream-json', '--provider', 'anthropic', '-x', 'Compare @a.txt and @b.txt'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(res.code, 0);
    assert.equal(server.requests.length, 1);
    const payload = JSON.stringify(server.requests[0].body.messages);
    assert.match(payload, /CONTENT_ALPHA_122/);
    assert.match(payload, /CONTENT_BETA_122/);
  });

  test('F12.3: trailing punctuation after @a.txt is stripped and resolves file', async (t) => {
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f12-3', [
      { text: 'punctuation-handled' },
    ]);

    sandbox.writeFile('a.txt', 'PUNCT_STRIPPED_CONTENT_123\n');

    const res = await runRecodeOnce(
      recodeBin,
      ['--no-save', '--stream-json', '--provider', 'anthropic', '-x', 'Look at @a.txt, please.'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(res.code, 0);
    assert.equal(server.requests.length, 1);
    assert.match(JSON.stringify(server.requests[0].body.messages), /PUNCT_STRIPPED_CONTENT_123/);
  });

  test('F12.4: @dir/sub.txt works in both -x --stream-json and interactive REPL (--no-tui)', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f12-4', [
      { text: 'CLI_REPLY_124' },
      { text: 'REPL_REPLY_124' },
    ]);

    sandbox.writeFile('dir/sub.txt', 'BOTH_MODES_CONTENT_124\n');

    const res = await runRecodeOnce(
      recodeBin,
      ['--no-save', '--stream-json', '--provider', 'anthropic', '-x', 'Read @dir/sub.txt'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(res.code, 0);
    assert.match(JSON.stringify(server.requests[0].body.messages), /BOTH_MODES_CONTENT_124/);

    const pty = await spawnPty(
      recodeBin,
      ['--no-tui', '--no-save', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 32, cols: 100 },
    );
    addCleanup(() => pty.close());

    const m0 = await pty.waitFor(/recode> /, { timeoutMs: 10_000 });
    pty.write('Check @dir/sub.txt');
    pty.sendKeys('Enter');
    const m1 = await pty.waitFor('REPL_REPLY_124', { timeoutMs: 10_000, fromIndex: m0.index });
    await pty.waitFor(/recode> /, { timeoutMs: 10_000, fromIndex: m1.index });
    pty.write('/quit');
    pty.sendKeys('Enter');
    const exit = await pty.waitForExit(10_000);
    assert.equal(exit.code, 0);

    assert.equal(server.requests.length, 2);
    assert.match(JSON.stringify(server.requests[1].body.messages), /BOTH_MODES_CONTENT_124/);
  });

  test('F12.5: @image.png attaches PNG image cleanly into provider request', async (t) => {
    const pngBytes = makeMinimalPng([40, 80, 120, 255]);
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f12-5', [
      { text: 'described-png' },
    ]);

    sandbox.writeFile('image.png', pngBytes);

    const res = await runRecodeOnce(
      recodeBin,
      ['--no-save', '--stream-json', '--provider', 'anthropic', '-x', 'Describe @image.png'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(res.code, 0);
    assert.equal(server.requests.length, 1);

    const images = extractImageBlocksFromRequest(server.requests[0]);
    assert.ok(images.length >= 1, 'Expected @image.png to attach an image block in provider request');
    assert.equal(images[0].source.type, 'base64');
    assert.equal(images[0].source.media_type, 'image/png');
    assert.ok(Buffer.from(images[0].source.data, 'base64').equals(pngBytes));
  });
});

describe('F13: Nested AGENTS.md Auto-Loading', () => {
  test('F13.1: root AGENTS.md and ancestor AGENTS.md load at startup in initial request', async (t) => {
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f13-1', [
      { text: 'loaded-ancestors' },
    ]);

    const subprojDir = path.join(sandbox.homeDir, 'workspace', 'subproj');
    writeAgentsTree(sandbox.homeDir, {
      'AGENTS.md': 'HOME_ANCESTOR_RULE_131\n',
      'workspace/AGENTS.md': 'WORKSPACE_ANCESTOR_RULE_131\n',
      'workspace/subproj/AGENTS.md': 'PROJECT_ROOT_RULE_131\n',
    });

    const res = await runRecodeOnce(
      recodeBin,
      ['--no-save', '--stream-json', '--provider', 'anthropic', '-x', 'Say hi'],
      { cwd: subprojDir, env: sandbox.env },
    );
    assert.equal(res.code, 0);
    assert.equal(server.requests.length, 1);

    const bodyStr = JSON.stringify(server.requests[0].body);
    assert.match(bodyStr, /HOME_ANCESTOR_RULE_131/);
    assert.match(bodyStr, /WORKSPACE_ANCESTOR_RULE_131/);
    assert.match(bodyStr, /PROJECT_ROOT_RULE_131/);
  });

  test('F13.2: subdirectory sub/AGENTS.md stays unloaded until sub/file.txt is read, then injects in next request', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f13-2', [
      { toolCalls: [{ id: 'tc_sub_read', name: 'read_file', input: { path: 'sub/file.txt' } }] },
      { text: 'sub-guidance-loaded' },
    ]);

    writeAgentsTree(sandbox.projectDir, {
      'AGENTS.md': 'ROOT_CHART_132\n',
      'sub/AGENTS.md': 'SUB_LAZY_CHART_132\n',
      'sub/file.txt': 'sub file body\n',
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
    const req0 = JSON.stringify(server.requests[0].body);
    const req1 = JSON.stringify(server.requests[1].body);
    assert.match(req0, /ROOT_CHART_132/);
    assert.doesNotMatch(req0, /SUB_LAZY_CHART_132/);
    assert.match(req1, /SUB_LAZY_CHART_132/);
  });

  test('F13.3: AGENT.md and CLAUDE.md fallback filenames load when AGENTS.md is absent', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f13-3', [
      { toolCalls: [{ id: 'tc_read_sub', name: 'read_file', input: { path: 'sub/code.txt' } }] },
      { text: 'fallbacks-loaded' },
    ]);

    writeAgentsTree(sandbox.projectDir, {
      'AGENT.md': 'FALLBACK_AGENT_MD_133\n',
      'sub/CLAUDE.md': 'FALLBACK_CLAUDE_MD_133\n',
      'sub/code.txt': 'code body\n',
    });

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read sub/code.txt');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(server.requests.length, 2);
    assert.match(JSON.stringify(server.requests[0].body), /FALLBACK_AGENT_MD_133/);
    assert.doesNotMatch(JSON.stringify(server.requests[0].body), /FALLBACK_CLAUDE_MD_133/);
    assert.match(JSON.stringify(server.requests[1].body), /FALLBACK_CLAUDE_MD_133/);
  });

  test('F13.4: @mention with YAML globs frontmatter activates lazily on matching file read', async (t) => {
    const { recodeBin, sandbox, server, addCleanup } = await createAnthropicSandbox(t, 'f13-4', [
      { toolCalls: [{ id: 'tc_readme', name: 'read_file', input: { path: 'README.md' } }] },
      { toolCalls: [{ id: 'tc_rust', name: 'read_file', input: { path: 'src/lib.rs' } }] },
      { text: 'glob-chart-activated' },
    ]);

    writeAgentsTree(sandbox.projectDir, {
      'AGENTS.md': 'Root rules. See @rules/rust.md for Rust.\n',
      'rules/rust.md': '---\nglobs:\n  - "**/*.rs"\n---\nRUST_GLOB_CHART_RULE_134\n',
      'README.md': 'readme text\n',
      'src/lib.rs': 'pub fn hello() {}\n',
    });

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--provider', 'anthropic'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    addCleanup(() => client.close());

    client.sendUser('Read README.md then src/lib.rs');
    await client.waitForInit(10_000);
    client.sendShutdownAfterTurn();
    const result = await client.waitForResult(15_000);
    assert.equal(result.data.subtype, 'success');
    await client.waitForExit(10_000);

    assert.equal(server.requests.length, 3);
    assert.doesNotMatch(JSON.stringify(server.requests[0].body), /RUST_GLOB_CHART_RULE_134/);
    assert.doesNotMatch(JSON.stringify(server.requests[1].body), /RUST_GLOB_CHART_RULE_134/);
    assert.match(JSON.stringify(server.requests[2].body), /RUST_GLOB_CHART_RULE_134/);
  });

  test('F13.5: --resume <TAKE_ID> replays prior reads so activated nested charts persist', async (t) => {
    const { recodeBin, sandbox, server } = await createAnthropicSandbox(t, 'f13-5', [
      { toolCalls: [{ id: 'tc_s1_read', name: 'read_file', input: { path: 'sub/data.txt' } }] },
      { text: 'session1-done' },
      { text: 'session2-resumed' },
    ]);

    writeAgentsTree(sandbox.projectDir, {
      'AGENTS.md': 'ROOT_CHART_135\n',
      'sub/AGENTS.md': 'SUB_PERSIST_135\n',
      'sub/data.txt': 'data-135\n',
    });

    const s1 = await runRecodeOnce(
      recodeBin,
      ['--stream-json', '--provider', 'anthropic', '-x', 'Read sub/data.txt'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(s1.code, 0);
    const { events } = parseNdjsonLines(s1.stdout);
    const initEvt = events.find((e) => e.type === 'system' && e.subtype === 'init');
    const takeId = initEvt?.session_id;
    assert.ok(takeId && takeId.startsWith('tk_'), 'Expected persisted session_id from session 1');

    const s2 = await runRecodeOnce(
      recodeBin,
      ['--resume', takeId, '--stream-json', '--provider', 'anthropic', '-x', 'Continue work'],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );
    assert.equal(s2.code, 0);

    assert.equal(server.requests.length, 3);
    assert.match(JSON.stringify(server.requests[2].body), /SUB_PERSIST_135/);
  });
});
