import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import test from 'node:test';

import { cargoCheck, cargoRun } from './lib/cargo_driver.mjs';
import { launchCdpBrowser } from './lib/cdp_driver.mjs';
import { REPO_ROOT, createSandbox, needsCargo, needsChrome, resolveRecodeBin } from './lib/env.mjs';
import {
  SYNTHETIC_SECRETS,
  makeMinimalGif,
  makeMinimalJpeg,
  makeMinimalPdf,
  makeMinimalPng,
  makeMinimalWebp,
  makeNonImageBinary,
  writeAgentsTree,
} from './lib/fixtures.mjs';
import { spawnLineClient } from './lib/line_client.mjs';
import {
  createChunkGate,
  startMockAnthropicServer,
  startMockOpenAiResponsesServer,
} from './lib/mock_providers.mjs';
import { spawnPty, stripAnsi } from './lib/pty_driver.mjs';

test('env.mjs: creates isolated sandbox, strips provider keys, and resolves recode binary', async () => {
  const prevAnthropic = process.env.ANTHROPIC_API_KEY;
  const prevOpenAi = process.env.OPENAI_API_KEY;
  const prevModel = process.env.RECODE_MODEL;
  const prevBase = process.env.ANTHROPIC_BASE_URL;

  process.env.ANTHROPIC_API_KEY = 'sk-ant-leak-should-be-stripped-0123456789';
  process.env.OPENAI_API_KEY = 'sk-openai-leak-should-be-stripped-0123456789';
  process.env.RECODE_MODEL = 'should-be-stripped';
  process.env.ANTHROPIC_BASE_URL = 'http://127.0.0.1:9999';

  let sandbox;
  let liveSandbox;
  try {
    sandbox = createSandbox({ name: 'env-test' });
    assert.ok(fs.existsSync(sandbox.root));
    assert.ok(fs.existsSync(sandbox.projectDir));
    assert.ok(fs.existsSync(path.join(sandbox.recodeHomeDir, 'data')));
    assert.equal(sandbox.env.HOME, sandbox.homeDir);
    assert.equal(sandbox.env.RECODE_HOME, sandbox.recodeHomeDir);
    assert.equal(sandbox.env.ANTHROPIC_API_KEY, undefined);
    assert.equal(sandbox.env.OPENAI_API_KEY, undefined);
    assert.equal(sandbox.env.RECODE_MODEL, undefined);
    assert.equal(sandbox.env.ANTHROPIC_BASE_URL, undefined);

    sandbox.writeFile('nested/hello.txt', 'world');
    assert.equal(sandbox.exists('nested/hello.txt'), true);
    assert.equal(sandbox.readFile('nested/hello.txt'), 'world');
    assert.equal(sandbox.dbPath(), path.join(sandbox.recodeHomeDir, 'data', 'recode.db'));

    liveSandbox = createSandbox({ name: 'env-live-test', preserveLiveKeys: true });
    assert.equal(
      liveSandbox.env.ANTHROPIC_API_KEY,
      'sk-ant-leak-should-be-stripped-0123456789',
    );
    assert.equal(
      liveSandbox.env.OPENAI_API_KEY,
      'sk-openai-leak-should-be-stripped-0123456789',
    );
    assert.equal(liveSandbox.env.RECODE_MODEL, undefined);
    assert.equal(liveSandbox.env.ANTHROPIC_BASE_URL, undefined);

    const recodeBin = await resolveRecodeBin();
    assert.ok(fs.existsSync(recodeBin), `Expected recode binary at ${recodeBin}`);
  } finally {
    if (prevAnthropic === undefined) delete process.env.ANTHROPIC_API_KEY;
    else process.env.ANTHROPIC_API_KEY = prevAnthropic;
    if (prevOpenAi === undefined) delete process.env.OPENAI_API_KEY;
    else process.env.OPENAI_API_KEY = prevOpenAi;
    if (prevModel === undefined) delete process.env.RECODE_MODEL;
    else process.env.RECODE_MODEL = prevModel;
    if (prevBase === undefined) delete process.env.ANTHROPIC_BASE_URL;
    else process.env.ANTHROPIC_BASE_URL = prevBase;

    const rootA = sandbox?.root;
    const rootB = liveSandbox?.root;
    sandbox?.cleanup();
    liveSandbox?.cleanup();
    if (rootA) assert.equal(fs.existsSync(rootA), false);
    if (rootB) assert.equal(fs.existsSync(rootB), false);
  }
});

