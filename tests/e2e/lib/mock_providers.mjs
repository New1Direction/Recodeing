import http from 'node:http';

const ANTHROPIC_DEFAULT_ERROR_TYPES = {
  400: 'invalid_request_error',
  401: 'authentication_error',
  403: 'permission_error',
  404: 'not_found_error',
  413: 'request_too_large',
  429: 'rate_limit_error',
  500: 'api_error',
  529: 'overloaded_error',
};

const OPENAI_DEFAULT_ERROR_TYPES = {
  400: 'invalid_request_error',
  401: 'authentication_error',
  403: 'permission_error',
  404: 'not_found_error',
  413: 'request_too_large',
  429: 'rate_limit_error',
  500: 'server_error',
  529: 'overloaded_error',
};

function sleep(ms, signal) {
  if (signal?.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    const onAbort = () => {
      clearTimeout(timer);
      resolve();
    };
    const timer = setTimeout(() => {
      if (signal) signal.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    if (signal) {
      signal.addEventListener('abort', onAbort, { once: true });
    }
  });
}

class MockClientDisconnectedError extends Error {
  constructor() {
    super('SSE client disconnected');
    this.name = 'MockClientDisconnectedError';
  }
}

export function splitIntoChunks(str, count = 3) {
  const chars = Array.from(String(str));
  if (chars.length === 0) return [];
  const n = Math.max(1, Math.min(count, chars.length));
  const out = [];
  let cursor = 0;
  for (let i = 0; i < n; i += 1) {
    const remainingChunks = n - i;
    const remainingChars = chars.length - cursor;
    const take = Math.ceil(remainingChars / remainingChunks);
    out.push(chars.slice(cursor, cursor + take).join(''));
    cursor += take;
  }
  return out;
}

/**
 * Deterministic chunk-level gate for SSE streams.
 * `initiallyOpen` controls how many frame indices (0..initiallyOpen-1) pass immediately.
 */
export function createChunkGate({ initiallyOpen = 0 } = {}) {
  let openLimit = initiallyOpen;
  let releasedAll = false;
  const blocked = new Map(); // index -> { frame, resolvers: [] }
  const seen = new Set();
  const blockObservers = new Map(); // index -> [resolve]

  function notifyObservers(index) {
    const list = blockObservers.get(index);
    if (list) {
      blockObservers.delete(index);
      for (const resolve of list) resolve();
    }
  }

  function flushEligible() {
    for (const [index, entry] of blocked.entries()) {
      if (releasedAll || index < openLimit) {
        blocked.delete(index);
        for (const resolve of entry.resolvers) resolve();
      }
    }
  }

  return {
    async wait(index, frame, signal) {
      seen.add(index);
      if (signal?.aborted) {
        return false;
      }
      if (releasedAll || index < openLimit) {
        notifyObservers(index);
        return true;
      }
      return new Promise((resolve) => {
        let entry = blocked.get(index);
        if (!entry) {
          entry = { frame, resolvers: [] };
          blocked.set(index, entry);
        }
        let settled = false;
        const finish = (ok) => {
          if (settled) return;
          settled = true;
          if (signal && onAbort) {
            signal.removeEventListener('abort', onAbort);
          }
          resolve(ok);
        };
        const resolveOpen = () => finish(true);
        const onAbort = () => {
          const current = blocked.get(index);
          if (current) {
            current.resolvers = current.resolvers.filter((fn) => fn !== resolveOpen);
            if (current.resolvers.length === 0) {
              blocked.delete(index);
            }
          }
          finish(false);
        };
        entry.resolvers.push(resolveOpen);
        if (signal) {
          signal.addEventListener('abort', onAbort, { once: true });
        }
        notifyObservers(index);
      });
    },
    waitUntilBlocked(index, timeoutMs = 5000) {
      if (blocked.has(index) || seen.has(index)) {
        return Promise.resolve();
      }
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          const list = blockObservers.get(index);
          if (list) {
            const next = list.filter((fn) => fn !== onHit);
            if (next.length > 0) blockObservers.set(index, next);
            else blockObservers.delete(index);
          }
          reject(new Error(`Timed out waiting for chunk gate index ${index}`));
        }, timeoutMs);

        function onHit() {
          clearTimeout(timer);
          resolve();
        }

        const list = blockObservers.get(index) || [];
        list.push(onHit);
        blockObservers.set(index, list);
      });
    },
    releaseNext(count = 1) {
      openLimit += count;
      flushEligible();
    },
    releaseUpTo(index) {
      openLimit = Math.max(openLimit, index + 1);
      flushEligible();
    },
    releaseAll() {
      releasedAll = true;
      flushEligible();
    },
    blockedIndices() {
      return Array.from(blocked.keys()).sort((a, b) => a - b);
    },
  };
}

