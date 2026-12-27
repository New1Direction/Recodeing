//! The scripts that Field runs in a page: tools, elements, targets and extraction.

/// Preload script injected via `Page.addScriptToEvaluateOnNewDocument` so every
/// page tracks imperative `navigator.modelContext` tool registrations while keeping
/// native browser WebMCP intact if present.
pub(super) const WEBMCP_PRELOAD_SCRIPT: &str = r#"(() => {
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
pub(super) const DISCOVER_SCRIPT: &str = r#"(() => {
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
pub(super) const TARGET_RESOLVER_PREFIX: &str = r#"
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

pub(super) const EXTRACT_SCRIPT: &str = r#"(() => {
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