test('fixtures.mjs: generates valid PNG/JPEG/GIF/WebP/PDF bytes, synthetic tokens, and AGENTS.md trees', () => {
  const png = makeMinimalPng();
  assert.deepEqual(png.subarray(0, 8), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));
  assert.equal(png.subarray(12, 16).toString('ascii'), 'IHDR');
  assert.equal(png.subarray(png.length - 8, png.length - 4).toString('ascii'), 'IEND');

  const jpeg = makeMinimalJpeg();
  assert.deepEqual(jpeg.subarray(0, 2), Buffer.from([0xff, 0xd8]));
  assert.equal(jpeg.subarray(6, 10).toString('ascii'), 'JFIF');
  assert.deepEqual(jpeg.subarray(jpeg.length - 2), Buffer.from([0xff, 0xd9]));

  const gif = makeMinimalGif();
  assert.equal(gif.subarray(0, 6).toString('ascii'), 'GIF89a');
  assert.equal(gif[gif.length - 1], 0x3b);

  const webp = makeMinimalWebp();
  assert.equal(webp.subarray(0, 4).toString('ascii'), 'RIFF');
  assert.equal(webp.subarray(8, 16).toString('ascii'), 'WEBPVP8L');

  const pdf = makeMinimalPdf('Test (PDF) \\ Content');
  const pdfText = pdf.toString('utf8');
  assert.ok(pdfText.startsWith('%PDF-1.4\n'));
  assert.ok(pdfText.endsWith('%%EOF\n'));
  const startxrefMatch = pdfText.match(/startxref\n(\d+)\n%%EOF/);
  assert.ok(startxrefMatch);
  const xrefPos = Number(startxrefMatch[1]);
  assert.equal(pdfText.slice(xrefPos, xrefPos + 4), 'xref');

  const nonImg = makeNonImageBinary();
  assert.deepEqual(nonImg.subarray(0, 4), Buffer.from([0x7f, 0x45, 0x4c, 0x46]));

  assert.match(SYNTHETIC_SECRETS.providerApiKey, /^sk-[A-Za-z0-9_-]{20,}$/);
  assert.match(SYNTHETIC_SECRETS.githubToken, /^ghp_[A-Za-z0-9]{36,}$/);
  assert.match(SYNTHETIC_SECRETS.awsAccessKeyId, /^AKIA[0-9A-Z]{16}$/);
  assert.match(SYNTHETIC_SECRETS.googleApiKey, /^AIza[0-9A-Za-z_-]{35}$/);
  assert.match(SYNTHETIC_SECRETS.jwt, /^eyJ[A-Za-z0-9_-]{8,}\.eyJ/);

  const sandbox = createSandbox({ name: 'fixtures-tree' });
  try {
    const paths = writeAgentsTree(sandbox.projectDir, {
      'AGENTS.md': 'Root rule\n',
      'sub/AGENTS.md': 'Sub rule\n',
      'sub/file.txt': 'content\n',
    });
    assert.equal(paths.length, 3);
    assert.equal(sandbox.readFile('sub/AGENTS.md'), 'Sub rule\n');
  } finally {
    sandbox.cleanup();
  }
});