async function applyGateAndDelay(gate, frameIndex, frame, chunkDelayMs, res, signal) {
  if (signal?.aborted || res.destroyed || res.writableEnded) {
    throw new MockClientDisconnectedError();
  }
  if (gate) {
    if (typeof gate === 'function') {
      const gatePromise = Promise.resolve(gate(frameIndex, frame, { res, signal }));
      if (signal) {
        await new Promise((resolve, reject) => {
          const onAbort = () => reject(new MockClientDisconnectedError());
          signal.addEventListener('abort', onAbort, { once: true });
          gatePromise.then(
            () => {
              signal.removeEventListener('abort', onAbort);
              resolve();
            },
            (err) => {
              signal.removeEventListener('abort', onAbort);
              reject(err);
            },
          );
        });
      } else {
        await gatePromise;
      }
    } else if (typeof gate.wait === 'function') {
      const ok = await gate.wait(frameIndex, frame, signal);
      if (ok === false) {
        throw new MockClientDisconnectedError();
      }
    }
  }
  if (signal?.aborted || res.destroyed || res.writableEnded) {
    throw new MockClientDisconnectedError();
  }
  if (chunkDelayMs && chunkDelayMs > 0) {
    await sleep(chunkDelayMs, signal);
  }
  if (signal?.aborted || res.destroyed || res.writableEnded) {
    throw new MockClientDisconnectedError();
  }
}

function readJsonBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      const rawBody = Buffer.concat(chunks).toString('utf8');
      let body = null;
      if (rawBody.length > 0) {
        try {
          body = JSON.parse(rawBody);
        } catch (err) {
          reject(Object.assign(new Error(`Invalid JSON body: ${err.message}`), { rawBody }));
          return;
        }
      }
      resolve({ rawBody, body });
    });
    req.on('error', reject);
  });
}

function normalizeHeaders(rawHeaders) {
  const out = {};
  for (const [k, v] of Object.entries(rawHeaders || {})) {
    out[k.toLowerCase()] = v;
  }
  return out;
}

function applyErrorHeaders(headers, opts) {
  if (opts.shouldRetry !== undefined) {
    headers['x-should-retry'] = String(opts.shouldRetry);
  }
  if (opts.retryAfter !== undefined) {
    headers['retry-after'] = String(opts.retryAfter);
  }
  if (opts.retryAfterMs !== undefined) {
    headers['retry-after-ms'] = String(opts.retryAfterMs);
  }
  if (opts.headers) {
    for (const [k, v] of Object.entries(opts.headers)) {
      headers[k.toLowerCase()] = String(v);
    }
  }
}

function createScriptDispatcher(handlerOrScript, options = {}) {
  const queue = [];
  let dynamicHandler = null;

  function loadInitial(src) {
    queue.length = 0;
    dynamicHandler = null;
    if (typeof src === 'function') {
      dynamicHandler = src;
    } else if (Array.isArray(src)) {
      queue.push(...src);
    } else if (src && typeof src === 'object') {
      queue.push(src);
    }
  }

  loadInitial(handlerOrScript);

  return {
    enqueue(...items) {
      queue.push(...items);
    },
    setHandler(fn) {
      dynamicHandler = fn;
    },
    reset(nextHandlerOrScript = handlerOrScript) {
      loadInitial(nextHandlerOrScript);
    },
    async next(reqCtx, helpers) {
      if (queue.length > 0) {
        const item = queue.shift();
        if (typeof item === 'function') {
          return item(reqCtx, helpers);
        }
        return item;
      }
      if (dynamicHandler) {
        return dynamicHandler(reqCtx, helpers);
      }
      if (options.defaultResponse) {
        return typeof options.defaultResponse === 'function'
          ? options.defaultResponse(reqCtx, helpers)
          : options.defaultResponse;
      }
      return null;
    },
  };
}

