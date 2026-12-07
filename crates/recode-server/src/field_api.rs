//! Field, the dashboard's agent browser: an isolated Chrome driven over CDP, with Google WebMCP.
//! The name: a field recording is made outside the studio, and this browser is where the agent
//! works outside the project.
//!
//! Provides deep DOM / Shadow-DOM `@ref` targeting, multi-tab management, smart readiness,
//! non-blocking JS dialog handling, live console/network diagnostics, structured extraction,
//! optional visible/persistent sessions, and automatic HITL handoff on auth/human-verification gates.

use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use url::Url;

const MAX_MEMORY_BYTES: usize = 64 * 1024;
const MAX_ROUTINES: usize = 32;
const MAX_DIAGNOSTICS: usize = 40;
const MAX_DIALOGS: usize = 15;
const VIEWPORT_WIDTH: f64 = 1280.0;
const VIEWPORT_HEIGHT: f64 = 800.0;

type CdpWs = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Preload script injected via `Page.addScriptToEvaluateOnNewDocument` so every
/// page tracks imperative `navigator.modelContext` tool registrations while keeping
/// native browser WebMCP intact if present.
const WEBMCP_PRELOAD_SCRIPT: &str = r#"(() => {
  if (window.__recodeWebMcpHooked) return;
  window.__recodeWebMcpHooked = true;
  const registry = new Map();
  window.__recodeWebMcpRegistry = registry;
  const recordTool = (def) => {
    if (!def || typeof def.name !== "string" || !def.name) return;
    registry.set(def.name, {
      name: def.name,
      description: typeof def.description === "string" ? def.description : "",
      inputSchema: def.inputSchema && typeof def.inputSchema === "object" ? def.inputSchema : { type: "object", properties: {} },
      execute: typeof def.execute === "function" ? def.execute : null,
      readOnlyHint: Boolean(def.annotations && def.annotations.readOnlyHint)
    });
  };
  const native = navigator.modelContext;
  if (native && typeof native === "object") {
    const origRegister = typeof native.registerTool === "function" ? native.registerTool.bind(native) : null;
    const origUnregister = typeof native.unregisterTool === "function" ? native.unregisterTool.bind(native) : null;
    const origProvide = typeof native.provideContext === "function" ? native.provideContext.bind(native) : null;
    const origClear = typeof native.clearContext === "function" ? native.clearContext.bind(native) : null;
    if (origRegister) {
      native.registerTool = (def) => { recordTool(def); return origRegister(def); };
    }
    if (origUnregister) {
      native.unregisterTool = (name) => { registry.delete(String(name || "")); return origUnregister(name); };
    }
    if (origProvide) {
      native.provideContext = (ctx) => {
        registry.clear();
        if (ctx && Array.isArray(ctx.tools)) ctx.tools.forEach(recordTool);
        return origProvide(ctx);
      };
    }
    if (origClear) {
      native.clearContext = () => { registry.clear(); return origClear(); };
    }
  } else {
    try {
      Object.defineProperty(navigator, "modelContext", {
        configurable: true,
        enumerable: true,
        value: {
          registerTool(def) { recordTool(def); },
          unregisterTool(name) { registry.delete(String(name || "")); },
          provideContext(ctx) {
            registry.clear();
            if (ctx && Array.isArray(ctx.tools)) ctx.tools.forEach(recordTool);
          },
          clearContext() { registry.clear(); }
        }
      });
    } catch {
      // Ignore read-only navigator environments.
    }
  }
})();"#;

/// Discover page title, text excerpt, headings, scroll metrics, WebMCP tools,
/// blocker status, and deep DOM + open Shadow DOM + same-origin iframe `@ref` elements.
const DISCOVER_SCRIPT: &str = r#"(() => {
  const url = String(location.href || "");
  const title = String(document.title || "");
  const rawText = document.body ? String(document.body.innerText || "") : "";
  const excerpt = rawText.replace(/\s+/g, " ").trim().slice(0, 4000);
  const tools = [];
  const seenTools = new Set();
  if (window.__recodeWebMcpRegistry && typeof window.__recodeWebMcpRegistry.forEach === "function") {
    window.__recodeWebMcpRegistry.forEach((t) => {
      seenTools.add(t.name);
      tools.push({
        name: t.name,
        description: t.description || "",
        source: "imperative",
        read_only: Boolean(t.readOnlyHint),
        input_schema: t.inputSchema || { type: "object", properties: {} }
      });
    });
  }
  document.querySelectorAll("form[toolname]").forEach((form) => {
    const name = String(form.getAttribute("toolname") || "").trim();
    if (!name || seenTools.has(name)) return;
    seenTools.add(name);
    const props = {};
    const required = [];
    form.querySelectorAll("input, select, textarea").forEach((el) => {
      const fieldName = el.getAttribute("name") || el.getAttribute("id");
      if (!fieldName) return;
      const typeAttr = String(el.getAttribute("type") || "text").toLowerCase();
      if (typeAttr === "submit" || typeAttr === "button" || typeAttr === "hidden") return;
      props[fieldName] = {
        type: typeAttr === "number" || typeAttr === "range" ? "number" : typeAttr === "checkbox" ? "boolean" : "string",
        description: el.getAttribute("tooldescription") || el.getAttribute("aria-label") || el.getAttribute("placeholder") || fieldName
      };
      if (el.hasAttribute("required")) required.push(fieldName);
    });
    tools.push({
      name,
      description: String(form.getAttribute("tooldescription") || "Declarative HTML WebMCP form"),
      source: "declarative",
      read_only: String(form.getAttribute("method") || "get").toLowerCase() === "get",
      input_schema: { type: "object", properties: props, required }
    });
  });

  const refs = new Map();
  const interactive = [];
  const seenEls = new Set();
  const headings = [];
  let linksCount = 0;
  let formsCount = 0;
  let hasVisiblePassword = false;
  let hasChallengeWidget = false;

  const isVisible = (el) => {
    if (!el || typeof el.getBoundingClientRect !== "function") return false;
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return false;
    try {
      const view = el.ownerDocument && el.ownerDocument.defaultView ? el.ownerDocument.defaultView : window;
      const cs = view.getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity || "1") === 0) {
        return false;
      }
    } catch {}
    return true;
  };

  const labelFor = (el) => {
    const aria = el.getAttribute("aria-label");
    if (aria && aria.trim()) return aria.trim();
    if (el.id && el.ownerDocument) {
      try {
        const lbl = el.ownerDocument.querySelector(`label[for="${CSS.escape(el.id)}"]`);
        if (lbl && lbl.innerText && lbl.innerText.trim()) return lbl.innerText.trim();
      } catch {}
    }
    const text = (el.innerText || el.textContent || "").replace(/\s+/g, " ").trim();
    if (text) return text;
    return String(
      el.getAttribute("placeholder") ||
      el.getAttribute("title") ||
      el.getAttribute("name") ||
      (typeof el.value === "string" ? el.value : "") ||
      el.tagName || ""
    ).replace(/\s+/g, " ").trim();
  };

  const INTERACTIVE_SEL = [
    "a[href]",
    "button",
    "summary",
    "input:not([type=hidden])",
    "select",
    "textarea",
    "[role='button']",
    "[role='link']",
    "[role='tab']",
    "[role='menuitem']",
    "[role='checkbox']",
    "[role='radio']",
    "[role='switch']",
    "[role='combobox']",
    "[role='textbox']",
    "[role='searchbox']",
    "[role='option']",
    "[contenteditable='true']",
    "[tabindex]:not([tabindex='-1'])"
  ].join(",");

  const scanRoot = (root, depth, ox, oy) => {
    if (!root || depth > 4) return;
    if (root.querySelectorAll) {
      if (depth === 0) {
        linksCount += root.querySelectorAll("a[href]").length;
        formsCount += root.querySelectorAll("form").length;
        root.querySelectorAll("h1, h2, h3").forEach((h) => {
          if (headings.length >= 25) return;
          const t = String(h.innerText || "").replace(/\s+/g, " ").trim();
          if (t) headings.push(t.slice(0, 140));
        });
      }

      if (root.querySelector(
        "iframe[src*='recaptcha'], iframe[src*='hcaptcha'], iframe[src*='turnstile'], iframe[src*='challenges.cloudflare.com'], #cf-challenge-running, .cf-challenge, .g-recaptcha, .h-captcha"
      )) {
        hasChallengeWidget = true;
      }

      root.querySelectorAll(INTERACTIVE_SEL).forEach((el) => {
        if (interactive.length >= 80 || seenEls.has(el)) return;
        seenEls.add(el);
        const rect = el.getBoundingClientRect();
        if (!isVisible(el)) return;
        const tag = el.tagName.toLowerCase();
        const typeAttr = tag === "input" ? String(el.getAttribute("type") || "text").toLowerCase() : "";
        if (tag === "input" && typeAttr === "password") {
          hasVisiblePassword = true;
        }
        const label = labelFor(el).slice(0, 96);
        if (!label && tag !== "input" && tag !== "textarea" && tag !== "select") return;
        const refId = `e${interactive.length + 1}`;
        refs.set(refId, { el, ox, oy });
        const item = {
          ref: refId,
          tag,
          role: el.getAttribute("role") || "",
          type: typeAttr,
          label: label || el.getAttribute("placeholder") || el.getAttribute("name") || tag,
          placeholder: String(el.getAttribute("placeholder") || "").slice(0, 64),
          disabled: Boolean(el.disabled || el.getAttribute("aria-disabled") === "true"),
          x: Math.round(ox + rect.left + rect.width / 2),
          y: Math.round(oy + rect.top + rect.height / 2),
          w: Math.round(rect.width),
          h: Math.round(rect.height)
        };
        if (tag === "input" || tag === "textarea" || tag === "select") {
          if (typeAttr === "password") {
            item.value = "";
          } else if (typeAttr === "checkbox" || typeAttr === "radio") {
            item.checked = Boolean(el.checked);
          } else if (typeof el.value === "string") {
            item.value = el.value.slice(0, 120);
          }
        }
        if (tag === "a") {
          item.href = String(el.getAttribute("href") || "").slice(0, 160);
        }
        interactive.push(item);
      });

      root.querySelectorAll("*").forEach((host) => {
        if (host.shadowRoot) {
          scanRoot(host.shadowRoot, depth + 1, ox, oy);
        }
      });

      root.querySelectorAll("iframe").forEach((frame) => {
        try {
          const doc = frame.contentDocument;
          if (doc) {
            const fr = frame.getBoundingClientRect();
            scanRoot(doc, depth + 1, ox + fr.left, oy + fr.top);
          }
        } catch {
          // Cross-origin iframes remain isolated; challenge iframes are detected via src above.
        }
      });
    }
  };

  scanRoot(document, 0, 0, 0);
  window.__recodeFieldRefs = refs;

  let blocker = null;
  const challengeTextMatch = rawText.length < 20000 && /\b(verify you are human|checking your browser|are you a robot|human verification|attention required!\s*\|\s*cloudflare)\b/i.test(rawText);
  if (hasChallengeWidget || challengeTextMatch) {
    blocker = {
      kind: "human_verification",
      reason: "Human-verification check detected on page.",
      action_hint: "Complete verification directly using Take Over or Visible Window, then resume."
    };
  } else if (hasVisiblePassword) {
    blocker = {
      kind: "auth",
      reason: "Password / sign-in form detected on page.",
      action_hint: "Sign in directly with Take Over or Keep Session, or fill credentials intentionally."
    };
  }

  const de = document.documentElement || document.body;
  const scroll = de
    ? {
        x: Math.round(window.scrollX || 0),
        y: Math.round(window.scrollY || 0),
        max_x: Math.max(0, Math.round((de.scrollWidth || 0) - window.innerWidth)),
        max_y: Math.max(0, Math.round((de.scrollHeight || 0) - window.innerHeight)),
        viewport_h: Math.round(window.innerHeight || 800)
      }
    : { x: 0, y: 0, max_x: 0, max_y: 0, viewport_h: 800 };

  return {
    url,
    title,
    excerpt,
    headings,
    links_count: linksCount,
    forms_count: formsCount,
    ready_state: String(document.readyState || "complete"),
    scroll,
    blocker,
    webmcp_tools: tools,
    interactive
  };
})();"#;

