"use strict";
// How the page writes: a name begins with a capital and goes on in small letters, a list has commas, and a word stands
// where a sign would. A test gives a part of the page and gets back what is written in another way.

// Names keep their capitals; nothing else has them inside a label.
const NAMES = /\b(Claude Code|Claude|Codex|ChatGPT|Gemini|Gemini Neon|Opus|Sonnet|Ollama|LM Studio|Pi|Recodeing|Linux|WebMCP|Chrome|AGENTS\.md|DESIGN\.md|JSON|Auto|Plan|Team|Fast|Run now|Ctrl-C|CLI|Mac|GitHub|Git|Linear|Fly\.io|Docker|SSH|Vercel|Netlify|Cloudflare Pages|Tailscale|Telegram|Slack|Discord|Swift|Next\.js|SQLite|URL|API|HTML|CSS|WebP|PNG|Escape|Thorough|Quick|Standard|Neon|Fable|Haiku|Wisp|Enter|Cloudflare Worker|Supabase|Android|Wi-Fi)\b/g;
const SIGNS = /[·—•→←↗↔✓✕✔✗●○▶⏸⚡]|^\+ /;
const words = (node) => String(node.textContent).replace(/\s+/g, " ").trim();

/** What `scope` shows that is written in another way than the rest of the page. */
exports.oddWords = (scope) => {
  const odd = [];
  for (const node of scope.querySelectorAll("*")) {
    if (node.children.length > 0 || ["code", "pre", "textarea", "script"].includes(String(node.tagName).toLowerCase())) continue;
    const text = words(node);
    // The cross that closes something is a button of its own, and its name says what it closes.
    if (text === "✕" && /^Close/.test(node.closest("[aria-label]")?.getAttribute("aria-label"))) continue;
    // A dash alone stands for a value that is not known.
    if (text === "—") continue;
    if (SIGNS.test(text)) odd.push(text);
    const isLabel = ["button", "h1", "h2", "h3", "h4", "summary", "option", "label"].some((tag) => node.closest(tag));
    const plain = text.replace(NAMES, "").replace(/\$[A-Z_]+/g, "");
    if (isLabel && !/[.?!:] /.test(text) && (/\b[A-Z][a-z]/.test(plain.replace(/^\W*\w+/, "")) || /\b[A-Z]{4,}\b/.test(plain))) odd.push(text);
  }
  for (const node of scope.querySelectorAll("input, textarea")) if (SIGNS.test(node.placeholder || "")) odd.push(node.placeholder);
  return [...new Set(odd)];
};
