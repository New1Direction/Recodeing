// A model on this computer that says what the script tells it to, at a steady pace, and writes down what it was
// asked and when each piece of its answers left. It speaks the Anthropic Messages format.
import http from 'node:http';

/** This computer's clock in milliseconds, finer than Date.now(). The page has the same one. */
export const clock = () => performance.timeOrigin + performance.now();

/** The number in a citation such as (src/limit.mjs:137). Every one that the model writes is different, so the page can
 * tell which piece it is showing. */
const CITATION = /:(\d+)\)/g;

function bodyOf(request) {
  return new Promise((resolve, reject) => {
    const parts = [];
    request.on('data', (part) => parts.push(part));
    request.on('end', () => resolve(Buffer.concat(parts).toString('utf8')));
    request.on('error', reject);
  });
}

/** What the agent adds to what a person says: which guidance it read, and that a turn was stopped. */
const NOTES = /^(\[Recodeing|The person stopped this turn here)/;

/** What a person typed in a message, or null when they typed nothing in it. It can hold the results of tools too. */
export function typedText(message) {
  if (message?.role !== 'user') return null;
  if (typeof message.content === 'string') return message.content;
  const texts = message.content.filter((block) => block.type === 'text' && !NOTES.test(block.text));
  return texts.length > 0 ? texts[texts.length - 1].text : null;
}

/** What the real service refuses: a tool call without its result right after it, or a result without its call. */
function brokenAt(messages) {
  const ids = (message, type, key) =>
    (Array.isArray(message?.content) ? message.content : []).filter((block) => block.type === type).map((block) => block[key]);
  for (const [at, message] of messages.entries()) {
    const calls = message.role === 'assistant' ? ids(message, 'tool_use', 'id') : [];
    const results = ids(messages[at + 1], 'tool_result', 'tool_use_id');
    const lone = calls.find((id) => !results.includes(id)) ?? results.find((id) => !calls.includes(id));
    if (lone) return `messages.${at}: ${lone} has no ${calls.includes(lone) ? 'result' : 'call'}`;
  }
  return null;
}

/** Splits a text into pieces of about `size` characters, between words, as a model sends them. */
function pieces(text, size) {
  const found = [];
  let start = 0;
  while (start < text.length) {
    let end = Math.min(text.length, start + size);
    while (end < text.length && !/\s/.test(text[end])) end += 1;
    found.push(text.slice(start, end));
    start = end;
  }
  return found;
}

/**
 * Starts the model. `script(asked)` gets `{ first, last, steps, body }`: what the person said first and last in the
 * conversation, and how many replies the model gave since. It gives `{ think, say, call, pace, usage }`, or `{ fail }` with
 * `{ status, type, message }` to refuse the request. A conversation is known by what was said first in it.
 */
export async function startModel(script) {
  const requests = [];
  /** Requests that the real service would have refused. */
  const refused = [];
  /** When each citation left, by its number. */
  const written = new Map();
  let pauseUntil = 0;

  async function answer(request, response) {
    const raw = await bodyOf(request);
    const at = clock();
    let body;
    try {
      body = JSON.parse(raw);
    } catch {
      response.writeHead(404).end();
      return;
    }
    const broken = brokenAt(body.messages);
    if (broken) {
      refused.push(broken);
      response.writeHead(400, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ type: 'error', error: { type: 'invalid_request_error', message: broken } }));
      return;
    }
    const typed = body.messages.map(typedText);
    const lastAt = typed.findLastIndex((text) => text !== null);
    const asked = {
      first: typed.find((text) => text !== null) ?? '',
      last: typed[lastAt] ?? '',
      steps: body.messages.slice(lastAt + 1).filter((message) => message.role === 'assistant').length,
      body,
    };
    const planned = script(asked);
    const entry = {
      at, raw, headers: request.headers, first: asked.first, last: asked.last, steps: asked.steps, calls: planned.call?.length ?? 0,
      said: '', whole: planned.say ?? '', done: false, cut: false, endedAt: null,
    };
    requests.push(entry);
    if (planned.fail) {
      const { status, type, message } = planned.fail;
      Object.assign(entry, { done: true, endedAt: clock() });
      response.writeHead(status, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ type: 'error', error: { type, message } }));
      return;
    }

    let open = true;
    response.on('close', () => {
      open = false;
      if (!entry.done) {
        entry.cut = true;
        entry.endedAt = clock();
      }
    });
    const send = (type, data) => {
      if (open) response.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`);
    };
    const { size = 22, gap = 25 } = planned.pace ?? {};
    response.writeHead(200, { 'content-type': 'text/event-stream; charset=utf-8', 'cache-control': 'no-cache' });
    send('message_start', {
      message: {
        id: `msg_${requests.length}`, type: 'message', role: 'assistant', model: body.model, content: [],
        stop_reason: null, stop_sequence: null,
        usage: { input_tokens: 25, cache_creation_input_tokens: 0, cache_read_input_tokens: 0, output_tokens: 1, ...planned.usage },
      },
    });
    const thought = planned.think ? 1 : 0;
    if (thought) {
      send('content_block_start', { index: 0, content_block: { type: 'thinking', thinking: '', signature: '' } });
      send('content_block_delta', { index: 0, delta: { type: 'thinking_delta', thinking: planned.think } });
      const signature = Buffer.from(planned.think).toString('base64');
      send('content_block_delta', { index: 0, delta: { type: 'signature_delta', signature } });
      send('content_block_stop', { index: 0 });
    }
    send('content_block_start', { index: thought, content_block: { type: 'text', text: '' } });
    let next = clock();
    for (const piece of pieces(entry.whole, size)) {
      next += gap;
      const wait = Math.max(next, pauseUntil) - clock();
      if (wait > 0) await new Promise((resolve) => setTimeout(resolve, wait));
      // Behind schedule: go on from here, instead of sending what was missed in one go.
      else if (wait < -gap) next = clock();
      if (!open) return;
      send('content_block_delta', { index: thought, delta: { type: 'text_delta', text: piece } });
      const left = clock();
      const before = entry.said.length;
      entry.said += piece;
      for (const found of entry.said.slice(Math.max(0, before - 12)).matchAll(CITATION)) {
        const number = Number(found[1]);
        if (!written.has(number)) written.set(number, { at: left, entry });
      }
    }
    send('content_block_stop', { index: thought });
    (planned.call ?? []).forEach(({ name, input }, at) => {
      const index = thought + at + 1;
      const id = `toolu_${requests.length}_${index}`;
      send('content_block_start', { index, content_block: { type: 'tool_use', id, name, input: {} } });
      send('content_block_delta', { index, delta: { type: 'input_json_delta', partial_json: JSON.stringify(input) } });
      send('content_block_stop', { index });
    });
    send('message_delta', {
      delta: { stop_reason: planned.call ? 'tool_use' : 'end_turn', stop_sequence: null },
      usage: { output_tokens: Math.max(1, Math.round(entry.whole.length / 4)) },
    });
    if (!open) return;
    send('message_stop', {});
    entry.done = true;
    entry.endedAt = clock();
    response.end();
  }

  const server = http.createServer((request, response) => {
    answer(request, response).catch((error) => {
      if (!response.headersSent) response.writeHead(500);
      response.end(String(error?.message ?? error));
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const numbers = (text) => [...text.matchAll(CITATION)].map((found) => Number(found[1]));
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    requests,
    refused,
    written,
    /** The requests of one conversation, or of one message in it. */
    asked: (first, last) => requests.filter((one) => one.first === first && (last === undefined || one.last === last)),
    /** Whether the model was writing in this conversation at that time. */
    writing: (first, at = clock()) =>
      requests.some((one) => one.first === first && one.at <= at && (one.endedAt === null || one.endedAt > at)),
    /** The newest citation that had left for this conversation by then, and the last one that its reply will have. */
    newest(first, at = clock()) {
      let found = null;
      for (const [number, { at: left, entry }] of written) if (entry.first === first && left <= at) found = { number, entry };
      return found && { from: found.number, to: Math.max(...numbers(found.entry.whole)) };
    },
    numbers,
    /** Holds every answer for a while, as a slow network does. */
    pause(ms) {
      pauseUntil = clock() + ms;
    },
    async stop() {
      server.closeAllConnections();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}