/// Shared deep target resolver injected transiently for `click_ref`, `fill`, `select`, `hover`, `scroll`.
const TARGET_RESOLVER_PREFIX: &str = r#"
const queryDeep = (root, sel, depth = 0, ox = 0, oy = 0) => {
  if (!root || depth > 4 || !sel) return null;
  try {
    const direct = root.querySelector(sel);
    if (direct) return { el: direct, ox, oy };
  } catch {}
  const all = root.querySelectorAll ? root.querySelectorAll("*") : [];
  for (const el of all) {
    if (el.shadowRoot) {
      const hit = queryDeep(el.shadowRoot, sel, depth + 1, ox, oy);
      if (hit) return hit;
    }
    if (el.tagName === "IFRAME") {
      try {
        if (el.contentDocument) {
          const fr = el.getBoundingClientRect();
          const hit = queryDeep(el.contentDocument, sel, depth + 1, ox + fr.left, oy + fr.top);
          if (hit) return hit;
        }
      } catch {}
    }
  }
  return null;
};

const findTarget = (refId, selector, textQuery) => {
  if (refId) {
    const clean = String(refId).trim().replace(/^@/, "");
    const refs = window.__recodeFieldRefs;
    if (refs && refs.has(clean)) {
      const hit = refs.get(clean);
      if (hit && hit.el && hit.el.isConnected) return hit;
    }
  }
  if (selector) {
    const hit = queryDeep(document, String(selector).trim());
    if (hit) return hit;
  }
  if (textQuery && window.__recodeFieldRefs) {
    const needle = String(textQuery).trim().toLowerCase();
    for (const hit of window.__recodeFieldRefs.values()) {
      const el = hit.el;
      if (!el || !el.isConnected) continue;
      const lbl = String(
        el.innerText || el.getAttribute("aria-label") || el.getAttribute("placeholder") || el.value || ""
      ).replace(/\s+/g, " ").trim().toLowerCase();
      if (lbl === needle || lbl.includes(needle)) return hit;
    }
  }
  return null;
};

const scrollAndMeasure = (hit) => {
  if (!hit || !hit.el) return null;
  try {
    hit.el.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
  } catch {}
  const r = hit.el.getBoundingClientRect();
  return {
    x: Math.max(1, Math.min(1279, Math.round((hit.ox || 0) + r.left + r.width / 2))),
    y: Math.max(1, Math.min(799, Math.round((hit.oy || 0) + r.top + r.height / 2))),
    tag: hit.el.tagName.toLowerCase()
  };
};
"#;

const EXTRACT_SCRIPT: &str = r#"(() => {
  const headings = Array.from(document.querySelectorAll("h1, h2, h3"))
    .slice(0, 30)
    .map((h) => ({
      level: h.tagName.toLowerCase(),
      text: String(h.innerText || "").replace(/\s+/g, " ").trim().slice(0, 180)
    }))
    .filter((h) => h.text);

  const links = [];
  const seenHref = new Set();
  document.querySelectorAll("a[href]").forEach((a) => {
    if (links.length >= 60) return;
    const href = String(a.href || a.getAttribute("href") || "").trim();
    if (!href || href.startsWith("javascript:") || seenHref.has(href)) return;
    seenHref.add(href);
    const text = String(a.innerText || a.getAttribute("aria-label") || "").replace(/\s+/g, " ").trim().slice(0, 100);
    links.push({ text: text || href, href: href.slice(0, 320) });
  });

  const tables = Array.from(document.querySelectorAll("table"))
    .slice(0, 8)
    .map((tbl) =>
      Array.from(tbl.querySelectorAll("tr"))
        .slice(0, 25)
        .map((tr) =>
          Array.from(tr.querySelectorAll("th, td"))
            .slice(0, 12)
            .map((cell) => String(cell.innerText || "").replace(/\s+/g, " ").trim().slice(0, 120))
        )
    );

  const forms = Array.from(document.querySelectorAll("form"))
    .slice(0, 15)
    .map((form) => ({
      action: String(form.getAttribute("action") || "").slice(0, 200),
      method: String(form.getAttribute("method") || "get").toLowerCase(),
      fields: Array.from(form.querySelectorAll("input, select, textarea"))
        .slice(0, 20)
        .map((el) => ({
          name: el.getAttribute("name") || el.getAttribute("id") || "",
          type: String(el.getAttribute("type") || el.tagName.toLowerCase()),
          placeholder: String(el.getAttribute("placeholder") || "").slice(0, 80)
        }))
    }));

  const text = (document.body ? String(document.body.innerText || "") : "")
    .replace(/\n{3,}/g, "\n\n")
    .trim()
    .slice(0, 12000);

  return {
    url: String(location.href || ""),
    title: String(document.title || ""),
    headings,
    links,
    tables,
    forms,
    text
  };
})();"#;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct WebMcpToolView {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) source: String,
    pub(crate) read_only: bool,
    pub(crate) input_schema: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RoutineStep {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) target: String,
    #[serde(default)]
    pub(crate) args: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct FieldRoutine {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) steps: Vec<RoutineStep>,
}

/// Strict URL validator allowing only `http`/`https` and blocking link-local/cloud metadata targets.
pub(crate) fn validate_safe_url(raw: &str) -> Result<Url, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err("URL must be between 1 and 2048 characters.");
    }
    let parsed = Url::parse(trimmed).map_err(|_| "Invalid URL format.")?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err("Only `http://` and `https://` URLs are allowed in the Field browser.");
    }
    let Some(host) = parsed.host_str() else {
        return Err("URL must include a hostname.");
    };
    let lower = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if lower == "metadata.google.internal"
        || lower == "metadata.goog"
        || (lower.ends_with(".internal") && lower.contains("metadata"))
    {
        return Err("Cloud metadata hosts are blocked in the Field browser.");
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                let oct = v4.octets();
                if v4 == Ipv4Addr::new(169, 254, 169, 254) || (oct[0] == 169 && oct[1] == 254) {
                    return Err("Link-local and cloud metadata IPs are blocked.");
                }
            }
            IpAddr::V6(v6) => {
                let seg0 = v6.segments()[0];
                if (seg0 & 0xffc0) == 0xfe80 {
                    return Err("IPv6 link-local addresses are blocked.");
                }
                // `::ffff:169.254.169.254` reaches the same IPv4 metadata address.
                if v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.octets()[0] == 169 && v4.octets()[1] == 254)
                {
                    return Err("Link-local and cloud metadata IPs are blocked.");
                }
                // The AWS IPv6 metadata address.
                if v6.segments() == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254] {
                    return Err("Link-local and cloud metadata IPs are blocked.");
                }
            }
        }
    }
    Ok(parsed)
}

fn origin_of(url: &str) -> String {
    match Url::parse(url) {
        Ok(u)
            if !u.origin().ascii_serialization().is_empty()
                && u.origin().ascii_serialization() != "null" =>
        {
            u.origin().ascii_serialization()
        }
        _ => String::new(),
    }
}

fn find_chrome_binary() -> Option<PathBuf> {
    if let Ok(override_path) = std::env::var("CHROME_BIN") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.exists() {
                return Some(p);
            }
        }
    }
    let mac_candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ];
    for c in mac_candidates {
        let p = Path::new(c);
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    for name in ["google-chrome", "chromium", "chromium-browser"] {
        if let Ok(found) = which::which(name) {
            return Some(found);
        }
    }
    None
}

fn push_bounded(buf: &mut Vec<Value>, item: Value, cap: usize) {
    if buf.len() >= cap {
        buf.remove(0);
    }
    buf.push(item);
}