test('mock_providers.mjs: Anthropic SSE chunk gating, header/body capture, and HTTP error simulation', async () => {
  const gate = createChunkGate({ initiallyOpen: 3 }); // frames 0,1,2 open -> 1st text delta arrives; 2nd delta blocks at index 3
  const server = await startMockAnthropicServer([
    {
      model: 'claude-sonnet-5-5',
      blocks: [
        { type: 'text', deltas: ['Hello ', 'world!'] },
      ],
      gate,
    },
    {
      status: 429,
      shouldRetry: false,
      retryAfterMs: 250,
      message: 'Rate limited in mock test',
      details: { error_code: 'rate_limit_exceeded' },
    },
    {
      status: 529,
      shouldRetry: false,
      message: 'Overloaded in mock test',
    },
  ]);

  try {
    // 1. Streaming SSE with chunk gate proving incremental arrival BEFORE message_stop.
    const sseResp = await fetch(`${server.baseUrl}/v1/messages`, {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        'anthropic-version': '2026-10-21',
        'x-api-key': 'sk-ant-test-key',
      },
      body: JSON.stringify({
        model: 'claude-sonnet-5-5',
        max_tokens: 1024,
        stream: true,
        thinking: { type: 'adaptive', display: 'summarized' },
        messages: [{ role: 'user', content: 'Hi' }],
      }),
    });
    assert.equal(sseResp.status, 200);
    assert.equal(server.requests.length, 1);
    assert.equal(server.requests[0].headers['anthropic-version'], '2026-10-21');
    assert.equal(server.requests[0].headers['x-api-key'], 'sk-ant-test-key');
    assert.equal(server.requests[0].body.thinking.type, 'adaptive');

    const reader = sseResp.body.getReader();
    const decoder = new TextDecoder();
    let received = '';

    await gate.waitUntilBlocked(3);
    // Read currently flushed chunks without blocking forever on gated chunk 3.
    while (!received.includes('Hello ')) {
      const { value, done } = await reader.read();
      assert.equal(done, false);
      received += decoder.decode(value, { stream: true });
    }
    assert.ok(received.includes('message_start'));
    assert.ok(received.includes('Hello '));
    assert.equal(received.includes('world!'), false, 'Chunk 2 must not arrive before gate release');
    assert.equal(received.includes('message_stop'), false, 'message_stop must not arrive before gate release');

    gate.releaseAll();
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      received += decoder.decode(value, { stream: true });
    }
    assert.ok(received.includes('world!'));
    assert.ok(received.includes('message_stop'));

    // 2. HTTP 429 error simulation
    const err429 = await fetch(`${server.baseUrl}/v1/messages`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ model: 'claude-sonnet-5-5', messages: [] }),
    });
    assert.equal(err429.status, 429);
    assert.equal(err429.headers.get('x-should-retry'), 'false');
    assert.equal(err429.headers.get('retry-after-ms'), '250');
    const json429 = await err429.json();
    assert.equal(json429.error.type, 'rate_limit_error');
    assert.equal(json429.error.details.error_code, 'rate_limit_exceeded');

    // 3. HTTP 529 error simulation
    const err529 = await fetch(`${server.baseUrl}/v1/messages`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ model: 'claude-sonnet-5-5', messages: [] }),
    });
    assert.equal(err529.status, 529);
    const json529 = await err529.json();
    assert.equal(json529.error.type, 'overloaded_error');
  } finally {
    await server.close();
  }
});

test('mock_providers.mjs: OpenAI Responses SSE gating, buffered JSON, chat completions, and errors', async () => {
  const gate = createChunkGate({ initiallyOpen: 4 }); // created(0), item.added(1), part.added(2), delta1(3)
  const server = await startMockOpenAiResponsesServer([
    {
      model: 'gpt-5',
      textDeltas: ['Alpha ', 'Beta'],
      gate,
      usage: { input_tokens: 40, input_tokens_details: { cached_tokens: 0 }, output_tokens: 10 },
    },
    {
      model: 'gpt-5',
      text: 'Buffered reply',
      toolCalls: [{ name: 'read_file', input: { path: 'README.md' } }],
    },
    {
      model: 'gpt-5',
      text: 'Chat completion reply',
    },
    {
      status: 400,
      message: 'Bad request simulation',
    },
  ]);

  try {
    // 1. Streaming /v1/responses
    const sseResp = await fetch(`${server.baseUrl}/v1/responses`, {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        authorization: 'Bearer sk-openai-test-token',
      },
      body: JSON.stringify({
        model: 'gpt-5',
        stream: true,
        reasoning: { effort: 'medium', summary: 'auto' },
        tools: [{ type: 'web_search' }],
        input: [{ role: 'user', content: 'Stream please' }],
      }),
    });
    assert.equal(sseResp.status, 200);
    assert.equal(server.requests[0].headers.authorization, 'Bearer sk-openai-test-token');
    assert.equal(server.requests[0].body.tools[0].type, 'web_search');

    const reader = sseResp.body.getReader();
    const decoder = new TextDecoder();
    let sseText = '';

    await gate.waitUntilBlocked(4);
    while (!sseText.includes('Alpha ')) {
      const { value, done } = await reader.read();
      assert.equal(done, false);
      sseText += decoder.decode(value, { stream: true });
    }
    assert.ok(sseText.includes('response.created'));
    assert.ok(sseText.includes('Alpha '));
    assert.equal(sseText.includes('Beta'), false, 'Delta 2 must wait for gate release');
    assert.equal(sseText.includes('response.completed'), false);

    gate.releaseAll();
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      sseText += decoder.decode(value, { stream: true });
    }
    assert.ok(sseText.includes('Beta'));
    assert.ok(sseText.includes('response.completed'));
    assert.ok(sseText.includes('"cached_tokens":0'));

    // 2. Buffered /v1/responses (stream: false)
    const jsonResp = await fetch(`${server.baseUrl}/v1/responses`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ model: 'gpt-5', stream: false, input: 'Buffered' }),
    });
    assert.equal(jsonResp.status, 200);
    const jsonBody = await jsonResp.json();
    assert.equal(jsonBody.status, 'completed');
    assert.equal(jsonBody.output[0].content[0].type, 'output_text');
    assert.equal(jsonBody.output[0].content[0].text, 'Buffered reply');
    assert.equal(jsonBody.output[1].type, 'function_call');
    assert.equal(jsonBody.usage.input_tokens_details.cached_tokens, 0);

    // 3. /v1/chat/completions
    const chatResp = await fetch(`${server.baseUrl}/v1/chat/completions`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ model: 'gpt-5', messages: [{ role: 'user', content: 'Hi' }] }),
    });
    assert.equal(chatResp.status, 200);
    const chatBody = await chatResp.json();
    assert.equal(chatBody.choices[0].message.content, 'Chat completion reply');
    assert.equal(chatBody.usage.prompt_tokens_details.cached_tokens, 0);

    // 4. Error simulation
    const errResp = await fetch(`${server.baseUrl}/v1/responses`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ model: 'gpt-5', input: 'fail' }),
    });
    assert.equal(errResp.status, 400);
    const errBody = await errResp.json();
    assert.equal(errBody.error.type, 'invalid_request_error');
  } finally {
    await server.close();
  }
});

