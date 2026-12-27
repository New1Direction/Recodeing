"use strict";

// The page's own chat, with a key that a person keeps in the browser. The page asks the provider itself,
// so nothing on the server checks these requests. The page's built file is run here, as it is served.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const built = fs.readFileSync(path.join(__dirname, "../ui/webgpu.js"), "utf8");

function storage(saved = {}) {
  const held = new Map(Object.entries(saved));
  return {
    getItem: (key) => held.get(key) ?? null,
    setItem: (key, value) => held.set(key, String(value)),
    removeItem: (key) => held.delete(key),
  };
}

/** The page's chat with a provider that gives `reply` to everything, and what it was asked. */
function page({ reply = {}, status = 200, session = {} } = {}) {
  const asked = [];
  const window = { sessionStorage: storage(session), localStorage: storage() };
  const context = vm.createContext({
    window,
    navigator: {},
    performance,
    setTimeout,
    fetch: async (url, options) => {
      asked.push({ url, headers: options.headers, body: JSON.parse(options.body) });
      return { ok: status < 300, status, json: async () => reply };
    },
  });
  vm.runInContext(built, context, { filename: "webgpu.js" });
  return { chat: context.RecodeWebGPU, asked };
}

async function ask(provider, options = {}) {
  const { chat, asked } = page(options);
  chat.setByokConfig({ provider, apiKey: "test-key", ...(options.model ? { model: options.model } : {}) });
  const answer = await chat.callByokText("Hello", "Be brief.");
  return { answer, asked: asked[0] };
}

const claude = (extra) => ({ content: [{ type: "thinking", thinking: "" }, { type: "text", text: "Hi" }], ...extra });
const openai = (content, finish_reason = "stop") => ({ choices: [{ message: { content }, finish_reason }] });

// Thinking counts toward the limit of these models: with 1,400 tokens an answer could come back empty.
const ROOM_TO_THINK = 16_000;

test("Claude gets room to think and nothing that the current models refuse", async () => {
  const { answer, asked } = await ask("anthropic", { reply: claude({ stop_reason: "end_turn" }) });
  assert.equal(answer, "Hi");
  assert.equal(asked.url, "https://api.anthropic.com/v1/messages");
  assert.deepEqual(asked.body, {
    model: "claude-sonnet-5-6",
    max_tokens: ROOM_TO_THINK,
    system: "Be brief.",
    messages: [{ role: "user", content: "Hello" }],
  });
});

test("OpenAI is given the limit under the name its thinking models take, and no temperature", async () => {
  const { answer, asked } = await ask("openai", { reply: openai("Hi") });
  assert.equal(answer, "Hi");
  assert.equal(asked.url, "https://api.openai.com/v1/chat/completions");
  assert.deepEqual(Object.keys(asked.body).sort(), ["max_completion_tokens", "messages", "model"]);
  assert.equal(asked.body.model, "gpt-6-luna");
  assert.equal(asked.body.max_completion_tokens, ROOM_TO_THINK);
});

test("OpenRouter and Gemini are asked without a temperature, which some of their models refuse", async () => {
  for (const [provider, model] of [["openrouter", "anthropic/claude-sonnet-5.6"], ["gemini", "gemini-3.5-flash-lite"]]) {
    const { asked } = await ask(provider, { reply: openai("Hi") });
    assert.deepEqual(Object.keys(asked.body).sort(), ["max_tokens", "messages", "model"], provider);
    assert.deepEqual([asked.body.model, asked.body.max_tokens], [model, ROOM_TO_THINK]);
  }
});

test("a local model is asked as before", async () => {
  const { asked } = await ask("ollama", { reply: openai("Hi") });
  assert.equal(asked.url, "http://127.0.0.1:11434/v1/chat/completions");
  assert.deepEqual([asked.body.model, asked.body.temperature, asked.body.max_tokens], ["qwen3:8b", 0.25, 1400]);
});

test("an answer without text says why", async () => {
  const noText = { content: [{ type: "thinking", thinking: "" }] };
  await assert.rejects(ask("anthropic", { reply: { ...noText, stop_reason: "refusal" } }), /declined/);
  await assert.rejects(ask("anthropic", { reply: { ...noText, stop_reason: "max_tokens" } }), /used up/);
  await assert.rejects(ask("openai", { reply: openai("", "length") }), /used up/);
  await assert.rejects(ask("openai", { reply: openai(null, "content_filter") }), /declined/);
  await assert.rejects(ask("gemini", { reply: openai("") }), /no text/);
});

test("the provider's own words are shown when it refuses", async () => {
  const reply = { error: { message: "model: no-such-model" } };
  await assert.rejects(ask("anthropic", { reply, status: 404 }), /model: no-such-model/);
});

// The page saves its own first model next to the key, so a key saved before kept asking for a model that
// answers no more. A model that a person typed is theirs and stays.
test("a saved key does not keep the page's old first model", () => {
  const saved = (provider, model) => {
    const session = { "recode.byok.v1": JSON.stringify({ enabled: true, provider, model, apiKey: "test-key" }) };
    return page({ session }).chat.getByokConfig().model;
  };
  assert.equal(saved("anthropic", "claude-sonnet-4-20250514"), "claude-sonnet-5-6");
  assert.equal(saved("openrouter", "anthropic/claude-sonnet-4"), "anthropic/claude-sonnet-5.6");
  assert.equal(saved("openai", "gpt-4.1-mini"), "gpt-6-luna");
  assert.equal(saved("gemini", "gemini-2.5-flash"), "gemini-3.5-flash-lite");
  assert.equal(saved("anthropic", "claude-opus-5-6"), "claude-opus-5-6");
  assert.equal(saved("ollama", "qwen3:8b"), "qwen3:8b");
});