struct FieldSession {
    child: Child,
    ws: CdpWs,
    next_id: u64,
    cdp_port: u16,
    active_target_id: String,
    profile_dir: PathBuf,
    persistent_profile: bool,
    visible: bool,
    url: String,
    title: String,
    excerpt: String,
    control_mode: String,
    screenshot: Option<String>,
    webmcp_tools: Vec<WebMcpToolView>,
    interactive: Vec<Value>,
    headings: Vec<String>,
    links_count: usize,
    forms_count: usize,
    scroll: Value,
    blocker: Option<Value>,
    console_errors: Vec<Value>,
    network_errors: Vec<Value>,
    dialogs: Vec<Value>,
    last_extract: Option<Value>,
}

impl FieldSession {
    async fn handle_async_cdp_event(&mut self, val: &Value) {
        let Some(method) = val.get("method").and_then(Value::as_str) else {
            return;
        };
        let params = val.get("params").unwrap_or(&Value::Null);
        match method {
            "Page.javascriptDialogOpening" => {
                let kind = params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("alert");
                let message = params.get("message").and_then(Value::as_str).unwrap_or("");
                let accept = kind == "alert" || kind == "beforeunload";
                push_bounded(
                    &mut self.dialogs,
                    json!({
                        "type": kind,
                        "message": redact_string(&message.chars().take(240).collect::<String>()).0,
                        "handled": if accept { "accepted" } else { "dismissed" },
                    }),
                    MAX_DIALOGS,
                );
                self.next_id = self.next_id.saturating_add(1);
                let reply = json!({
                    "id": self.next_id,
                    "method": "Page.handleJavaScriptDialog",
                    "params": { "accept": accept }
                });
                let _ = self
                    .ws
                    .send(WsMessage::Text(reply.to_string().into()))
                    .await;
            }
            "Runtime.consoleAPICalled" => {
                let kind = params.get("type").and_then(Value::as_str).unwrap_or("");
                if kind == "error" || kind == "warning" {
                    let msg = params
                        .get("args")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|a| {
                                    a.get("value")
                                        .and_then(Value::as_str)
                                        .or_else(|| a.get("description").and_then(Value::as_str))
                                })
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    if !msg.is_empty() {
                        push_bounded(
                            &mut self.console_errors,
                            json!({
                                "level": kind,
                                "text": redact_string(&msg.chars().take(320).collect::<String>()).0,
                            }),
                            MAX_DIAGNOSTICS,
                        );
                    }
                }
            }
            "Runtime.exceptionThrown" => {
                let text = params
                    .get("exceptionDetails")
                    .and_then(|d| {
                        d.get("exception")
                            .and_then(|e| e.get("description").and_then(Value::as_str))
                            .or_else(|| d.get("text").and_then(Value::as_str))
                    })
                    .unwrap_or("Uncaught page exception");
                push_bounded(
                    &mut self.console_errors,
                    json!({
                        "level": "exception",
                        "text": redact_string(&text.chars().take(320).collect::<String>()).0,
                    }),
                    MAX_DIAGNOSTICS,
                );
            }
            "Network.loadingFailed" => {
                let err = params
                    .get("errorText")
                    .and_then(Value::as_str)
                    .unwrap_or("Request failed");
                let rtype = params.get("type").and_then(Value::as_str).unwrap_or("");
                push_bounded(
                    &mut self.network_errors,
                    json!({
                        "type": rtype,
                        "error": err.chars().take(160).collect::<String>(),
                    }),
                    MAX_DIAGNOSTICS,
                );
            }
            "Network.responseReceived" => {
                if let Some(resp) = params.get("response")
                    && let Some(status) = resp.get("status").and_then(Value::as_u64)
                    && status >= 400
                {
                    let url = resp.get("url").and_then(Value::as_str).unwrap_or("");
                    push_bounded(
                        &mut self.network_errors,
                        json!({
                            "status": status,
                            "url": redact_string(&url.chars().take(240).collect::<String>()).0,
                        }),
                        MAX_DIAGNOSTICS,
                    );
                }
            }
            _ => {}
        }
    }

    async fn cdp_call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id = self.next_id.saturating_add(1);
        let req_id = self.next_id;
        let msg = json!({
            "id": req_id,
            "method": method,
            "params": params
        });
        self.ws
            .send(WsMessage::Text(msg.to_string().into()))
            .await
            .map_err(|e| format!("CDP send error ({method}): {e}"))?;

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(12);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!("Timed out waiting for CDP `{method}` response."));
            }
            let next_msg = tokio::time::timeout(remaining, self.ws.next())
                .await
                .map_err(|_| format!("Timed out reading CDP `{method}`."))?;
            let Some(frame_res) = next_msg else {
                return Err(format!("CDP WebSocket closed during `{method}`."));
            };
            let frame = frame_res.map_err(|e| format!("CDP read error: {e}"))?;
            let text = match frame {
                WsMessage::Text(t) => t.to_string(),
                WsMessage::Ping(p) => {
                    let _ = self.ws.send(WsMessage::Pong(p)).await;
                    continue;
                }
                WsMessage::Close(_) => return Err("Chrome target closed.".to_string()),
                _ => continue,
            };
            let Ok(val) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if val.get("id").and_then(Value::as_u64) == Some(req_id) {
                if let Some(err) = val.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("CDP command error");
                    return Err(msg.to_string());
                }
                return Ok(val.get("result").cloned().unwrap_or(Value::Null));
            }
            if val.get("id").is_none() {
                self.handle_async_cdp_event(&val).await;
            }
        }
    }

    async fn enable_domains_and_preload(&mut self) -> Result<(), String> {
        self.cdp_call("Page.enable", json!({})).await?;
        self.cdp_call("Runtime.enable", json!({})).await?;
        let _ = self.cdp_call("Network.enable", json!({})).await;
        self.cdp_call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": WEBMCP_PRELOAD_SCRIPT }),
        )
        .await?;
        Ok(())
    }

    async fn wait_for_page_ready(&mut self, max_ms: u64) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(max_ms);
        while tokio::time::Instant::now() < deadline {
            if let Ok(eval) = self
                .cdp_call(
                    "Runtime.evaluate",
                    json!({ "expression": "document.readyState", "returnByValue": true }),
                )
                .await
                && let Some(rs) = eval
                    .get("result")
                    .and_then(|r| r.get("value"))
                    .and_then(Value::as_str)
                && (rs == "complete" || rs == "interactive")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(75)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(160)).await;
    }

    async fn refresh_state_with_opts(&mut self, full_page: bool) -> Result<(), String> {
        let _ = self
            .cdp_call(
                "Runtime.evaluate",
                json!({
                    "expression": WEBMCP_PRELOAD_SCRIPT,
                    "returnByValue": true
                }),
            )
            .await;

        let eval = self
            .cdp_call(
                "Runtime.evaluate",
                json!({
                    "expression": DISCOVER_SCRIPT,
                    "awaitPromise": true,
                    "returnByValue": true
                }),
            )
            .await?;

        if let Some(val) = eval.get("result").and_then(|r| r.get("value")) {
            if let Some(u) = val.get("url").and_then(Value::as_str) {
                self.url = u.to_string();
            }
            if let Some(t) = val.get("title").and_then(Value::as_str) {
                self.title = t.to_string();
            }
            if let Some(ex) = val.get("excerpt").and_then(Value::as_str) {
                self.excerpt = ex.to_string();
            }
            self.headings = val
                .get("headings")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            self.links_count = val.get("links_count").and_then(Value::as_u64).unwrap_or(0) as usize;
            self.forms_count = val.get("forms_count").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(scroll) = val.get("scroll")
                && scroll.is_object()
            {
                self.scroll = scroll.clone();
            }
            self.blocker = val.get("blocker").filter(|b| !b.is_null()).cloned();
            if self
                .blocker
                .as_ref()
                .and_then(|b| b.get("kind").and_then(Value::as_str))
                == Some("human_verification")
                && self.control_mode == "agent"
            {
                self.control_mode = "needs_human".to_string();
            }
            self.webmcp_tools = val
                .get("webmcp_tools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            Some(WebMcpToolView {
                                name: item.get("name")?.as_str()?.to_string(),
                                description: item
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                source: item
                                    .get("source")
                                    .and_then(Value::as_str)
                                    .unwrap_or("imperative")
                                    .to_string(),
                                read_only: item
                                    .get("read_only")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                                input_schema: item.get("input_schema").cloned().unwrap_or_else(
                                    || json!({ "type": "object", "properties": {} }),
                                ),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            self.interactive = val
                .get("interactive")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
        }

        let shot = self
            .cdp_call(
                "Page.captureScreenshot",
                json!({
                    "format": "jpeg",
                    "quality": 78,
                    "captureBeyondViewport": full_page
                }),
            )
            .await?;
        if let Some(b64) = shot.get("data").and_then(Value::as_str) {
            self.screenshot = Some(format!("data:image/jpeg;base64,{b64}"));
        }
        Ok(())
    }

    async fn refresh_state(&mut self) -> Result<(), String> {
        self.refresh_state_with_opts(false).await
    }

    async fn dispatch_mouse_click(
        &mut self,
        x: f64,
        y: f64,
        click_count: u8,
    ) -> Result<(), String> {
        let cx = x.clamp(0.0, VIEWPORT_WIDTH);
        let cy = y.clamp(0.0, VIEWPORT_HEIGHT);
        for n in 1..=click_count {
            self.cdp_call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mousePressed", "x": cx, "y": cy, "button": "left", "clickCount": n }),
            )
            .await?;
            self.cdp_call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseReleased", "x": cx, "y": cy, "button": "left", "clickCount": n }),
            )
            .await?;
        }
        Ok(())
    }

    async fn resolve_target_coords(
        &mut self,
        ref_id: Option<&str>,
        selector: Option<&str>,
        text_query: Option<&str>,
    ) -> Result<(f64, f64), String> {
        let r_json =
            serde_json::to_string(&ref_id.unwrap_or("")).unwrap_or_else(|_| "\"\"".to_string());
        let s_json =
            serde_json::to_string(&selector.unwrap_or("")).unwrap_or_else(|_| "\"\"".to_string());
        let t_json =
            serde_json::to_string(&text_query.unwrap_or("")).unwrap_or_else(|_| "\"\"".to_string());
        let expr = format!(
            r#"(() => {{
              {TARGET_RESOLVER_PREFIX}
              const hit = findTarget({r_json}, {s_json}, {t_json});
              if (!hit) return {{ ok: false }};
              const pt = scrollAndMeasure(hit);
              return pt ? {{ ok: true, x: pt.x, y: pt.y, tag: pt.tag }} : {{ ok: false }};
            }})()"#
        );
        let eval = self
            .cdp_call(
                "Runtime.evaluate",
                json!({ "expression": expr, "returnByValue": true }),
            )
            .await?;
        let val = eval
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| "Target element lookup failed.".to_string())?;
        if val.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(
                "Requested element ref / selector / text was not found on page.".to_string(),
            );
        }
        let x = val.get("x").and_then(Value::as_f64).unwrap_or(640.0);
        let y = val.get("y").and_then(Value::as_f64).unwrap_or(400.0);
        Ok((x, y))
    }

    async fn dispatch_named_key(&mut self, key: &str) -> Result<(), String> {
        let (norm_key, code, vk) = match key.trim().to_ascii_lowercase().as_str() {
            "enter" | "return" => ("Enter", "Enter", 13),
            "escape" | "esc" => ("Escape", "Escape", 27),
            "tab" => ("Tab", "Tab", 9),
            "backspace" => ("Backspace", "Backspace", 8),
            "delete" => ("Delete", "Delete", 46),
            "space" | " " => (" ", "Space", 32),
            "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38),
            "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40),
            "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 37),
            "arrowright" | "right" => ("ArrowRight", "ArrowRight", 39),
            "pageup" => ("PageUp", "PageUp", 33),
            "pagedown" => ("PageDown", "PageDown", 34),
            "home" => ("Home", "Home", 36),
            "end" => ("End", "End", 35),
            _ => return Err(format!("Unsupported key `{key}`.")),
        };
        self.cdp_call(
            "Input.dispatchKeyEvent",
            json!({ "type": "keyDown", "key": norm_key, "code": code, "windowsVirtualKeyCode": vk }),
        )
        .await?;
        self.cdp_call(
            "Input.dispatchKeyEvent",
            json!({ "type": "keyUp", "key": norm_key, "code": code, "windowsVirtualKeyCode": vk }),
        )
        .await?;
        Ok(())
    }

    async fn run_extract(&mut self) -> Result<Value, String> {
        let eval = self
            .cdp_call(
                "Runtime.evaluate",
                json!({ "expression": EXTRACT_SCRIPT, "returnByValue": true }),
            )
            .await?;
        let extracted = eval
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        self.last_extract = Some(extracted.clone());
        Ok(extracted)
    }

    async fn switch_ws_to_target(&mut self, target_id: &str, page_ws: &str) -> Result<(), String> {
        let (ws, _) = connect_async(page_ws)
            .await
            .map_err(|e| format!("Could not connect to Chrome tab WebSocket: {e}"))?;
        let _ = self.ws.close(None).await;
        self.ws = ws;
        self.active_target_id = target_id.to_string();
        let _ = self
            .cdp_call("Target.activateTarget", json!({ "targetId": target_id }))
            .await;
        self.enable_domains_and_preload().await?;
        Ok(())
    }
}

