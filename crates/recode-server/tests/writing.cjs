"use strict";
// How the page writes: a name begins with a capital and goes on in small letters, a list has commas, and a word stands
// where a sign would. A test gives a part of the page and gets back what is written in another way.

// Names keep their capitals; nothing else has them inside a label.
const NAMES = /\b(Claude Code|Claude|Codex|ChatGPT|Gemini|Gemini Neon|Opus|Sonnet|Ollama|LM Studio|Pi|Recodeing|Linux|WebMCP|Chrome|AGENTS\.md|DESIGN\.md|JSON|Auto|Plan|Team|Fast|Run now|Ctrl-C|CLI|Mac|GitHub|Git|Linear|Fly\.io|Docker|SSH|Vercel|Netlify|Cloudflare Pages|Cloudflare Worker|Supabase|Tailscale|Telegram|Slack|Discord|Android|Wi-Fi|Swift|Next\.js|SQLite|URL|API|HTML|CSS|WebP|PNG|Escape)\b/g;
const SIGNS = /[·—•→←↗↔✓✕✔✗●○▶⏸⚡]|^\+ /;
const words = (node) => String(node.textContent).replace(/\s+/g, " ").trim();

/** What `scope` shows that is written in another way than the rest of the page. */
exports.oddWords = (scope) => {
  const odd = [];
  for (const node of scope.querySelectorAll("*")) {
    if (node.children.length > 0 || ["code", "pre", "textarea", "script"].includes(String(node.tagName).toLowerCase())) continue;
    if (node.closest('[aria-label="Close"]')) continue;
    const text = words(node);
    if (SIGNS.test(text)) odd.push(text);
    const isLabel = ["button", "h1", "h2", "h3", "h4", "summary", "option", "label"].some((tag) => node.closest(tag));
    const plain = text.replace(NAMES, "");
    if (isLabel && !/[.?!:] /.test(text) && (/\b[A-Z][a-z]/.test(plain.replace(/^\W*\w+/, "")) || /\b[A-Z]{4,}\b/.test(plain))) odd.push(text);
  }
  for (const node of scope.querySelectorAll("input, textarea")) if (SIGNS.test(node.placeholder || "")) odd.push(node.placeholder);
  return [...new Set(odd)];
};