test('line_client.mjs: live bidirectional recode-line@v1 session (user, ask/answer, cut, shutdown)', async () => {
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'line-client' });

  try {
    // 1. Happy path: user -> ask_choice -> answer -> assistant -> idle -> shutdown
    const scriptPath = path.join(sandbox.root, 'mock-live.json');
    fs.writeFileSync(
      scriptPath,
      JSON.stringify({
        format: 'recode-mock@v1',
        steps: [
          {
            tool_calls: [
              {
                name: 'ask_choice',
                input: {
                  question: 'Select target?',
                  options: ['Alpha', 'Beta'],
                  allow_other: false,
                },
              },
            ],
          },
          { text: 'Confirmed Alpha.' },
        ],
      }),
    );

    const client = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--mock', scriptPath],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );

    try {
      // --live-input reads first user line before emitting system/init
      client.sendUser('Begin interactive choice');
      const init = await client.waitForInit(10_000);
      assert.equal(init.data.protocol, 'recode-line@v1');

      const ask = await client.waitForSubtype('ask', 10_000);
      assert.equal(ask.data.question.kind, 'choice');
      assert.ok(ask.receivedAtMs >= init.receivedAtMs);

      client.sendAnswer(ask.data.id, { value: 'Alpha' });
      const askClosed = await client.waitForSubtype('ask_closed', 10_000);
      assert.equal(askClosed.data.id, ask.data.id);

      const assistant = await client.waitForEvent(
        (e) => e.type === 'assistant',
        { timeoutMs: 10_000, fromIndex: askClosed.index + 1 },
      );
      assert.ok(JSON.stringify(assistant.data).includes('Confirmed Alpha.'));

      const idle = await client.waitForIdle(10_000);
      assert.ok(idle.receivedAtMs >= assistant.receivedAtMs);

      client.sendShutdown();
      const result = await client.waitForResult(10_000);
      assert.equal(result.data.subtype, 'success');
      assert.equal(result.data.result, 'Confirmed Alpha.');

      const exit = await client.waitForExit(10_000);
      assert.equal(exit.code, 0);
    } finally {
      await client.close();
    }

    // 2. Cut mid-turn interrupts delayed mock step cleanly
    const cutScriptPath = path.join(sandbox.root, 'mock-cut.json');
    fs.writeFileSync(
      cutScriptPath,
      JSON.stringify({
        format: 'recode-mock@v1',
        steps: [
          {
            delay_ms: 10_000,
            text: 'Should be cancelled before finishing',
          },
        ],
      }),
    );

    const cutClient = spawnLineClient(
      recodeBin,
      ['--no-save', '--stream-json', '--live-input', '--mock', cutScriptPath],
      { cwd: sandbox.projectDir, env: sandbox.env },
    );

    try {
      cutClient.sendUser('Cancel me');
      await cutClient.waitForInit(10_000);
      cutClient.sendCut();
      const result = await cutClient.waitForResult(10_000);
      assert.equal(result.data.subtype, 'error_cancelled');
      const exit = await cutClient.waitForExit(10_000);
      assert.notEqual(exit.code, 0);
    } finally {
      await cutClient.close();
    }
  } finally {
    sandbox.cleanup();
  }
});