async fn fetch_chrome_targets(client: &reqwest::Client, port: u16) -> Result<Vec<Value>, String> {
    let url = format!("http://127.0.0.1:{port}/json/list");
    let val: Value = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(4))
        .send()
        .await
        .map_err(|e| format!("Failed listing Chrome targets: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Invalid Chrome target JSON: {e}"))?;
    Ok(val.as_array().cloned().unwrap_or_default())
}

#[derive(Default)]
struct FieldInner {
    session: Option<FieldSession>,
    domain_policies: HashMap<String, String>,
    last_error: Option<String>,
}

#[derive(Default)]
pub(crate) struct FieldManager {
    inner: Mutex<FieldInner>,
}

async fn spawn_chrome_once(
    client: &reqwest::Client,
    bin: &Path,
    profile_dir: PathBuf,
    persistent_profile: bool,
    visible: bool,
) -> Result<FieldSession, String> {
    std::fs::create_dir_all(&profile_dir)
        .map_err(|e| format!("Failed creating the Field Chrome profile: {e}"))?;

    let mut cmd = Command::new(bin);
    if !visible {
        cmd.arg("--headless=new").arg("--disable-gpu");
    }
    cmd.arg("--remote-debugging-port=0")
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-background-networking")
        .arg(format!(
            "--window-size={},{}",
            VIEWPORT_WIDTH as u32, VIEWPORT_HEIGHT as u32
        ))
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not spawn Chrome: {e}"))?;

    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        if !persistent_profile {
            let _ = std::fs::remove_dir_all(&profile_dir);
        }
        return Err("Could not read Chrome DevTools output.".to_string());
    };

    let mut lines = BufReader::new(stderr).lines();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    let mut ws_browser_url: Option<String> = None;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_millis(400), lines.next_line()).await {
            Ok(Ok(Some(line))) => {
                if let Some(pos) = line.find("DevTools listening on ") {
                    let candidate = line[pos + "DevTools listening on ".len()..].trim();
                    if candidate.starts_with("ws://") {
                        ws_browser_url = Some(candidate.to_string());
                        break;
                    }
                }
            }
            Ok(Ok(None)) | Ok(Err(_)) => break,
            Err(_) => {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
            }
        }
    }

    let Some(browser_ws) = ws_browser_url else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        if !persistent_profile {
            let _ = std::fs::remove_dir_all(&profile_dir);
        }
        return Err("Chrome exited before exposing DevTools endpoint.".to_string());
    };

    let parsed_ws =
        Url::parse(&browser_ws).map_err(|_| "Invalid Chrome DevTools URL.".to_string())?;
    let port = parsed_ws
        .port()
        .ok_or_else(|| "Chrome DevTools URL missing port.".to_string())?;

    let mut page_target: Option<(String, String)> = None;
    for _ in 0..25 {
        if let Ok(targets) = fetch_chrome_targets(client, port).await
            && let Some(hit) = targets.iter().find(|t| {
                t.get("type").and_then(Value::as_str) == Some("page")
                    && t.get("webSocketDebuggerUrl")
                        .and_then(Value::as_str)
                        .is_some()
            })
            && let Some(ws_url) = hit.get("webSocketDebuggerUrl").and_then(Value::as_str)
        {
            let tid = hit
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            page_target = Some((tid, ws_url.to_string()));
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    }

    let Some((target_id, page_ws)) = page_target else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        if !persistent_profile {
            let _ = std::fs::remove_dir_all(&profile_dir);
        }
        return Err("Chrome did not expose an inspectable page target.".to_string());
    };

    let (ws, _) = connect_async(&page_ws)
        .await
        .map_err(|e| format!("Could not connect to Chrome page WebSocket: {e}"))?;

    let mut session = FieldSession {
        child,
        ws,
        next_id: 0,
        cdp_port: port,
        active_target_id: target_id,
        profile_dir,
        persistent_profile,
        visible,
        url: "about:blank".to_string(),
        title: "New Agent Tab".to_string(),
        excerpt: String::new(),
        control_mode: "agent".to_string(),
        screenshot: None,
        webmcp_tools: Vec::new(),
        interactive: Vec::new(),
        headings: Vec::new(),
        links_count: 0,
        forms_count: 0,
        scroll: json!({ "x": 0, "y": 0, "max_x": 0, "max_y": 0, "viewport_h": 800 }),
        blocker: None,
        console_errors: Vec::new(),
        network_errors: Vec::new(),
        dialogs: Vec::new(),
        last_extract: None,
    };

    session.enable_domains_and_preload().await?;
    let _ = session.refresh_state().await;
    Ok(session)
}

impl FieldManager {
    pub(crate) async fn latest_screenshot_data_url(&self) -> Option<String> {
        let mut guard = self.inner.lock().await;
        let session = guard.session.as_mut()?;
        if session.screenshot.is_none() {
            let _ = session.refresh_state().await;
        }
        session.screenshot.clone()
    }

    pub(crate) async fn stop(&self) {
        let session = {
            let mut guard = self.inner.lock().await;
            guard.session.take()
        };
        if let Some(mut s) = session {
            let _ = s.ws.close(None).await;
            let _ = s.child.kill().await;
            let _ = s.child.wait().await;
            if !s.persistent_profile {
                let _ = std::fs::remove_dir_all(&s.profile_dir);
            }
        }
    }

    async fn ensure_started_with_opts(
        &self,
        client: &reqwest::Client,
        visible: bool,
        persistent_profile: bool,
        persistent_dir: PathBuf,
        restart_on_mismatch: bool,
    ) -> Result<(), String> {
        let need_restart = {
            let mut guard = self.inner.lock().await;
            if let Some(ref mut s) = guard.session {
                if let Ok(None) = s.child.try_wait() {
                    if restart_on_mismatch
                        && (s.visible != visible || s.persistent_profile != persistent_profile)
                    {
                        true
                    } else {
                        return Ok(());
                    }
                } else {
                    if let Some(d) = guard.session.take()
                        && !d.persistent_profile
                    {
                        let _ = std::fs::remove_dir_all(&d.profile_dir);
                    }
                    false
                }
            } else {
                false
            }
        };
        if need_restart {
            self.stop().await;
        }
        let Some(bin) = find_chrome_binary() else {
            return Err("Google Chrome / Chromium was not found on this machine.".to_string());
        };
        let profile_dir = if persistent_profile {
            persistent_dir
        } else {
            let mut rand_bytes = [0_u8; 6];
            let _ = getrandom::fill(&mut rand_bytes);
            std::env::temp_dir().join(format!("recode-field-{}", hex::encode(rand_bytes)))
        };
        let mut last_err = String::new();
        for _attempt in 0..2 {
            match spawn_chrome_once(
                client,
                &bin,
                profile_dir.clone(),
                persistent_profile,
                visible,
            )
            .await
            {
                Ok(sess) => {
                    let mut guard = self.inner.lock().await;
                    guard.session = Some(sess);
                    guard.last_error = None;
                    return Ok(());
                }
                Err(err) => {
                    last_err = err;
                }
            }
        }
        let mut guard = self.inner.lock().await;
        guard.last_error = Some(last_err.clone());
        Err(last_err)
    }