function writeSseFrame(res, eventName, dataObj) {
  if (res.writableEnded || res.destroyed) return Promise.resolve(false);
  const payload = typeof dataObj === 'string' ? dataObj : JSON.stringify(dataObj);
  const frame = eventName
    ? `event: ${eventName}\ndata: ${payload}\n\n`
    : `data: ${payload}\n\n`;
  return new Promise((resolve) => {
    let settled = false;
    const onClose = () => done(false);
    const onError = () => done(false);
    const done = (ok) => {
      if (settled) return;
      settled = true;
      res.off('close', onClose);
      res.off('error', onError);
      resolve(ok);
    };
    res.once('close', onClose);
    res.once('error', onError);
    res.write(frame, (err) => done(!err));
  });
}

function normalizeAnthropicBlocks(spec) {
  if (Array.isArray(spec.blocks) && spec.blocks.length > 0) {
    return spec.blocks;
  }
  const blocks = [];
  if (spec.thinking) {
    blocks.push({
      type: 'thinking',
      thinking: spec.thinking,
      signature: spec.signature ?? 'sig_mock_1',
      chunks: spec.thinkingChunks ?? spec.chunks ?? 2,
    });
  }
  if (spec.text !== undefined) {
    blocks.push({
      type: 'text',
      text: spec.text,
      chunks: spec.chunks ?? 3,
    });
  }
  if (Array.isArray(spec.toolCalls)) {
    for (const tc of spec.toolCalls) {
      blocks.push({
        type: 'tool_use',
        id: tc.id || 'toolu_mock_1',
        name: tc.name,
        input: tc.input ?? {},
        chunks: tc.chunks ?? 2,
      });
    }
  }
  if (blocks.length === 0) {
    blocks.push({ type: 'text', text: '', chunks: 1 });
  }
  return blocks;
}