test('pty_driver.mjs: real PTY isatty, resize(rows, cols) SIGWINCH, and interactive recode /quit', async () => {
  const recodeBin = await resolveRecodeBin();
  const sandbox = createSandbox({ name: 'pty-driver' });

  try {
    // 1. Verify real PTY tty detection and TIOCSWINSZ resize + SIGWINCH
    const pyScript = `
import os, signal, sys, time
print(f"ISATTY={os.isatty(1)}", flush=True)
sz = os.get_terminal_size(1)
print(f"SIZE1={sz.lines}x{sz.columns}", flush=True)
got_winch = False
def on_winch(signum, frame):
    global got_winch
    got_winch = True
signal.signal(signal.SIGWINCH, on_winch)
deadline = time.monotonic() + 5.0
while not got_winch and time.monotonic() < deadline:
    time.sleep(0.02)
sz2 = os.get_terminal_size(1)
print(f"WINCH={got_winch} SIZE2={sz2.lines}x{sz2.columns}", flush=True)
`;
    const ptyTest = await spawnPty(
      'python3',
      ['-c', pyScript],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 32, cols: 100 },
    );
    try {
      await ptyTest.waitFor('ISATTY=True', { timeoutMs: 5000 });
      await ptyTest.waitFor('SIZE1=32x100', { timeoutMs: 5000 });
      ptyTest.resize(40, 120);
      await ptyTest.waitFor('WINCH=True SIZE2=40x120', { timeoutMs: 5000 });
      const exit = await ptyTest.waitForExit(5000);
      assert.equal(exit.code, 0);
    } finally {
      await ptyTest.close();
    }

    // Verify stripAnsi helper
    assert.equal(stripAnsi('\x1b[32mgreen\x1b[0m text\x1b]0;title\x07'), 'green text');

    // 2. Interactive recode --no-save --mock session via real PTY
    const mockScript = path.join(sandbox.root, 'pty-mock.json');
    fs.writeFileSync(
      mockScript,
      JSON.stringify({
        format: 'recode-mock@v1',
        steps: [{ text: 'PTY_MOCK_OK' }],
      }),
    );

    const recodePty = await spawnPty(
      recodeBin,
      ['--no-tui', '--no-save', '--mock', mockScript],
      { cwd: sandbox.projectDir, env: sandbox.env, rows: 30, cols: 100 },
    );
    try {
      const m1 = await recodePty.waitFor('recode> ', { timeoutMs: 10_000 });
      recodePty.write('Say hello');
      recodePty.sendKeys('Enter');
      const m2 = await recodePty.waitFor('PTY_MOCK_OK', { timeoutMs: 10_000, fromIndex: m1.index });
      await recodePty.waitFor('recode> ', { timeoutMs: 10_000, fromIndex: m2.index });
      recodePty.write('/quit');
      recodePty.sendKeys('Enter');
      const exit = await recodePty.waitForExit(10_000);
      assert.equal(exit.code, 0);
    } finally {
      await recodePty.close();
    }
  } finally {
    sandbox.cleanup();
  }
});