    async fn ensure_started(&self, client: &reqwest::Client) -> Result<(), String> {
        self.ensure_started_with_opts(client, false, false, PathBuf::new(), false)
            .await
    }

    async fn snapshot_with_global_policy(
        &self,
        client: &reqwest::Client,
        global_policy: &str,
    ) -> Value {
        let (running, cdp_port, active_tid, base_payload) = {
            let guard = self.inner.lock().await;
            let chrome_available = find_chrome_binary().is_some();
            if let Some(ref s) = guard.session {
                let origin = origin_of(&s.url);
                let policy = if !origin.is_empty() {
                    guard
                        .domain_policies
                        .get(&origin)
                        .cloned()
                        .unwrap_or_else(|| global_policy.to_string())
                } else {
                    global_policy.to_string()
                };
                let val = json!({
                    "running": true,
                    "chrome_available": chrome_available,
                    "visible": s.visible,
                    "persistent_profile": s.persistent_profile,
                    "active_target_id": s.active_target_id,
                    "url": s.url,
                    "origin": origin,
                    "title": s.title,
                    "excerpt": s.excerpt,
                    "headings": s.headings,
                    "links_count": s.links_count,
                    "forms_count": s.forms_count,
                    "scroll": s.scroll,
                    "blocker": s.blocker,
                    "control_mode": s.control_mode,
                    "origin_policy": policy,
                    "screenshot": s.screenshot,
                    "webmcp_tools": s.webmcp_tools,
                    "interactive": s.interactive,
                    "console_errors": s.console_errors,
                    "network_errors": s.network_errors,
                    "dialogs": s.dialogs,
                    "extract": s.last_extract,
                    "last_error": guard.last_error
                });
                (true, s.cdp_port, s.active_target_id.clone(), val)
            } else {
                let val = json!({
                    "running": false,
                    "chrome_available": chrome_available,
                    "visible": false,
                    "persistent_profile": false,
                    "active_target_id": "",
                    "url": "",
                    "origin": "",
                    "title": "Field",
                    "excerpt": "",
                    "headings": [],
                    "links_count": 0,
                    "forms_count": 0,
                    "scroll": { "x": 0, "y": 0, "max_x": 0, "max_y": 0, "viewport_h": 800 },
                    "blocker": Value::Null,
                    "control_mode": "idle",
                    "origin_policy": global_policy,
                    "screenshot": Value::Null,
                    "webmcp_tools": [],
                    "interactive": [],
                    "tabs": [],
                    "console_errors": [],
                    "network_errors": [],
                    "dialogs": [],
                    "extract": Value::Null,
                    "last_error": guard.last_error
                });
                (false, 0, String::new(), val)
            }
        };

        let mut payload = base_payload;
        if running && cdp_port > 0 {
            let tabs: Vec<Value> = fetch_chrome_targets(client, cdp_port)
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
                .map(|t| {
                    let tid = t
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    json!({
                        "id": tid,
                        "title": t.get("title").and_then(Value::as_str).unwrap_or("Tab"),
                        "url": t.get("url").and_then(Value::as_str).unwrap_or(""),
                        "active": tid == active_tid
                    })
                })
                .collect();
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("tabs".to_string(), Value::Array(tabs));
            }
        }
        payload
    }

    async fn effective_policy_for_current(&self, global_policy: &str) -> (String, String, String) {
        let guard = self.inner.lock().await;
        if let Some(ref s) = guard.session {
            let origin = origin_of(&s.url);
            let policy = if !origin.is_empty() {
                guard
                    .domain_policies
                    .get(&origin)
                    .cloned()
                    .unwrap_or_else(|| global_policy.to_string())
            } else {
                global_policy.to_string()
            };
            (origin, policy, s.control_mode.clone())
        } else {
            (String::new(), global_policy.to_string(), "idle".to_string())
        }
    }
}

fn global_browser_policy(state: &Shared) -> String {
    state
        .permission_state
        .lock()
        .map(|g| match g.browser_policy.as_str() {
            "allow_all" => "allow".to_string(),
            "deny" => "deny".to_string(),
            _ => "ask".to_string(),
        })
        .unwrap_or_else(|_| "ask".to_string())
}

/// The project's Field folder: memory, routines and the kept Chrome profile.
///
/// Field was called Aside and kept these in `.recode/aside`. The first use after the rename
/// moves that folder to `.recode/field`. When both exist, `.recode/field` is used and
/// `.recode/aside` is left as it is.
fn field_dir(state: &Shared) -> Result<PathBuf, String> {
    let recode_dir = state.current_project().join(".recode");
    let dir = recode_dir.join("field");
    let legacy = recode_dir.join("aside");
    let is_dir = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    let dir_missing = matches!(
        std::fs::symlink_metadata(&dir),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound
    );
    if dir_missing
        && is_dir(&legacy)
        && let Err(err) = std::fs::rename(&legacy, &dir)
        // Another request may have moved it a moment ago.
        && !is_dir(&dir)
    {
        return Err(format!(
            "Could not move .recode/aside to .recode/field: {err}"
        ));
    }
    Ok(dir)
}

/// The response when the project's Field folder cannot be had.
fn folder_error(err: String) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": err })),
    )
        .into_response()
}

fn persistent_profile_dir(state: &Shared) -> Result<PathBuf, String> {
    field_dir(state).map(|dir| dir.join("chrome-profile"))
}

fn memory_path(state: &Shared) -> Result<PathBuf, String> {
    field_dir(state).map(|dir| dir.join("memory.md"))
}

fn routines_path(state: &Shared) -> Result<PathBuf, String> {
    field_dir(state).map(|dir| dir.join("routines.json"))
}

fn read_memory_file(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn read_routines_file(path: &Path) -> Vec<FieldRoutine> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<FieldRoutine>>(&raw).unwrap_or_default()
}

fn write_routines_file(path: &Path, routines: &[FieldRoutine]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating .recode/field: {e}"))?;
    }
    let body = serde_json::to_string_pretty(routines)
        .map_err(|e| format!("Failed serializing routines: {e}"))?;
    std::fs::write(path, body).map_err(|e| format!("Failed writing routines: {e}"))
}

pub(crate) async fn get_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let policy = global_browser_policy(&state);
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &policy)
            .await,
    )
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct StartOrNavigateRequest {
    #[serde(default)]
    url: String,
    #[serde(default)]
    visible: bool,
    #[serde(default)]
    persistent_profile: bool,
}

pub(crate) async fn start_browser(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Option<Json<StartOrNavigateRequest>>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let (url, visible, persistent) = match body {
        Some(Json(req)) => (req.url, req.visible, req.persistent_profile),
        None => (String::new(), false, false),
    };
    // Only a kept session uses the project folder; a fresh one gets a temporary profile.
    let profile_dir = if persistent {
        match persistent_profile_dir(&state) {
            Ok(dir) => dir,
            Err(err) => return folder_error(err),
        }
    } else {
        PathBuf::new()
    };
    if let Err(err) = state
        .field_manager
        .ensure_started_with_opts(&state.http_client, visible, persistent, profile_dir, true)
        .await
    {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }
    if !url.trim().is_empty() {
        return navigate_to_url(&state, &url).await;
    }
    let policy = global_browser_policy(&state);
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &policy)
            .await,
    )
    .into_response()
}

pub(crate) async fn stop_browser(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    state.field_manager.stop().await;
    let policy = global_browser_policy(&state);
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &policy)
            .await,
    )
    .into_response()
}

async fn check_origin_allowed(state: &Shared, url: &Url) -> Result<(), String> {
    let origin = url.origin().ascii_serialization();
    let guard = state.field_manager.inner.lock().await;
    if let Some(p) = guard.domain_policies.get(&origin)
        && p == "deny"
    {
        return Err(format!(
            "Navigation blocked by origin policy (`deny`) for {origin}."
        ));
    }
    Ok(())
}

async fn navigate_to_url(state: &Shared, raw_url: &str) -> Response {
    let valid_url = match validate_safe_url(raw_url) {
        Ok(u) => u,
        Err(msg) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
        }
    };
    if let Err(msg) = check_origin_allowed(state, &valid_url).await {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": msg }))).into_response();
    }
    let global = global_browser_policy(state);
    if let Err(err) = state.field_manager.ensure_started(&state.http_client).await {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }
    {
        let mut guard = state.field_manager.inner.lock().await;
        if let Some(ref mut s) = guard.session {
            s.last_extract = None;
            if let Err(err) = s
                .cdp_call("Page.navigate", json!({ "url": valid_url.as_str() }))
                .await
            {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": err })),
                )
                    .into_response();
            }
            s.wait_for_page_ready(3000).await;
            if let Err(err) = s.refresh_state().await {
                guard.last_error = Some(err);
            }
        }
    }
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &global)
            .await,
    )
    .into_response()
}

pub(crate) async fn navigate_browser(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<StartOrNavigateRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    navigate_to_url(&state, &body.url).await
}

#[derive(Deserialize)]
pub(crate) struct ActionRequest {
    action: String,
    x: Option<f64>,
    y: Option<f64>,
    delta_y: Option<f64>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    press_enter: bool,
    #[serde(rename = "ref", alias = "ref_id", default)]
    ref_id: Option<String>,
    #[serde(default)]
    selector: Option<String>,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    direction: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    full_page: bool,
}