export async function startMockAnthropicServer(handlerOrScript, options = {}) {
  const requests = [];
  const dispatcher = createScriptDispatcher(handlerOrScript, options);

  const server = http.createServer(async (req, res) => {
    const urlPath = (req.url || '/').split('?')[0];
    if (req.method !== 'POST' || (urlPath !== '/v1/messages' && urlPath !== '/messages')) {
      res.writeHead(404, { 'content-type': 'application/json' });
      res.end(
        JSON.stringify({
          type: 'error',
          error: { type: 'not_found_error', message: `Route not found: ${req.method} ${urlPath}` },
        }),
      );
      return;
    }

    let parsed;
    try {
      parsed = await readJsonBody(req);
    } catch (err) {
      res.writeHead(400, { 'content-type': 'application/json' });
      res.end(
        JSON.stringify({
          type: 'error',
          error: { type: 'invalid_request_error', message: err.message },
        }),
      );
      return;
    }

    const reqCtx = {
      method: req.method,
      path: urlPath,
      url: req.url,
      headers: normalizeHeaders(req.headers),
      rawBody: parsed.rawBody,
      body: parsed.body,
      receivedAt: new Date().toISOString(),
    };
    requests.push(reqCtx);

    let responded = false;
    const helpers = {
      sendJson(status, payload, headers = {}) {
        if (responded) return;
        responded = true;
        res.writeHead(status, { 'content-type': 'application/json', ...headers });
        res.end(JSON.stringify(payload));
      },
      sendError(status, opts = {}) {
        if (responded) return;
        responded = true;
        const headers = { 'content-type': 'application/json' };
        applyErrorHeaders(headers, opts);
        const errType = opts.type || ANTHROPIC_DEFAULT_ERROR_TYPES[status] || 'api_error';
        const errorObj = {
          type: errType,
          message: opts.message || `Mock Anthropic HTTP ${status} error`,
        };
        if (opts.details) errorObj.details = opts.details;
        const body = {
          type: 'error',
          error: errorObj,
          request_id: opts.requestId || `req_mock_${requests.length}`,
        };
        res.writeHead(status, headers);
        res.end(JSON.stringify(body));
      },
      async sendSse(spec = {}) {
        if (responded) return;
        responded = true;

        const model = spec.model || reqCtx.body?.model || 'claude-sonnet-5-5';
        const messageId = spec.messageId || `msg_mock_${requests.length}`;
        const blocks = normalizeAnthropicBlocks(spec);
        const startUsage = {
          input_tokens: 25,
          cache_creation_input_tokens: 0,
          cache_read_input_tokens: 0,
          output_tokens: 1,
          ...(spec.usage || {}),
        };
        const finalUsage = {
          output_tokens: 12,
          ...(spec.finalUsage || {}),
        };
        const hasToolUse = blocks.some((b) => b.type === 'tool_use');
        const stopReason = spec.stopReason || (hasToolUse ? 'tool_use' : 'end_turn');
        const gate = spec.gate || null;
        const chunkDelayMs = spec.chunkDelayMs ?? 0;

        res.writeHead(200, {
          'content-type': 'text/event-stream; charset=utf-8',
          'cache-control': 'no-cache',
          connection: 'keep-alive',
        });
        res.flushHeaders?.();

        const ac = new AbortController();
        const onResClose = () => {
          if (!res.writableEnded) ac.abort();
        };
        res.on('close', onResClose);

        let frameIndex = 0;
        const emit = async (eventName, dataObj) => {
          const frame = { index: frameIndex, event: eventName, data: dataObj };
          await applyGateAndDelay(gate, frameIndex, frame, chunkDelayMs, res, ac.signal);
          frameIndex += 1;
          return writeSseFrame(res, eventName, dataObj);
        };

        try {
          await emit('message_start', {
            type: 'message_start',
            message: {
              id: messageId,
              type: 'message',
              role: 'assistant',
              model,
              content: [],
              stop_reason: null,
              stop_sequence: null,
              usage: startUsage,
            },
          });

          for (let idx = 0; idx < blocks.length; idx += 1) {
            const block = blocks[idx];
            if (block.type === 'thinking') {
              await emit('content_block_start', {
                type: 'content_block_start',
                index: idx,
                content_block: { type: 'thinking', thinking: '', signature: '' },
              });
              const parts = Array.isArray(block.deltas)
                ? block.deltas
                : splitIntoChunks(block.thinking || '', block.chunks ?? 2);
              for (const part of parts) {
                await emit('content_block_delta', {
                  type: 'content_block_delta',
                  index: idx,
                  delta: { type: 'thinking_delta', thinking: part },
                });
              }
              if (block.signature) {
                await emit('content_block_delta', {
                  type: 'content_block_delta',
                  index: idx,
                  delta: { type: 'signature_delta', signature: block.signature },
                });
              }
              await emit('content_block_stop', { type: 'content_block_stop', index: idx });
            } else if (block.type === 'redacted_thinking') {
              await emit('content_block_start', {
                type: 'content_block_start',
                index: idx,
                content_block: { type: 'redacted_thinking', data: block.data || 'redacted' },
              });
              await emit('content_block_stop', { type: 'content_block_stop', index: idx });
            } else if (block.type === 'tool_use') {
              await emit('content_block_start', {
                type: 'content_block_start',
                index: idx,
                content_block: {
                  type: 'tool_use',
                  id: block.id || `toolu_mock_${idx + 1}`,
                  name: block.name,
                  input: {},
                },
              });
              const rawJson =
                typeof block.input === 'string' ? block.input : JSON.stringify(block.input ?? {});
              const parts = Array.isArray(block.deltas)
                ? block.deltas
                : splitIntoChunks(rawJson, block.chunks ?? 2);
              for (const part of parts) {
                await emit('content_block_delta', {
                  type: 'content_block_delta',
                  index: idx,
                  delta: { type: 'input_json_delta', partial_json: part },
                });
              }
              await emit('content_block_stop', { type: 'content_block_stop', index: idx });
            } else {
              await emit('content_block_start', {
                type: 'content_block_start',
                index: idx,
                content_block: { type: 'text', text: '' },
              });
              const parts = Array.isArray(block.deltas)
                ? block.deltas
                : splitIntoChunks(block.text ?? '', block.chunks ?? 3);
              for (const part of parts) {
                await emit('content_block_delta', {
                  type: 'content_block_delta',
                  index: idx,
                  delta: { type: 'text_delta', text: part },
                });
              }
              await emit('content_block_stop', { type: 'content_block_stop', index: idx });
            }

            if (spec.midStreamError && idx === (spec.midStreamErrorAfterBlock ?? 0)) {
              await emit('error', {
                type: 'error',
                error: {
                  type: spec.midStreamError.type || 'overloaded_error',
                  message: spec.midStreamError.message || 'Mid-stream error',
                },
              });
              res.end();
              return;
            }
          }

          if (spec.pingBeforeStop) {
            await emit('ping', { type: 'ping' });
          }

          const deltaPayload = {
            stop_reason: stopReason,
            stop_sequence: null,
          };
          if (spec.stopDetails) {
            deltaPayload.stop_details = spec.stopDetails;
          }
          await emit('message_delta', {
            type: 'message_delta',
            delta: deltaPayload,
            usage: finalUsage,
          });

          await emit('message_stop', { type: 'message_stop' });
          res.end();
        } catch (err) {
          if (err?.name === 'MockClientDisconnectedError') {
            return;
          }
          throw err;
        } finally {
          res.off('close', onResClose);
        }
      },
    };

    try {
      const result = await dispatcher.next(reqCtx, helpers);
      if (responded || res.writableEnded) return;
      if (!result) {
        helpers.sendError(500, { message: 'Mock Anthropic server has no queued script step' });
        return;
      }
      if (result.status && result.status >= 400) {
        helpers.sendError(result.status, result);
        return;
      }
      await helpers.sendSse(result);
    } catch (err) {
      if (!res.headersSent) {
        helpers.sendError(500, { message: `Mock handler threw: ${err.message}` });
      } else if (!res.writableEnded) {
        res.end();
      }
    }
  });

  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  const baseUrl = `http://127.0.0.1:${address.port}`;

  return {
    port: address.port,
    baseUrl,
    url: baseUrl,
    requests,
    enqueue: dispatcher.enqueue,
    setHandler: dispatcher.setHandler,
    reset(nextHandlerOrScript) {
      requests.length = 0;
      dispatcher.reset(nextHandlerOrScript);
    },
    async close() {
      server.closeAllConnections?.();
      await new Promise((resolve) => server.close(() => resolve()));
    },
  };
}

