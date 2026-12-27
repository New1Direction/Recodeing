/**
 * The page's own chat with a key that stays in the browser: what each provider is sent, and how its
 * answer is read. The page asks the provider itself, without the server.
 *
 * Limits: an answer comes as a whole and is not streamed. A person can type any model; what a model
 * refuses beyond the settings below comes back as the provider's own error.
 */

export type ByokProvider = "openrouter" | "anthropic" | "openai" | "gemini" | "ollama";
export interface ByokConfig { readonly enabled: boolean; readonly provider: ByokProvider; readonly model: string; readonly apiKey: string; readonly persistLocal: boolean; }
export type ChatMessageContent = string | Array<Record<string, any>>;
export interface ChatMessage { role: string; content: ChatMessageContent; }

/**
 * The model that each provider starts with. The server has the same list (`offers::BROWSER_KEYS`), and
 * `crates/recode-llm/tests/it/offered_models.rs` checks that the two agree.
 */
export const FIRST_MODELS: Readonly<Record<ByokProvider, string>> = {
  openrouter: "anthropic/claude-sonnet-5.6",
  anthropic: "claude-sonnet-5-6",
  openai: "gpt-6-luna",
  gemini: "gemini-3.5-flash-lite",
  ollama: "qwen3:8b",
};

/** What this page used to start with, and saved next to the key. */
const EARLIER_FIRST_MODELS: Readonly<Partial<Record<ByokProvider, string>>> = {
  openrouter: "anthropic/claude-sonnet-4",
  anthropic: "claude-sonnet-4-20250514",
  openai: "gpt-4.1-mini",
  gemini: "gemini-2.5-flash",
};

/** The model of a saved key: the one it was saved with, or today's first where the page had chosen it. */
export function savedModel(provider: ByokProvider, model: unknown): string {
  const saved = String(model || "");
  return !saved || saved === EARLIER_FIRST_MODELS[provider] ? FIRST_MODELS[provider] : saved;
}

const ENDPOINTS: Readonly<Record<ByokProvider, string>> = {
  anthropic: "https://api.anthropic.com/v1/messages",
  openai: "https://api.openai.com/v1/chat/completions",
  gemini: "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
  ollama: "http://127.0.0.1:11434/v1/chat/completions",
  openrouter: "https://openrouter.ai/api/v1/chat/completions",
};

/** The longest answer, with the thinking before it: current models count both toward the limit. */
const MAX_TOKENS = 16_000;

/** What is left out on purpose: a `temperature`, which current models refuse. */
function limits(provider: ByokProvider): Record<string, number> {
  switch (provider) {
    case "openai":
      return { max_completion_tokens: MAX_TOKENS };
    case "ollama":
      return { temperature: 0.25, max_tokens: 1400 };
    default:
      return { max_tokens: MAX_TOKENS };
  }
}

function headers(cfg: ByokConfig): Record<string, string> {
  const json = { "content-type": "application/json" };
  if (cfg.provider === "anthropic") {
    return {
      ...json,
      "x-api-key": cfg.apiKey,
      "anthropic-version": "2023-06-01",
      "anthropic-dangerous-direct-browser-access": "true",
    };
  }
  return {
    ...json,
    ...(cfg.apiKey.trim() ? { authorization: `Bearer ${cfg.apiKey}` } : {}),
    ...(cfg.provider === "openrouter" ? { "x-title": "Recodeing Browser OS" } : {}),
  };
}

/** Claude takes the system's words apart from the conversation. */
function claudeConversation(messages: readonly ChatMessage[]): Record<string, unknown> {
  const system = messages
    .filter((m) => m.role === "system")
    .map((m) => (typeof m.content === "string" ? m.content : ""))
    .join("\n\n");
  const conversation = messages
    .filter((m) => m.role !== "system")
    .map((m) => ({ role: m.role === "assistant" ? "assistant" : "user", content: m.content }));
  return { ...(system ? { system } : {}), messages: conversation };
}

function claudeText(data: any): string {
  const blocks = Array.isArray(data?.content) ? data.content : [];
  return blocks
    .filter((b: any) => b?.type === "text" && typeof b.text === "string")
    .map((b: any) => b.text)
    .join("");
}

/** Why a provider answered without text, for a person. */
function whyEmpty(reason: unknown): string {
  switch (reason) {
    case "refusal":
    case "content_filter":
      return "The model declined to answer.";
    case "max_tokens":
    case "length":
      return "The model used up its limit before it wrote an answer.";
    default:
      return "The model gave no text.";
  }
}

/** One question to the provider. An answer without text is an error that says why. */
export async function askProvider(cfg: ByokConfig, messages: readonly ChatMessage[]): Promise<string> {
  const isClaude = cfg.provider === "anthropic";
  const res = await fetch(ENDPOINTS[cfg.provider], {
    method: "POST",
    headers: headers(cfg),
    body: JSON.stringify({
      model: cfg.model || FIRST_MODELS[cfg.provider],
      ...limits(cfg.provider),
      ...(isClaude ? claudeConversation(messages) : { messages }),
    }),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data?.error?.message || `${cfg.provider} HTTP ${res.status}`);
  const choice = data?.choices?.[0];
  const text = isClaude ? claudeText(data) : String(choice?.message?.content || "");
  if (!text.trim()) throw new Error(whyEmpty(isClaude ? data?.stop_reason : choice?.finish_reason));
  return text;
}