async fn execute_session_action(s: &mut FieldSession, body: &ActionRequest) -> Result<(), String> {
    let act = body.action.trim().to_ascii_lowercase();
    match act.as_str() {
        "takeover" => {
            s.control_mode = "takeover".to_string();
            Ok(())
        }
        "release" | "resume" => {
            s.control_mode = "agent".to_string();
            if s.blocker
                .as_ref()
                .and_then(|b| b.get("kind").and_then(Value::as_str))
                == Some("human_verification")
            {
                s.blocker = None;
            }
            s.refresh_state().await
        }
        "pause" => {
            s.control_mode = "paused".to_string();
            Ok(())
        }
        "reload" => {
            s.cdp_call("Page.reload", json!({})).await?;
            s.wait_for_page_ready(2500).await;
            s.refresh_state().await
        }
        "back" | "forward" => {
            let delta = if act == "back" { -1 } else { 1 };
            s.cdp_call(
                "Runtime.evaluate",
                json!({ "expression": format!("history.go({delta}); true") }),
            )
            .await?;
            s.wait_for_page_ready(2000).await;
            s.refresh_state().await
        }
        "snapshot" => s.refresh_state_with_opts(body.full_page).await,
        "clear_diagnostics" => {
            s.console_errors.clear();
            s.network_errors.clear();
            s.dialogs.clear();
            Ok(())
        }
        "click" | "click_ref" | "double_click" => {
            let (x, y) = if body.ref_id.is_some()
                || body.selector.is_some()
                || (act == "click_ref" && !body.text.is_empty())
            {
                s.resolve_target_coords(
                    body.ref_id.as_deref(),
                    body.selector.as_deref(),
                    (!body.text.is_empty()).then_some(body.text.as_str()),
                )
                .await?
            } else {
                (
                    body.x.unwrap_or(640.0).clamp(0.0, VIEWPORT_WIDTH),
                    body.y.unwrap_or(400.0).clamp(0.0, VIEWPORT_HEIGHT),
                )
            };
            let count = if act == "double_click" { 2 } else { 1 };
            s.dispatch_mouse_click(x, y, count).await?;
            tokio::time::sleep(std::time::Duration::from_millis(220)).await;
            s.refresh_state().await
        }
        "hover" => {
            let (x, y) = if body.ref_id.is_some() || body.selector.is_some() {
                s.resolve_target_coords(
                    body.ref_id.as_deref(),
                    body.selector.as_deref(),
                    (!body.text.is_empty()).then_some(body.text.as_str()),
                )
                .await?
            } else {
                (
                    body.x.unwrap_or(640.0).clamp(0.0, VIEWPORT_WIDTH),
                    body.y.unwrap_or(400.0).clamp(0.0, VIEWPORT_HEIGHT),
                )
            };
            s.cdp_call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": x, "y": y }),
            )
            .await?;
            tokio::time::sleep(std::time::Duration::from_millis(140)).await;
            s.refresh_state().await
        }
        "scroll" => {
            if let Some(ref ref_id) = body.ref_id {
                let _ = s
                    .resolve_target_coords(Some(ref_id.as_str()), body.selector.as_deref(), None)
                    .await?;
            } else if let Some(ref dir) = body.direction {
                let js = match dir.trim().to_ascii_lowercase().as_str() {
                    "top" => "window.scrollTo({ top: 0, behavior: 'instant' }); true",
                    "bottom" => {
                        "window.scrollTo({ top: document.documentElement.scrollHeight, behavior: 'instant' }); true"
                    }
                    "up" => "window.scrollBy(0, -Math.round(window.innerHeight * 0.8)); true",
                    _ => "window.scrollBy(0, Math.round(window.innerHeight * 0.8)); true",
                };
                s.cdp_call("Runtime.evaluate", json!({ "expression": js }))
                    .await?;
            } else {
                let dy = body.delta_y.unwrap_or(320.0).clamp(-4000.0, 4000.0);
                s.cdp_call(
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mouseWheel", "x": 640.0, "y": 400.0, "deltaX": 0.0, "deltaY": dy }),
                )
                .await?;
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            s.refresh_state().await
        }
        "type" => {
            if body.ref_id.is_some() || body.selector.is_some() {
                let (x, y) = s
                    .resolve_target_coords(body.ref_id.as_deref(), body.selector.as_deref(), None)
                    .await?;
                s.dispatch_mouse_click(x, y, 1).await?;
            }
            if !body.text.is_empty() {
                s.cdp_call("Input.insertText", json!({ "text": body.text }))
                    .await?;
            }
            if body.press_enter {
                s.dispatch_named_key("Enter").await?;
            }
            tokio::time::sleep(std::time::Duration::from_millis(180)).await;
            s.refresh_state().await
        }
        "fill" => {
            let val_text = body.value.as_deref().unwrap_or(&body.text);
            let r_json = serde_json::to_string(&body.ref_id.as_deref().unwrap_or(""))
                .unwrap_or_else(|_| "\"\"".to_string());
            let s_json = serde_json::to_string(&body.selector.as_deref().unwrap_or(""))
                .unwrap_or_else(|_| "\"\"".to_string());
            let v_json = serde_json::to_string(val_text).unwrap_or_else(|_| "\"\"".to_string());
            let expr = format!(
                r#"(() => {{
                  {TARGET_RESOLVER_PREFIX}
                  const hit = findTarget({r_json}, {s_json}, "");
                  if (!hit || !hit.el) return {{ ok: false, error: "Element not found." }};
                  const el = hit.el;
                  try {{ el.scrollIntoView({{ block: "center", behavior: "instant" }}); }} catch {{}}
                  if (typeof el.focus === "function") el.focus();
                  if (el.tagName === "INPUT" && (el.type === "checkbox" || el.type === "radio")) {{
                    el.checked = {v_json} !== "false" && {v_json} !== "0" && {v_json} !== "";
                    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
                    el.dispatchEvent(new Event("change", {{ bubbles: true }}));
                    return {{ ok: true }};
                  }}
                  if ("value" in el) {{
                    const proto = el.tagName === "TEXTAREA" ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
                    const desc = Object.getOwnPropertyDescriptor(proto, "value");
                    if (desc && typeof desc.set === "function") desc.set.call(el, {v_json});
                    else el.value = {v_json};
                    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
                    el.dispatchEvent(new Event("change", {{ bubbles: true }}));
                    return {{ ok: true }};
                  }}
                  if (el.isContentEditable) {{
                    el.textContent = {v_json};
                    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
                    return {{ ok: true }};
                  }}
                  return {{ ok: false, error: "Target is not an editable field." }};
                }})()"#
            );
            let eval = s
                .cdp_call(
                    "Runtime.evaluate",
                    json!({ "expression": expr, "returnByValue": true }),
                )
                .await?;
            let ok = eval
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(|v| v.get("ok").and_then(Value::as_bool))
                .unwrap_or(false);
            if !ok {
                let err = eval
                    .get("result")
                    .and_then(|r| r.get("value"))
                    .and_then(|v| v.get("error").and_then(Value::as_str))
                    .unwrap_or("Could not fill element.");
                return Err(err.to_string());
            }
            if body.press_enter {
                s.dispatch_named_key("Enter").await?;
            }
            tokio::time::sleep(std::time::Duration::from_millis(140)).await;
            s.refresh_state().await
        }
        "select" => {
            let target_val = body.value.as_deref().unwrap_or(&body.text);
            let r_json = serde_json::to_string(&body.ref_id.as_deref().unwrap_or(""))
                .unwrap_or_else(|_| "\"\"".to_string());
            let s_json = serde_json::to_string(&body.selector.as_deref().unwrap_or(""))
                .unwrap_or_else(|_| "\"\"".to_string());
            let v_json = serde_json::to_string(target_val).unwrap_or_else(|_| "\"\"".to_string());
            let expr = format!(
                r#"(() => {{
                  {TARGET_RESOLVER_PREFIX}
                  const hit = findTarget({r_json}, {s_json}, "");
                  if (!hit || !hit.el || hit.el.tagName !== "SELECT") {{
                    return {{ ok: false, error: "Select element not found." }};
                  }}
                  const sel = hit.el;
                  const want = {v_json};
                  let matched = false;
                  for (const opt of sel.options) {{
                    if (opt.value === want || opt.text.trim() === want.trim()) {{
                      sel.value = opt.value;
                      matched = true;
                      break;
                    }}
                  }}
                  if (!matched) return {{ ok: false, error: "Option not found in select element." }};
                  sel.dispatchEvent(new Event("input", {{ bubbles: true }}));
                  sel.dispatchEvent(new Event("change", {{ bubbles: true }}));
                  return {{ ok: true, value: sel.value }};
                }})()"#
            );
            let eval = s
                .cdp_call(
                    "Runtime.evaluate",
                    json!({ "expression": expr, "returnByValue": true }),
                )
                .await?;
            let ok = eval
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(|v| v.get("ok").and_then(Value::as_bool))
                .unwrap_or(false);
            if !ok {
                let err = eval
                    .get("result")
                    .and_then(|r| r.get("value"))
                    .and_then(|v| v.get("error").and_then(Value::as_str))
                    .unwrap_or("Could not select option.");
                return Err(err.to_string());
            }
            tokio::time::sleep(std::time::Duration::from_millis(140)).await;
            s.refresh_state().await
        }
        "press" => {
            let key_name = body
                .key
                .as_deref()
                .filter(|k| !k.trim().is_empty())
                .unwrap_or(if body.text.is_empty() {
                    "Enter"
                } else {
                    body.text.as_str()
                });
            s.dispatch_named_key(key_name).await?;
            tokio::time::sleep(std::time::Duration::from_millis(180)).await;
            s.refresh_state().await
        }
        "wait_for" => {
            let sel = body.selector.as_deref().unwrap_or("").trim();
            let text_needle = body.text.trim();
            if sel.is_empty() && text_needle.is_empty() {
                return Err("`wait_for` requires `selector` or `text`.".to_string());
            }
            let wait_ms = body.timeout_ms.unwrap_or(4000).clamp(200, 10_000);
            let s_json = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_string());
            let t_json = serde_json::to_string(text_needle).unwrap_or_else(|_| "\"\"".to_string());
            let probe_js = format!(
                r#"(() => {{
                  {TARGET_RESOLVER_PREFIX}
                  if ({s_json}) {{
                    const hit = queryDeep(document, {s_json});
                    if (!hit || !hit.el) return false;
                  }}
                  if ({t_json}) {{
                    const txt = document.body ? String(document.body.innerText || "") : "";
                    if (!txt.includes({t_json})) return false;
                  }}
                  return true;
                }})()"#
            );
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
            let mut matched = false;
            while tokio::time::Instant::now() < deadline {
                if let Ok(eval) = s
                    .cdp_call(
                        "Runtime.evaluate",
                        json!({ "expression": probe_js, "returnByValue": true }),
                    )
                    .await
                    && eval
                        .get("result")
                        .and_then(|r| r.get("value"))
                        .and_then(Value::as_bool)
                        == Some(true)
                {
                    matched = true;
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(90)).await;
            }
            if !matched {
                return Err(format!(
                    "Timed out after {wait_ms}ms waiting for page condition."
                ));
            }
            s.refresh_state().await
        }
        "extract" => {
            let _ = s.run_extract().await?;
            s.refresh_state().await
        }
        _ => Err(format!("Unsupported browser action: `{act}`.")),
    }
}