function buildResponsesOutput(spec) {
  if (Array.isArray(spec.output)) return spec.output;
  const output = [];
  if (spec.reasoningSummary) {
    output.push({
      type: 'reasoning',
      id: spec.reasoningId || 'rs_mock_1',
      encrypted_content: spec.encryptedContent ?? 'enc_mock_1',
      summary: [{ type: 'summary_text', text: spec.reasoningSummary }],
    });
  }
  if (spec.text !== undefined || (!Array.isArray(spec.toolCalls) && !spec.refusal)) {
    const content = [];
    if (spec.refusal) {
      content.push({ type: 'refusal', refusal: spec.refusal });
    } else {
      content.push({ type: 'output_text', text: spec.text ?? '' });
    }
    output.push({
      type: 'message',
      id: spec.messageId || 'msg_mock_1',
      role: 'assistant',
      status: 'completed',
      content,
    });
  }
  if (Array.isArray(spec.toolCalls)) {
    spec.toolCalls.forEach((tc, idx) => {
      const args = typeof tc.arguments === 'string'
        ? tc.arguments
        : JSON.stringify(tc.input ?? tc.arguments ?? {});
      output.push({
        type: 'function_call',
        id: tc.id || `fc_mock_${idx + 1}`,
        call_id: tc.callId || tc.call_id || `call_mock_${idx + 1}`,
        name: tc.name,
        arguments: args,
        status: 'completed',
      });
    });
  }
  return output;
}