test('cdp_driver.mjs: goto, evalJs, type, click, reload, waitFor, overflow, getErrors, fixture image decode, and clean close', { skip: needsChrome() }, async () => {
  const pngUrl = `data:image/png;base64,${makeMinimalPng().toString('base64')}`;
  const jpegUrl = `data:image/jpeg;base64,${makeMinimalJpeg().toString('base64')}`;
  const gifUrl = `data:image/gif;base64,${makeMinimalGif().toString('base64')}`;
  const webpUrl = `data:image/webp;base64,${makeMinimalWebp().toString('base64')}`;

  const html = `<!doctype html>
<html>
  <head><meta charset="utf-8"><title>CDP Harness</title></head>
  <body style="margin:0;padding:16px;">
    <input id="name-input" type="text" />
    <button id="apply-btn">Apply</button>
    <button id="err-btn">Trigger Error</button>
    <div id="output">initial</div>
    <div id="wide-toggle" style="width:100px;height:10px;"></div>
    <script>
      document.getElementById('apply-btn').addEventListener('click', () => {
        const val = document.getElementById('name-input').value;
        setTimeout(() => {
          document.getElementById('output').textContent = 'greet:' + val;
        }, 25);
      });
      document.getElementById('err-btn').addEventListener('click', () => {
        console.error('intentional console error');
        setTimeout(() => {
          throw new Error('intentional uncaught error');
        }, 10);
      });
    </script>
  </body>
</html>`;

  const server = http.createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(html);
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));

  try {
    const { port } = server.address();
    const url = `http://127.0.0.1:${port}/`;

    const browser = await launchCdpBrowser({ viewport: { width: 1024, height: 768 } });
    const userDataDir = browser.userDataDir;

    try {
      await browser.goto(url);
      assert.equal(await browser.evalJs('document.title'), 'CDP Harness');
      assert.equal(await browser.checkLayoutNoHorizontalOverflow(), true);

      await browser.type('#name-input', 'Recodeing');
      await browser.click('#apply-btn');
      await browser.waitFor(() => document.getElementById('output')?.textContent === 'greet:Recodeing');
      assert.equal(await browser.evalJs('document.getElementById("output").textContent'), 'greet:Recodeing');

      await browser.reload();
      assert.equal(await browser.evalJs('document.getElementById("output").textContent'), 'initial');

      // Verify overflow detection works
      await browser.evalJs('document.getElementById("wide-toggle").style.width = "3000px"');
      assert.equal(await browser.checkLayoutNoHorizontalOverflow(), false);
      await browser.evalJs('document.getElementById("wide-toggle").style.width = "100px"');
      assert.equal(await browser.checkLayoutNoHorizontalOverflow(), true);

      // Verify Chrome decodes all 4 generated image fixtures cleanly
      const imageDims = await browser.evalJs(`Promise.all(${JSON.stringify([pngUrl, jpegUrl, gifUrl, webpUrl])}.map((src) => new Promise((resolve, reject) => {
        const img = new Image();
        img.onload = () => resolve({ w: img.naturalWidth, h: img.naturalHeight });
        img.onerror = () => reject(new Error('Failed to decode ' + src.slice(0, 30)));
        img.src = src;
      })))`);
      assert.deepEqual(imageDims, [
        { w: 1, h: 1 },
        { w: 1, h: 1 },
        { w: 1, h: 1 },
        { w: 1, h: 1 },
      ]);

      // Verify error capture (poll deterministically instead of fixed sleep)
      await browser.click('#err-btn');
      const errDeadline = Date.now() + 2000;
      while (browser.getErrors().length < 2 && Date.now() < errDeadline) {
        await new Promise((r) => setTimeout(r, 20));
      }
      const errors = browser.getErrors();
      assert.ok(errors.some((e) => e.message.includes('intentional console error')), JSON.stringify(errors));
      assert.ok(errors.some((e) => e.message.includes('intentional uncaught error')), JSON.stringify(errors));
    } finally {
      await browser.close();
    }

    assert.equal(fs.existsSync(userDataDir), false, 'userDataDir must be cleanly removed after close()');
  } finally {
    server.closeAllConnections?.();
    await new Promise((resolve) => server.close(() => resolve()));
  }
});

test('cargo_driver.mjs: serialized cargo metadata and check execution with timestamped logs', { skip: needsCargo() }, async () => {
  const [metaRes, checkRes] = await Promise.all([
    cargoRun({ args: ['metadata', '--no-deps', '--format-version', '1'], cwd: REPO_ROOT }),
    cargoCheck({ pkg: 'recode-core', cwd: REPO_ROOT, messageFormat: 'json' }),
  ]);

  assert.equal(metaRes.ok, true);
  assert.equal(metaRes.code, 0);
  const meta = JSON.parse(metaRes.stdout);
  assert.ok(Array.isArray(meta.packages));
  assert.ok(meta.packages.some((p) => p.name === 'recode-core'));

  assert.equal(checkRes.ok, true);
  assert.equal(checkRes.code, 0);
  assert.match(checkRes.startedAt, /^\d{4}-\d{2}-\d{2}T/);
  assert.ok(checkRes.log.includes('cargo check -p recode-core'));
});