pub(crate) async fn perform_action(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<ActionRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let global = global_browser_policy(&state);
    // A `deny` policy, global or for the current site, blocks clicks and typing as well as
    // navigation and WebMCP calls.
    let (origin, policy, _) = state
        .field_manager
        .effective_policy_for_current(&global)
        .await;
    if policy == "deny" {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": format!("Browser actions are blocked by policy (`deny`) for {origin}.")
            })),
        )
            .into_response();
    }
    {
        let mut guard = state.field_manager.inner.lock().await;
        let Some(ref mut s) = guard.session else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "The Field browser is not started." })),
            )
                .into_response();
        };
        if let Err(err) = execute_session_action(s, &body).await {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
        }
    }
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &global)
            .await,
    )
    .into_response()
}

pub(crate) async fn list_tabs(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let global = global_browser_policy(&state);
    let snap = state
        .field_manager
        .snapshot_with_global_policy(&state.http_client, &global)
        .await;
    Json(json!({
        "running": snap["running"],
        "active_target_id": snap["active_target_id"],
        "tabs": snap["tabs"],
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct TabManageRequest {
    action: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    target_id: String,
}

pub(crate) async fn manage_tabs(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<TabManageRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let act = body.action.trim().to_ascii_lowercase();
    let global = global_browser_policy(&state);

    if act == "new" && !body.url.trim().is_empty() {
        let valid = match validate_safe_url(&body.url) {
            Ok(u) => u,
            Err(msg) => {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
            }
        };
        if let Err(msg) = check_origin_allowed(&state, &valid).await {
            return (StatusCode::FORBIDDEN, Json(json!({ "error": msg }))).into_response();
        }
    }

    if let Err(err) = state.field_manager.ensure_started(&state.http_client).await {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }

    {
        let mut guard = state.field_manager.inner.lock().await;
        let Some(ref mut s) = guard.session else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "The Field browser is not started." })),
            )
                .into_response();
        };
        let port = s.cdp_port;
        let res: Result<(), String> = async {
            match act.as_str() {
                "new" => {
                    let target_url = if body.url.trim().is_empty() {
                        "about:blank".to_string()
                    } else {
                        validate_safe_url(&body.url)?.to_string()
                    };
                    let created = s
                        .cdp_call("Target.createTarget", json!({ "url": target_url }))
                        .await?;
                    let new_tid = created
                        .get("targetId")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "Chrome did not return a targetId.".to_string())?
                        .to_string();
                    let mut page_ws: Option<String> = None;
                    for _ in 0..20 {
                        if let Ok(targets) = fetch_chrome_targets(&state.http_client, port).await
                            && let Some(hit) = targets.iter().find(|t| {
                                t.get("id").and_then(Value::as_str) == Some(new_tid.as_str())
                                    && t.get("webSocketDebuggerUrl")
                                        .and_then(Value::as_str)
                                        .is_some()
                            })
                        {
                            page_ws = hit
                                .get("webSocketDebuggerUrl")
                                .and_then(Value::as_str)
                                .map(ToString::to_string);
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                    }
                    let Some(ws_url) = page_ws else {
                        return Err("New tab did not expose a WebSocket target.".to_string());
                    };
                    s.switch_ws_to_target(&new_tid, &ws_url).await?;
                    if target_url != "about:blank" {
                        s.wait_for_page_ready(3000).await;
                    }
                    s.last_extract = None;
                    s.refresh_state().await
                }
                "switch" => {
                    let tid = body.target_id.trim();
                    if tid.is_empty() {
                        return Err("Missing `target_id` for tab switch.".to_string());
                    }
                    let targets = fetch_chrome_targets(&state.http_client, port).await?;
                    let Some(ws_url) = targets
                        .iter()
                        .find(|t| t.get("id").and_then(Value::as_str) == Some(tid))
                        .and_then(|t| t.get("webSocketDebuggerUrl").and_then(Value::as_str))
                        .map(ToString::to_string)
                    else {
                        return Err("Requested browser tab was not found.".to_string());
                    };
                    s.switch_ws_to_target(tid, &ws_url).await?;
                    s.last_extract = None;
                    s.refresh_state().await
                }
                "close" => {
                    let close_tid = if body.target_id.trim().is_empty() {
                        s.active_target_id.clone()
                    } else {
                        body.target_id.trim().to_string()
                    };
                    let targets = fetch_chrome_targets(&state.http_client, port).await?;
                    let page_targets: Vec<Value> = targets
                        .into_iter()
                        .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
                        .collect();
                    if page_targets.len() <= 1 {
                        return Err("Cannot close the last remaining browser tab.".to_string());
                    }
                    if close_tid == s.active_target_id {
                        let next_hit = page_targets
                            .iter()
                            .find(|t| {
                                t.get("id").and_then(Value::as_str) != Some(close_tid.as_str())
                            })
                            .ok_or_else(|| "No replacement browser tab found.".to_string())?;
                        let next_tid = next_hit
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let next_ws = next_hit
                            .get("webSocketDebuggerUrl")
                            .and_then(Value::as_str)
                            .ok_or_else(|| "Replacement tab missing debugger URL.".to_string())?
                            .to_string();
                        s.switch_ws_to_target(&next_tid, &next_ws).await?;
                    }
                    let _ = s
                        .cdp_call("Target.closeTarget", json!({ "targetId": close_tid }))
                        .await;
                    s.last_extract = None;
                    s.refresh_state().await
                }
                _ => Err("Unsupported tab action (use `new`, `switch`, or `close`).".to_string()),
            }
        }
        .await;
        if let Err(err) = res {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
        }
    }

    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &global)
            .await,
    )
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct PolicyRequest {
    origin: Option<String>,
    policy: String,
}

pub(crate) async fn set_origin_policy(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<PolicyRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let norm = match body.policy.trim().to_ascii_lowercase().as_str() {
        "ask" => "ask",
        "allow" | "allow_all" => "allow",
        "deny" | "block" => "deny",
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Unsupported origin policy (use `ask`, `allow`, or `deny`)." })),
            )
                .into_response();
        }
    };
    let origin = body.origin.unwrap_or_default().trim().to_string();
    {
        let mut guard = state.field_manager.inner.lock().await;
        let resolved_origin = if !origin.is_empty() {
            origin
        } else if let Some(ref s) = guard.session {
            origin_of(&s.url)
        } else {
            String::new()
        };
        if resolved_origin.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Open an http(s) site first or specify an origin." })),
            )
                .into_response();
        }
        guard
            .domain_policies
            .insert(resolved_origin, norm.to_string());
    }
    let global = global_browser_policy(&state);
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &global)
            .await,
    )
    .into_response()
}

pub(crate) async fn get_webmcp(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    {
        let mut guard = state.field_manager.inner.lock().await;
        if let Some(ref mut s) = guard.session {
            let _ = s.refresh_state().await;
        }
    }
    let global = global_browser_policy(&state);
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &global)
            .await,
    )
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct WebMcpCallRequest {
    tool: String,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    approved: bool,
}

async fn execute_webmcp_inner(
    state: &Shared,
    tool_name: &str,
    args: &Value,
    approved: bool,
) -> Result<Value, (StatusCode, String)> {
    let global = global_browser_policy(state);
    let (origin, policy, control_mode) = state
        .field_manager
        .effective_policy_for_current(&global)
        .await;

    if policy == "deny" {
        return Err((
            StatusCode::FORBIDDEN,
            format!("WebMCP tool execution blocked by `deny` policy for {origin}."),
        ));
    }
    if policy == "ask" && !approved && control_mode != "takeover" {
        return Ok(json!({
            "ok": false,
            "requires_approval": true,
            "origin": origin,
            "tool": tool_name,
            "message": format!("Approve invoking `{tool_name}` on {origin}?")
        }));
    }

    let tool_json = serde_json::to_string(tool_name).unwrap_or_else(|_| "\"\"".to_string());
    let args_json = serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string());
    let expr = format!(
        r#"(async () => {{
          const toolName = {tool_json};
          const args = {args_json} || {{}};
          const reg = window.__recodeWebMcpRegistry;
          if (reg && reg.has(toolName)) {{
            const entry = reg.get(toolName);
            if (typeof entry.execute === "function") {{
              const res = await entry.execute(args);
              return {{ ok: true, source: "imperative", output: res === undefined ? null : res }};
            }}
          }}
          const forms = Array.from(document.querySelectorAll("form[toolname]"));
          const targetForm = forms.find((f) => String(f.getAttribute("toolname") || "").trim() === toolName);
          if (targetForm) {{
            Object.entries(args).forEach(([k, v]) => {{
              const field = targetForm.elements.namedItem(k);
              if (field && "value" in field) {{
                if (field.type === "checkbox") field.checked = Boolean(v);
                else field.value = String(v ?? "");
                field.dispatchEvent(new Event("input", {{ bubbles: true }}));
                field.dispatchEvent(new Event("change", {{ bubbles: true }}));
              }}
            }});
            if (typeof targetForm.requestSubmit === "function") targetForm.requestSubmit();
            else targetForm.submit();
            return {{ ok: true, source: "declarative", submitted: true }};
          }}
          return {{ ok: false, error: "WebMCP tool not found on active page: " + toolName }};
        }})()"#
    );

    let mut guard = state.field_manager.inner.lock().await;
    let Some(ref mut s) = guard.session else {
        return Err((
            StatusCode::BAD_REQUEST,
            "The Field browser is not running.".to_string(),
        ));
    };
    let eval = s
        .cdp_call(
            "Runtime.evaluate",
            json!({
                "expression": expr,
                "awaitPromise": true,
                "returnByValue": true
            }),
        )
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    tokio::time::sleep(std::time::Duration::from_millis(220)).await;
    let _ = s.refresh_state().await;

    let call_val = eval
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .unwrap_or_else(|| json!({ "ok": true }));
    Ok(json!({
        "ok": call_val.get("ok").and_then(Value::as_bool).unwrap_or(true),
        "result": call_val,
        "url": s.url,
        "title": s.title,
        "screenshot": s.screenshot
    }))
}