export async function startMockOpenAiResponsesServer(handlerOrScript, options = {}) {
  const requests = [];
  const dispatcher = createScriptDispatcher(handlerOrScript, options);

  const server = http.createServer(async (req, res) => {
    const urlPath = (req.url || '/').split('?')[0];
    const isResponses = urlPath === '/v1/responses' || urlPath === '/responses';
    const isChat = urlPath === '/v1/chat/completions' || urlPath === '/chat/completions';

    if (req.method !== 'POST' || (!isResponses && !isChat)) {
      res.writeHead(404, { 'content-type': 'application/json' });
      res.end(
        JSON.stringify({
          error: {
            message: `Route not found: ${req.method} ${urlPath}`,
            type: 'not_found_error',
            code: 'not_found',
          },
        }),
      );
      return;
    }

    let parsed;
    try {
      parsed = await readJsonBody(req);
    } catch (err) {
      res.writeHead(400, { 'content-type': 'application/json' });
      res.end(
        JSON.stringify({
          error: {
            message: err.message,
            type: 'invalid_request_error',
            code: 'invalid_json',
          },
        }),
      );
      return;
    }

    const reqCtx = {
      method: req.method,
      path: urlPath,
      url: req.url,
      endpoint: isResponses ? 'responses' : 'chat_completions',
      headers: normalizeHeaders(req.headers),
      rawBody: parsed.rawBody,
      body: parsed.body,
      receivedAt: new Date().toISOString(),
    };
    requests.push(reqCtx);

    let responded = false;
    const helpers = {
      sendJson(status, payload, headers = {}) {
        if (responded) return;
        responded = true;
        res.writeHead(status, { 'content-type': 'application/json', ...headers });
        res.end(JSON.stringify(payload));
      },
      sendError(status, opts = {}) {
        if (responded) return;
        responded = true;
        const headers = { 'content-type': 'application/json' };
        applyErrorHeaders(headers, opts);
        const errType = opts.type || OPENAI_DEFAULT_ERROR_TYPES[status] || 'server_error';
        res.writeHead(status, headers);
        res.end(
          JSON.stringify({
            error: {
              message: opts.message || `Mock OpenAI HTTP ${status} error`,
              type: errType,
              code: opts.code || errType,
            },
          }),
        );
      },
      sendResponsesJson(spec = {}) {
        if (responded) return;
        responded = true;
        const model = spec.model || reqCtx.body?.model || 'gpt-5';
        const output = buildResponsesOutput(spec);
        const usage = {
          input_tokens: spec.usage?.input_tokens ?? 25,
          input_tokens_details: {
            cached_tokens: spec.usage?.input_tokens_details?.cached_tokens ?? 0,
          },
          output_tokens: spec.usage?.output_tokens ?? 12,
          output_tokens_details: {
            reasoning_tokens: spec.usage?.output_tokens_details?.reasoning_tokens ?? 0,
          },
        };
        const payload = {
          id: spec.responseId || `resp_mock_${requests.length}`,
          object: 'response',
          status: spec.responseStatus || 'completed',
          model,
          output,
          usage,
        };
        if (spec.incompleteDetails) {
          payload.incomplete_details = spec.incompleteDetails;
        }
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify(payload));
      },
      sendChatCompletionsJson(spec = {}) {
        if (responded) return;
        responded = true;
        const model = spec.model || reqCtx.body?.model || 'gpt-5';
        const toolCalls = Array.isArray(spec.toolCalls)
          ? spec.toolCalls.map((tc, idx) => ({
              id: tc.id || `call_chat_${idx + 1}`,
              type: 'function',
              function: {
                name: tc.name,
                arguments:
                  typeof tc.arguments === 'string'
                    ? tc.arguments
                    : JSON.stringify(tc.input ?? tc.arguments ?? {}),
              },
            }))
          : undefined;
        const finishReason =
          spec.finishReason || (toolCalls && toolCalls.length > 0 ? 'tool_calls' : 'stop');
        const message = {
          role: 'assistant',
          content: spec.text ?? (toolCalls ? null : ''),
        };
        if (toolCalls && toolCalls.length > 0) {
          message.tool_calls = toolCalls;
        }
        if (spec.refusal) {
          message.refusal = spec.refusal;
        }
        const usage = {
          prompt_tokens: spec.usage?.prompt_tokens ?? spec.usage?.input_tokens ?? 25,
          prompt_tokens_details: {
            cached_tokens:
              spec.usage?.prompt_tokens_details?.cached_tokens ??
              spec.usage?.input_tokens_details?.cached_tokens ??
              0,
          },
          completion_tokens: spec.usage?.completion_tokens ?? spec.usage?.output_tokens ?? 12,
          completion_tokens_details: {
            reasoning_tokens:
              spec.usage?.completion_tokens_details?.reasoning_tokens ??
              spec.usage?.output_tokens_details?.reasoning_tokens ??
              0,
          },
        };
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(
          JSON.stringify({
            id: spec.id || `chatcmpl_mock_${requests.length}`,
            object: 'chat.completion',
            model,
            choices: [{ index: 0, finish_reason: finishReason, message }],
            usage,
          }),
        );
      },
      async sendResponsesSse(spec = {}) {
        if (responded) return;
        responded = true;

        const model = spec.model || reqCtx.body?.model || 'gpt-5';
        const responseId = spec.responseId || `resp_mock_${requests.length}`;
        const gate = spec.gate || null;
        const chunkDelayMs = spec.chunkDelayMs ?? 0;
        const usage = {
          input_tokens: spec.usage?.input_tokens ?? 25,
          input_tokens_details: {
            cached_tokens: spec.usage?.input_tokens_details?.cached_tokens ?? 0,
          },
          output_tokens: spec.usage?.output_tokens ?? 12,
          output_tokens_details: {
            reasoning_tokens: spec.usage?.output_tokens_details?.reasoning_tokens ?? 0,
          },
        };

        res.writeHead(200, {
          'content-type': 'text/event-stream; charset=utf-8',
          'cache-control': 'no-cache',
          connection: 'keep-alive',
        });
        res.flushHeaders?.();

        const ac = new AbortController();
        const onResClose = () => {
          if (!res.writableEnded) ac.abort();
        };
        res.on('close', onResClose);

        let frameIndex = 0;
        const emit = async (eventName, dataObj) => {
          const frame = { index: frameIndex, event: eventName, data: dataObj };
          await applyGateAndDelay(gate, frameIndex, frame, chunkDelayMs, res, ac.signal);
          frameIndex += 1;
          return writeSseFrame(res, eventName, dataObj);
        };

        try {
          await emit('response.created', {
            type: 'response.created',
            response: {
              id: responseId,
              object: 'response',
              status: 'in_progress',
              model,
              output: [],
            },
          });

          const finalOutput = [];
          let outputIndex = 0;

          if (spec.reasoningSummary) {
            const rsId = spec.reasoningId || 'rs_mock_1';
            await emit('response.output_item.added', {
              type: 'response.output_item.added',
              output_index: outputIndex,
              item: { id: rsId, type: 'reasoning', summary: [] },
            });
            const parts = Array.isArray(spec.reasoningDeltas)
              ? spec.reasoningDeltas
              : splitIntoChunks(spec.reasoningSummary, spec.reasoningChunks ?? spec.chunks ?? 2);
            for (const part of parts) {
              await emit('response.reasoning_summary_text.delta', {
                type: 'response.reasoning_summary_text.delta',
                item_id: rsId,
                output_index: outputIndex,
                summary_index: 0,
                delta: part,
              });
            }
            const doneItem = {
              id: rsId,
              type: 'reasoning',
              encrypted_content: spec.encryptedContent ?? 'enc_mock_1',
              summary: [{ type: 'summary_text', text: spec.reasoningSummary }],
            };
            await emit('response.output_item.done', {
              type: 'response.output_item.done',
              output_index: outputIndex,
              item: doneItem,
            });
            finalOutput.push(doneItem);
            outputIndex += 1;
          }

          if (spec.text !== undefined || (!Array.isArray(spec.toolCalls) && !spec.streamError)) {
            const msgId = spec.messageId || 'msg_mock_1';
            const text = spec.text ?? '';
            await emit('response.output_item.added', {
              type: 'response.output_item.added',
              output_index: outputIndex,
              item: { id: msgId, type: 'message', status: 'in_progress', role: 'assistant', content: [] },
            });
            await emit('response.content_part.added', {
              type: 'response.content_part.added',
              item_id: msgId,
              output_index: outputIndex,
              content_index: 0,
              part: { type: 'output_text', text: '' },
            });
            const parts = Array.isArray(spec.textDeltas)
              ? spec.textDeltas
              : splitIntoChunks(text, spec.chunks ?? 3);
            for (const part of parts) {
              await emit('response.output_text.delta', {
                type: 'response.output_text.delta',
                item_id: msgId,
                output_index: outputIndex,
                content_index: 0,
                delta: part,
              });
            }
            const doneItem = {
              id: msgId,
              type: 'message',
              status: 'completed',
              role: 'assistant',
              content: [{ type: 'output_text', text }],
            };
            await emit('response.output_item.done', {
              type: 'response.output_item.done',
              output_index: outputIndex,
              item: doneItem,
            });
            finalOutput.push(doneItem);
            outputIndex += 1;
          }

          if (Array.isArray(spec.toolCalls)) {
            for (let i = 0; i < spec.toolCalls.length; i += 1) {
              const tc = spec.toolCalls[i];
              const fcId = tc.id || `fc_mock_${i + 1}`;
              const callId = tc.callId || tc.call_id || `call_mock_${i + 1}`;
              const args =
                typeof tc.arguments === 'string'
                  ? tc.arguments
                  : JSON.stringify(tc.input ?? tc.arguments ?? {});
              await emit('response.output_item.added', {
                type: 'response.output_item.added',
                output_index: outputIndex,
                item: {
                  id: fcId,
                  type: 'function_call',
                  call_id: callId,
                  name: tc.name,
                  arguments: '',
                  status: 'in_progress',
                },
              });
              const parts = Array.isArray(tc.deltas)
                ? tc.deltas
                : splitIntoChunks(args, tc.chunks ?? 2);
              for (const part of parts) {
                await emit('response.function_call_arguments.delta', {
                  type: 'response.function_call_arguments.delta',
                  item_id: fcId,
                  output_index: outputIndex,
                  call_id: callId,
                  delta: part,
                });
              }
              await emit('response.function_call_arguments.done', {
                type: 'response.function_call_arguments.done',
                item_id: fcId,
                output_index: outputIndex,
                call_id: callId,
                arguments: args,
              });
              const doneItem = {
                id: fcId,
                type: 'function_call',
                call_id: callId,
                name: tc.name,
                arguments: args,
                status: 'completed',
              };
              await emit('response.output_item.done', {
                type: 'response.output_item.done',
                output_index: outputIndex,
                item: doneItem,
              });
              finalOutput.push(doneItem);
              outputIndex += 1;
            }
          }

          if (spec.streamError) {
            await emit(spec.streamError.event || 'response.failed', {
              type: spec.streamError.event || 'response.failed',
              response: {
                id: responseId,
                object: 'response',
                status: 'failed',
                model,
                error: {
                  code: spec.streamError.code || 'server_error',
                  message: spec.streamError.message || 'Mock Responses stream failure',
                },
              },
            });
            res.end();
            return;
          }

          await emit('response.completed', {
            type: 'response.completed',
            response: {
              id: responseId,
              object: 'response',
              status: spec.responseStatus || 'completed',
              model,
              output: finalOutput,
              usage,
            },
          });
          res.end();
        } catch (err) {
          if (err?.name === 'MockClientDisconnectedError') {
            return;
          }
          throw err;
        } finally {
          res.off('close', onResClose);
        }
      },
    };

    try {
      const result = await dispatcher.next(reqCtx, helpers);
      if (responded || res.writableEnded) return;
      if (!result) {
        helpers.sendError(500, { message: 'Mock OpenAI server has no queued script step' });
        return;
      }
      if (result.status && result.status >= 400) {
        helpers.sendError(result.status, result);
        return;
      }
      if (isChat) {
        helpers.sendChatCompletionsJson(result);
        return;
      }
      if (reqCtx.body?.stream === true || result.forceStream) {
        await helpers.sendResponsesSse(result);
      } else {
        helpers.sendResponsesJson(result);
      }
    } catch (err) {
      if (!res.headersSent) {
        helpers.sendError(500, { message: `Mock handler threw: ${err.message}` });
      } else if (!res.writableEnded) {
        res.end();
      }
    }
  });

  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  const baseUrl = `http://127.0.0.1:${address.port}`;

  return {
    port: address.port,
    baseUrl,
    url: baseUrl,
    requests,
    enqueue: dispatcher.enqueue,
    setHandler: dispatcher.setHandler,
    reset(nextHandlerOrScript) {
      requests.length = 0;
      dispatcher.reset(nextHandlerOrScript);
    },
    async close() {
      server.closeAllConnections?.();
      await new Promise((resolve) => server.close(() => resolve()));
    },
  };
}