test('run.mjs: CLI flag validation and --harness subprocess execution', async () => {
  const runMjs = path.join(REPO_ROOT, 'tests', 'e2e', 'run.mjs');

  const execNode = (args, extraEnv = {}) =>
    new Promise((resolve, reject) => {
      const childEnv = { ...process.env, ...extraEnv };
      delete childEnv.NODE_TEST_CONTEXT;
      const child = spawn(process.execPath, [runMjs, ...args], {
        cwd: REPO_ROOT,
        env: childEnv,
        stdio: ['ignore', 'pipe', 'pipe'],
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
    });

  const helpRes = await execNode(['--help']);
  assert.equal(helpRes.code, 0);
  assert.ok(helpRes.stdout.includes('--tier'));
  assert.ok(helpRes.stdout.includes('--harness'));

  const badTierRes = await execNode(['--tier', '9']);
  assert.notEqual(badTierRes.code, 0);
  assert.ok(badTierRes.stderr.includes('Invalid tier'));

  const emptyTierRes = await execNode(['--tier', ',']);
  assert.equal(emptyTierRes.code, 2);
  assert.ok(emptyTierRes.stderr.includes('empty token'));

  const emptyFeatureRes = await execNode(['--feature', ',']);
  assert.equal(emptyFeatureRes.code, 2);
  assert.ok(emptyFeatureRes.stderr.includes('empty token'));

  const badFlagRes = await execNode(['--not-a-real-flag']);
  assert.notEqual(badFlagRes.code, 0);

  if (!process.env.RECODE_E2E_HARNESS_SUBPROCESS) {
    const harnessRes = await execNode(['--harness', '--reporter', 'tap'], {
      RECODE_E2E_HARNESS_SUBPROCESS: '1',
    });
    assert.equal(
      harnessRes.code,
      0,
      `run.mjs --harness failed:\nstdout:\n${harnessRes.stdout}\nstderr:\n${harnessRes.stderr}`,
    );
    assert.ok(harnessRes.stderr.includes('=== Recodeing E2E Summary ==='));
  }
});

test('regression: line_client.mjs handles split multi-byte UTF-8 and sync predicate throws', async () => {
  const client = spawnLineClient(process.execPath, [
    '-e',
    [
      'const buf = Buffer.from(JSON.stringify({ type: "system", subtype: "notice", text: "Emoji 🚀 and CJK 中文" }) + "\\n", "utf8");',
      'const splitAt = buf.indexOf(0xf0) + 2;',
      'process.stdout.write(buf.subarray(0, splitAt));',
      'setTimeout(() => { process.stdout.write(buf.subarray(splitAt)); }, 20);',
    ].join(' '),
  ]);

  try {
    const ev = await client.waitForEvent((e) => e.subtype === 'notice', 5000);
    assert.equal(ev.data.text, 'Emoji 🚀 and CJK 中文');
    assert.equal(client.parseErrors.length, 0);

    await assert.rejects(
      () =>
        client.waitForEvent(() => {
          throw new Error('sync predicate boom');
        }, 5000),
      /sync predicate boom/,
    );

    const exit = await client.waitForExit(5000);
    assert.equal(exit.code, 0);
  } finally {
    await client.close();
  }
});

test('regression: pty_driver.mjs handles split multi-byte UTF-8, fast-fails on early exit, and isolates env: {}', async () => {
  // 1. Split multi-byte UTF-8 across PTY reads
  const utf8Pty = await spawnPty(
    'python3',
    [
      '-u',
      '-c',
      "import os, time\nfor b in 'START:🚀:中:END\\n'.encode('utf-8'):\n    os.write(1, bytes([b]))\n    time.sleep(0.01)\n",
    ],
    { rows: 24, cols: 80 },
  );
  try {
    await utf8Pty.waitFor('START:🚀:中:END', { timeoutMs: 5000 });
    assert.ok(utf8Pty.read().includes('START:🚀:中:END'));
    assert.equal(utf8Pty.read().includes('\ufffd'), false);
    const exit = await utf8Pty.waitForExit(5000);
    assert.equal(exit.code, 0);
  } finally {
    await utf8Pty.close();
  }

  // 2. Fast-fail waitFor() when child exits early (< 1s instead of timing out)
  const earlyPty = await spawnPty('python3', ['-c', 'print("EARLY_DONE", flush=True)'], {
    rows: 24,
    cols: 80,
  });
  try {
    const started = performance.now();
    await assert.rejects(
      () => earlyPty.waitFor('NEVER_APPEARS', { timeoutMs: 5000 }),
      /PTY process exited/,
    );
    const elapsedMs = performance.now() - started;
    assert.ok(elapsedMs < 1000, `Expected fast failure < 1000ms, got ${elapsedMs.toFixed(1)}ms`);
  } finally {
    await earlyPty.close();
  }

  // 3. Empty env: {} isolation (zero leaked parent env vars)
  const prevSentinel = process.env.RECODE_E2E_ENV_SENTINEL;
  process.env.RECODE_E2E_ENV_SENTINEL = 'should-not-leak';
  const envPty = await spawnPty(
    process.execPath,
    ['-e', 'console.log("ENV_JSON=" + JSON.stringify(Object.keys(process.env)));'],
    { env: {}, rows: 24, cols: 80 },
  );
  try {
    await envPty.waitFor(/ENV_JSON=\[.*?\]/, { timeoutMs: 5000 });
    const exit = await envPty.waitForExit(5000);
    assert.equal(exit.code, 0);
    const match = envPty.read({ strip: true }).match(/ENV_JSON=(\[.*?\])/);
    assert.ok(match, `Expected ENV_JSON in transcript:\n${envPty.read({ strip: true })}`);
    const childKeys = JSON.parse(match[1]);
    // macOS CoreFoundation/dyld may inject __CF_USER_TEXT_ENCODING; zero parent vars may leak.
    const nonOsKeys = childKeys.filter((k) => k !== '__CF_USER_TEXT_ENCODING' && k !== 'LC_CTYPE');
    assert.deepEqual(nonOsKeys, [], `Leaked env keys: ${JSON.stringify(childKeys)}`);
  } finally {
    if (prevSentinel === undefined) delete process.env.RECODE_E2E_ENV_SENTINEL;
    else process.env.RECODE_E2E_ENV_SENTINEL = prevSentinel;
    await envPty.close();
  }
});

test('regression: mock_providers.mjs unblocks chunk gate cleanly on mid-stream client disconnect', async () => {
  const gate = createChunkGate({ initiallyOpen: 1 });
  const server = await startMockAnthropicServer([
    {
      model: 'claude-sonnet-5-5',
      blocks: [{ type: 'text', deltas: ['First', 'Second'] }],
      gate,
    },
    {
      model: 'claude-sonnet-5-5',
      blocks: [{ type: 'text', deltas: ['Recovered'] }],
    },
  ]);

  try {
    const ac = new AbortController();
    const resp1 = await fetch(`${server.baseUrl}/v1/messages`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ model: 'claude-sonnet-5-5', messages: [{ role: 'user', content: 'hi' }] }),
      signal: ac.signal,
    });
    assert.equal(resp1.status, 200);
    await gate.waitUntilBlocked(1, 3000);
    ac.abort();

    // Give the server socket close event a brief moment to clean up the aborted gate entry
    const deadline = Date.now() + 1000;
    while (gate.blockedIndices().length > 0 && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 15));
    }
    assert.deepEqual(gate.blockedIndices(), []);

    const resp2 = await fetch(`${server.baseUrl}/v1/messages`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ model: 'claude-sonnet-5-5', messages: [{ role: 'user', content: 'hi2' }] }),
    });
    assert.equal(resp2.status, 200);
    const body2 = await resp2.text();
    assert.ok(body2.includes('Recovered'));
  } finally {
    await server.close();
  }
});