pub(crate) async fn call_webmcp(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<WebMcpCallRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let tool_name = body.tool.trim();
    if tool_name.is_empty() || tool_name.len() > 128 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid WebMCP tool name." })),
        )
            .into_response();
    }
    match execute_webmcp_inner(&state, tool_name, &body.args, body.approved).await {
        Ok(payload) => Json(payload).into_response(),
        Err((code, msg)) => (code, Json(json!({ "error": msg }))).into_response(),
    }
}

pub(crate) async fn get_memory(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = match memory_path(&state) {
        Ok(path) => path,
        Err(err) => return folder_error(err),
    };
    let content = read_memory_file(&path);
    Json(json!({
        "path": path.display().to_string(),
        "content": content
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct SaveMemoryRequest {
    content: String,
    #[serde(default)]
    append: bool,
}

pub(crate) async fn save_memory(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<SaveMemoryRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = match memory_path(&state) {
        Ok(path) => path,
        Err(err) => return folder_error(err),
    };
    let next_content = if body.append {
        let existing = read_memory_file(&path);
        if existing.trim().is_empty() {
            body.content
        } else {
            format!("{}\n{}", existing.trim_end(), body.content)
        }
    } else {
        body.content
    };
    if next_content.len() > MAX_MEMORY_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Memory file exceeds 64 KiB limit." })),
        )
            .into_response();
    }
    if let Some(parent) = path.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed creating .recode/field: {err}") })),
        )
            .into_response();
    }
    if let Err(err) = std::fs::write(&path, &next_content) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed writing memory.md: {err}") })),
        )
            .into_response();
    }
    Json(json!({
        "path": path.display().to_string(),
        "content": next_content
    }))
    .into_response()
}

pub(crate) async fn get_routines(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = match routines_path(&state) {
        Ok(path) => path,
        Err(err) => return folder_error(err),
    };
    let routines = read_routines_file(&path);
    Json(json!({
        "path": path.display().to_string(),
        "routines": routines
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct SaveRoutineRequest {
    #[serde(default)]
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    steps: Vec<RoutineStep>,
}

pub(crate) async fn save_routine(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<SaveRoutineRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let name = body.name.trim();
    if name.is_empty() || name.len() > 80 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Routine name must be between 1 and 80 characters." })),
        )
            .into_response();
    }
    if body.steps.is_empty() || body.steps.len() > 16 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Routine must contain 1 to 16 steps." })),
        )
            .into_response();
    }
    for step in &body.steps {
        if step.action == "navigate"
            && let Err(err) = validate_safe_url(&step.target)
        {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
        }
    }

    let id = if body.id.trim().is_empty() {
        let mut slug: String = name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        slug.truncate(32);
        slug.trim_matches('-').to_string()
    } else {
        body.id.trim().to_string()
    };

    let path = match routines_path(&state) {
        Ok(path) => path,
        Err(err) => return folder_error(err),
    };
    let mut routines = read_routines_file(&path);
    let entry = FieldRoutine {
        id: if id.is_empty() {
            "routine".to_string()
        } else {
            id
        },
        name: name.to_string(),
        description: body.description.trim().to_string(),
        steps: body.steps,
    };
    if let Some(pos) = routines.iter().position(|r| r.id == entry.id) {
        routines[pos] = entry;
    } else {
        if routines.len() >= MAX_ROUTINES {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Maximum saved routines limit (32) reached." })),
            )
                .into_response();
        }
        routines.push(entry);
    }
    if let Err(err) = write_routines_file(&path, &routines) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        )
            .into_response();
    }
    Json(json!({
        "path": path.display().to_string(),
        "routines": routines
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct RoutineIdRequest {
    id: String,
    #[serde(default)]
    approved: bool,
}

pub(crate) async fn delete_routine(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<RoutineIdRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = match routines_path(&state) {
        Ok(path) => path,
        Err(err) => return folder_error(err),
    };
    let mut routines = read_routines_file(&path);
    routines.retain(|r| r.id != body.id.trim());
    if let Err(err) = write_routines_file(&path, &routines) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        )
            .into_response();
    }
    Json(json!({ "routines": routines })).into_response()
}

fn routine_step_to_action_req(step: &RoutineStep) -> ActionRequest {
    let args = &step.args;
    ActionRequest {
        action: step.action.clone(),
        x: args.get("x").and_then(Value::as_f64),
        y: args.get("y").and_then(Value::as_f64),
        delta_y: args.get("delta_y").and_then(Value::as_f64),
        text: args
            .get("text")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                if matches!(step.action.as_str(), "wait_for" | "press" | "type") {
                    step.target.clone()
                } else {
                    String::new()
                }
            }),
        press_enter: args
            .get("press_enter")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ref_id: args
            .get("ref")
            .or_else(|| args.get("ref_id"))
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| {
                let t = step.target.trim();
                (t.starts_with('@')
                    || t.starts_with('e') && t[1..].chars().all(|c| c.is_ascii_digit()))
                .then(|| t.to_string())
            }),
        selector: args
            .get("selector")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| {
                let t = step.target.trim();
                (!t.is_empty()
                    && !t.starts_with('@')
                    && !matches!(step.action.as_str(), "wait_for" | "press" | "type"))
                .then(|| t.to_string())
            }),
        value: args
            .get("value")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        key: args
            .get("key")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        direction: args
            .get("direction")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        timeout_ms: args.get("timeout_ms").and_then(Value::as_u64),
        full_page: args
            .get("full_page")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

pub(crate) async fn run_routine(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<RoutineIdRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let routines = match routines_path(&state) {
        Ok(path) => read_routines_file(&path),
        Err(err) => return folder_error(err),
    };
    let Some(routine) = routines.into_iter().find(|r| r.id == body.id.trim()) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Routine not found." })),
        )
            .into_response();
    };
    if let Err(err) = state.field_manager.ensure_started(&state.http_client).await {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }
    let mut logs = Vec::new();
    let mut paused_for_human = false;

    for step in &routine.steps {
        let act = step.action.trim().to_ascii_lowercase();
        match act.as_str() {
            "navigate" => {
                let valid = match validate_safe_url(&step.target) {
                    Ok(u) => u,
                    Err(e) => {
                        return (StatusCode::BAD_REQUEST, Json(json!({ "error": e })))
                            .into_response();
                    }
                };
                if let Err(msg) = check_origin_allowed(&state, &valid).await {
                    return (StatusCode::FORBIDDEN, Json(json!({ "error": msg }))).into_response();
                }
                let mut guard = state.field_manager.inner.lock().await;
                if let Some(ref mut s) = guard.session {
                    s.last_extract = None;
                    let _ = s
                        .cdp_call("Page.navigate", json!({ "url": valid.as_str() }))
                        .await;
                    s.wait_for_page_ready(3000).await;
                    let _ = s.refresh_state().await;
                    logs.push(json!({ "action": "navigate", "url": s.url, "title": s.title }));
                    if s.control_mode == "needs_human" {
                        paused_for_human = true;
                        break;
                    }
                }
            }
            "webmcp_call" => {
                match execute_webmcp_inner(&state, &step.target, &step.args, body.approved).await {
                    Ok(res) => logs.push(
                        json!({ "action": "webmcp_call", "tool": step.target, "result": res }),
                    ),
                    Err((code, err)) => {
                        return (code, Json(json!({ "error": err }))).into_response();
                    }
                }
            }
            "snapshot" | "click_ref" | "click" | "double_click" | "hover" | "fill" | "select"
            | "press" | "scroll" | "wait_for" | "extract" | "type" => {
                let req = routine_step_to_action_req(step);
                let mut guard = state.field_manager.inner.lock().await;
                if let Some(ref mut s) = guard.session {
                    if let Err(err) = execute_session_action(s, &req).await {
                        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err })))
                            .into_response();
                    }
                    logs.push(json!({ "action": act, "url": s.url, "title": s.title }));
                    if s.control_mode == "needs_human" {
                        paused_for_human = true;
                        break;
                    }
                }
            }
            other => {
                logs.push(json!({ "action": other, "skipped": true }));
            }
        }
    }

    let global = global_browser_policy(&state);
    let mut snap = state
        .field_manager
        .snapshot_with_global_policy(&state.http_client, &global)
        .await;
    if let Some(obj) = snap.as_object_mut() {
        obj.insert("routine_logs".to_string(), Value::Array(logs));
        obj.insert(
            "paused_for_human".to_string(),
            Value::Bool(paused_for_human),
        );
    }
    Json(snap).into_response()
}