test('regression: cdp_driver.mjs survives 5 consecutive rapid launch -> goto -> reload -> close cycles with zero leaks', { skip: needsChrome() }, async () => {
  const server = http.createServer((req, res) => {
    if (req.url === '/favicon.ico') {
      res.writeHead(404);
      res.end();
      return;
    }
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end('<!doctype html><html><head><title>Rapid CDP</title></head><body><div id="ok">ready</div></body></html>');
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));

  const tmpDir = os.tmpdir();
  const listCdpDirs = () =>
    new Set(fs.readdirSync(tmpDir).filter((name) => name.startsWith('recode-cdp-')));
  const beforeDirs = listCdpDirs();

  try {
    const { port } = server.address();
    const url = `http://127.0.0.1:${port}/`;

    for (let i = 0; i < 5; i += 1) {
      const browser = await launchCdpBrowser({ viewport: { width: 800, height: 600 } });
      const userDataDir = browser.userDataDir;
      try {
        await browser.goto(url);
        assert.equal(await browser.evalJs('document.getElementById("ok").textContent'), 'ready');
        await browser.reload();
        assert.equal(await browser.evalJs('document.title'), 'Rapid CDP');
      } finally {
        await browser.close();
      }
      assert.equal(
        fs.existsSync(userDataDir),
        false,
        `Cycle ${i + 1}: userDataDir leaked at ${userDataDir}`,
      );
    }
  } finally {
    server.closeAllConnections?.();
    await new Promise((resolve) => server.close(() => resolve()));
  }

  const afterDirs = listCdpDirs();
  const newlyLeaked = Array.from(afterDirs).filter((d) => !beforeDirs.has(d));
  assert.deepEqual(newlyLeaked, [], `Leaked recode-cdp-* directories: ${newlyLeaked.join(', ')}`);
});
