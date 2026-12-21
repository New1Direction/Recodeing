"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const UI_DIR = path.join(__dirname, "..", "ui");
const NEW_FILES = [
  "rc-icons.js",
  "file-tour.js",
  "orb-fleet.js",
  "multiplayer.js",
  "shared-room.js",
  "app-creator.js",
  "work-receipt.js",
  "live-steer.js",
  "bakeoff.js",
  "ship.js",
  "pins.js",
  "visual-intake.js",
  "phone-pair.js",
  "phone-remote.js",
  "provider-connect.js",
  "composer-context.js",
  "plan-card.js",
  "home-quickstart.js",
  "experience-mode.js",
  "trial-gateway-client.js",
  "studio-hub.js",
  "cloud-multiplayer.css",
  "studio-fullstack.css",
  "builder-launch.css",
];

test("Remote agent, File Tour, and Multiplayer UI assets parse cleanly with zero DOM HTML sinks or legacy names", () => {
  for (const file of NEW_FILES) {
    const src = fs.readFileSync(path.join(UI_DIR, file), "utf8");
    if (file.endsWith(".js")) {
      new vm.Script(src, { filename: file });
    }
    assert.equal(src.includes("inner" + "HTML"), false, `${file} must use pure DOM APIs`);
    assert.equal(src.includes("outer" + "HTML"), false, `${file} must use pure DOM APIs`);
    assert.equal(/\bPuck\b/i.test(src), false, `${file} must not reference legacy name`);
  }
});

test("file-tour.js routes external owner/repo /librarian queries while preserving local symbol queries", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "file-tour.js"), "utf8");
  const sandbox = {
    location: { origin: "http://127.0.0.1:4190", pathname: "/" },
    sessionStorage: { getItem: () => null },
    document: {
      readyState: "complete",
      getElementById: () => null,
      querySelector: () => null,
      createElement: (tag) => ({
        tagName: tag,
        style: {},
        classList: { add() {}, remove() {}, toggle() {} },
        append() {},
        replaceChildren() {},
        addEventListener() {},
        setAttribute() {},
      }),
      addEventListener() {},
    },
    window: {},
    Event: class {},
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(src, sandbox, { filename: "file-tour.js" });

  const parse = sandbox.RecodeFileTour.parseExternalLibrarianInput;
  assert.deepEqual(
    { ...parse("/librarian tokio-rs/axum how does Router::merge work?") },
    { repo: "tokio-rs/axum", query: "how does Router::merge work?" },
  );
  assert.deepEqual(
    { ...parse("/lib https://github.com/serde-rs/json Value enum") },
    { repo: "https://github.com/serde-rs/json", query: "Value enum" },
  );
  assert.equal(parse("/librarian parse_line_local_symbol"), null);
});

test("rebot-home.js exposes Remote agent mode alongside Chat, Walk Away, and Swarm", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "rebot-home.js"), "utf8");
  assert.match(src, /label:\s*"Remote agent"/);
  assert.match(src, /\["chat",\s*"walkaway",\s*"swarm",\s*"orb"\]/);
});

test("macOS native Menu Bar Orb and gemini-agent provider whitelist are wired", () => {
  const macDir = path.join(__dirname, "..", "..", "..", "packaging", "macos");
  const appSwift = fs.readFileSync(path.join(macDir, "RecodeingApp.swift"), "utf8");
  const menuSwift = fs.readFileSync(path.join(macDir, "RecodeingMenuBar.swift"), "utf8");
  assert.match(appSwift, /"gemini-agent"/);
  assert.match(appSwift, /RecodeMenuBarController\.shared\.install/);
  assert.match(menuSwift, /NSStatusBar\.system\.statusItem/);
  assert.match(menuSwift, /UNUserNotificationCenter/);
});

test("Studio Hub wires 2-Second QR Phone Pairing and RecodePhonePair", () => {
  const studio = fs.readFileSync(path.join(UI_DIR, "studio-hub.js"), "utf8");
  const pair = fs.readFileSync(path.join(UI_DIR, "phone-pair.js"), "utf8");
  assert.match(studio, /2-Second QR Phone Pairing/);
  assert.match(studio, /RecodePhonePair\?\.openModal/);
  assert.match(pair, /\/api\/phone-pair\/qr\.svg/);
});

test("Browser Studio live folder bridge, Gemini/Ollama BYOK, and Cloud RecodeDB ship UI stay clean", () => {
  const liveSrc = fs.readFileSync(path.join(UI_DIR, "src", "browser_studio_live.ts"), "utf8");
  const gpuSrc = fs.readFileSync(path.join(UI_DIR, "src", "webgpu.ts"), "utf8");
  const shipSrc = fs.readFileSync(path.join(UI_DIR, "ship.js"), "utf8");
  const forbidden = "inner" + "HTML";
  assert.equal(liveSrc.includes(forbidden), false);
  assert.equal(shipSrc.includes(forbidden), false);
  assert.match(liveSrc, /showDirectoryPicker/);
  assert.match(liveSrc, /mode:\s*"readwrite"/);
  assert.match(gpuSrc, /generativelanguage\.googleapis\.com/);
  assert.match(gpuSrc, /127\.0\.0\.1:11434/);
  assert.match(shipSrc, /\/api\/ship\/provision-cloud-db/);
});

test("Studio UI uses custom monochrome SVG icons (rc-icons.js) with zero color emojis", () => {
  const emojiRe = /[\u{1F300}-\u{1FAFF}\u26A1\u2728\u2726]/u;
  for (const file of [...NEW_FILES, "index.html", "rebot-home.js", "walkaway.js", "walkaway-app.js"]) {
    const src = fs.readFileSync(path.join(UI_DIR, file), "utf8");
    for (const line of src.split("\n")) {
      if (line.trim().startsWith("//")) continue;
      assert.equal(emojiRe.test(line), false, `${file} must not contain color emojis: ${line.trim()}`);
    }
  }
  const html = fs.readFileSync(path.join(UI_DIR, "index.html"), "utf8");
  const toolsBlock = html.slice(html.indexOf('id="rail-tools-list"'));
  assert.ok(toolsBlock.includes('id="nav-walkaway"'), "Background Runs must live inside collapsed Tools");
  assert.ok(toolsBlock.includes("Background Runs"), "Walk Away renamed to Background Runs");
});

test("composer-context.js detects multi-line stack traces while ignoring normal prose pastes", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "composer-context.js"), "utf8");
  const sandbox = {
    sessionStorage: { getItem: () => null },
    document: {
      readyState: "complete",
      getElementById: () => null,
      createElement: (tag) => ({
        tagName: tag,
        classList: { add() {}, remove() {}, toggle() {} },
        append() {},
        replaceChildren() {},
        addEventListener() {},
        setAttribute() {},
      }),
      addEventListener() {},
    },
    Event: class {},
    setTimeout,
    clearTimeout,
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(src, sandbox, { filename: "composer-context.js" });

  const trace = sandbox.RecodeComposerContext.detectStackTrace(
    "TypeError: Cannot read properties of undefined (reading 'map')\n" +
      "    at renderList (src/components/List.tsx:42:18)\n" +
      "    at App (src/App.tsx:19:5)\n" +
      "    at mountIndeterminateComponent (node_modules/react-dom/index.js:120:3)",
  );
  assert.ok(trace, "expected JS stack trace to be detected");
  assert.match(trace.label, /Stack Trace · 4 lines/);
  assert.match(trace.label, /List\.tsx:42/);

  const prose = sandbox.RecodeComposerContext.detectStackTrace(
    "Line 1\nLine 2\nLine 3\nLine 4 with plain English text only",
  );
  assert.equal(prose, null);
});

test("plan-card.js extracts executable plan steps and home-quickstart.js registers 4 starter blueprints", () => {
  const makeSandbox = () => {
    const sb = {
      sessionStorage: { getItem: () => null },
      document: {
        readyState: "complete",
        getElementById: () => null,
        querySelector: () => null,
        querySelectorAll: () => [],
        createElement: (tag) => ({
          tagName: tag,
          dataset: {},
          classList: { add() {}, remove() {}, toggle() {} },
          append() {},
          replaceChildren() {},
          addEventListener() {},
          setAttribute() {},
        }),
        addEventListener() {},
      },
      Event: class {},
      setTimeout,
      clearTimeout,
    };
    sb.globalThis = sb;
    return sb;
  };

  const planSb = makeSandbox();
  vm.runInNewContext(fs.readFileSync(path.join(UI_DIR, "plan-card.js"), "utf8"), planSb, {
    filename: "plan-card.js",
  });
  const steps = planSb.RecodePlanCard.extractPlanSteps(
    "## Implementation Plan\n1. **Step 1:** Add `/api/orders` endpoint\n2. Wire checkout form\n3. Run integration tests",
    false,
  );
  assert.equal(steps.length, 3);
  assert.equal(steps[0].text, "Add `/api/orders` endpoint");
  assert.equal(
    planSb.RecodePlanCard.extractPlanSteps("Here are two random notes:\n1. Apples\n2. Oranges", false).length,
    0,
  );

  const homeSb = makeSandbox();
  vm.runInNewContext(fs.readFileSync(path.join(UI_DIR, "home-quickstart.js"), "utf8"), homeSb, {
    filename: "home-quickstart.js",
  });
  assert.equal(homeSb.RecodeHomeQuickstart.BLUEPRINTS.length, 4);
});

test("experience-mode.js registers 3 business templates and trial-gateway-client.js validates gateway URLs", () => {
  const mk = (search = "") => {
    const sb = {
      location: { search, href: `https://example.test/app/${search}` },
      localStorage: { getItem: () => null, setItem() {} },
      sessionStorage: { getItem: () => null },
      document: {
        readyState: "complete",
        body: { classList: { toggle() {} } },
        getElementById: () => null,
        querySelector: () => null,
        querySelectorAll: () => [],
        createElement: (tag) => ({
          tagName: tag,
          dataset: {},
          classList: { add() {}, remove() {}, toggle() {} },
          append() {},
          replaceChildren() {},
          addEventListener() {},
          setAttribute() {},
        }),
        addEventListener() {},
      },
      URLSearchParams,
      URL,
      setTimeout: () => 1,
      clearTimeout() {},
    };
    sb.globalThis = sb;
    return sb;
  };

  const expSb = mk("?mode=builder");
  vm.runInNewContext(fs.readFileSync(path.join(UI_DIR, "experience-mode.js"), "utf8"), expSb, {
    filename: "experience-mode.js",
  });
  assert.equal(expSb.RecodeExperienceMode.getMode(), "builder");
  assert.deepEqual(Object.keys(expSb.RecodeExperienceMode.BUSINESS_TEMPLATES), [
    "quotes",
    "inventory",
    "booking",
  ]);

  const gwSb = mk("");
  vm.runInNewContext(fs.readFileSync(path.join(UI_DIR, "trial-gateway-client.js"), "utf8"), gwSb, {
    filename: "trial-gateway-client.js",
  });
  assert.equal(
    gwSb.RecodeTrialGateway.normalizeGatewayUrl("https://cloud.recodeing.com/v1/"),
    "https://cloud.recodeing.com",
  );
  assert.equal(gwSb.RecodeTrialGateway.normalizeGatewayUrl("http://evil.example.com"), "");
  assert.equal(typeof gwSb.RecodeTrialGateway.openBillingPortal, "function");
  assert.equal(typeof gwSb.RecodeTrialGateway.getAuthHeaders, "function");

  const bsSb = mk("");
  vm.runInNewContext(fs.readFileSync(path.join(UI_DIR, "business-starters.js"), "utf8"), bsSb, {
    filename: "business-starters.js",
  });
  for (const id of ["quotes", "inventory", "booking"]) {
    const bundle = bsSb.RecodeBusinessStarters.getStarterBundle(id);
    assert.ok(bundle && bundle.files["index.html"].includes("recode-app-sdk.js"));
    assert.ok(bundle.files["app.js"].includes("RecodeDB.collection"));
  }
  const safeCsv = bsSb.RecodeBusinessStarters.rowsToCsv([
    { client: "Northstar, LLC", formula: "=SUM(1,2)" },
  ]);
  assert.match(safeCsv, /"Northstar, LLC"/);
  assert.match(safeCsv, /'=SUM\(1,2\)/);
});

test("Home/Topbar stay decluttered and backgrounds/themes include turbo GPU & 0ms-switch optimizations", () => {
  const homeQs = fs.readFileSync(path.join(UI_DIR, "home-quickstart.js"), "utf8");
  const expMode = fs.readFileSync(path.join(UI_DIR, "experience-mode.js"), "utf8");
  const trialGw = fs.readFileSync(path.join(UI_DIR, "trial-gateway-client.js"), "utf8");
  const dashCss = fs.readFileSync(path.join(UI_DIR, "dashboard.css"), "utf8");
  const dashJs = fs.readFileSync(path.join(UI_DIR, "dashboard.js"), "utf8");
  const matCss = fs.readFileSync(path.join(UI_DIR, "material.css"), "utf8");

  assert.equal(homeQs.includes("rc-home-quick-connect"), false, "Home must not inject multi-row quick-connect card");
  assert.equal(trialGw.includes("home-view"), false, "Trial gateway strip must live in Models modal only, not Home");
  assert.equal(expMode.includes("rc-builder-top-actions"), false, "Topbar must not add duplicate Preview/QR/Publish buttons");
  assert.equal(expMode.includes("rc-biz-templates"), false, "Builder templates swap .rebot-starters in-place");

  assert.match(dashCss, /data-wp-blurred="true"/);
  assert.match(dashCss, /data-theme-switching="true"/);
  assert.match(dashCss, /data-window-idle="true"/);
  assert.match(dashCss, /contain:\s*strict/);
  assert.match(matCss, /contain:\s*layout paint/);
  assert.match(dashJs, /freezeThemeTransitions/);
  assert.match(dashJs, /grid\.dataset\.gridKey/);

  // Verify RecodeBackdrop groups animated layers into <g> and memoizes identical scene+moment renders.
  const makeNode = (tag) => {
    const attrs = {};
    const children = [];
    return {
      tagName: tag,
      dataset: {},
      hidden: false,
      children,
      get firstElementChild() { return children[0] || null; },
      setAttribute(k, v) { attrs[k] = v; },
      getAttribute(k) { return attrs[k]; },
      append(...nodes) { children.push(...nodes); },
      replaceChildren(...nodes) { children.length = 0; children.push(...nodes); },
    };
  };
  const bkSb = {
    document: {
      createElementNS: (_ns, tag) => makeNode(tag),
      getElementById: () => null,
    },
  };
  bkSb.globalThis = bkSb;
  vm.runInNewContext(fs.readFileSync(path.join(UI_DIR, "backdrop.js"), "utf8"), bkSb, {
    filename: "backdrop.js",
  });
  const container = makeNode("div");
  assert.equal(bkSb.RecodeBackdrop.render(container, "rainy-studio", "night"), true);
  const firstSvg = container.firstElementChild;
  assert.ok(firstSvg && firstSvg.children.some((c) => c.tagName === "g"), "animated elements grouped into <g> layers");
  assert.equal(bkSb.RecodeBackdrop.render(container, "rainy-studio", "night"), true);
  assert.equal(container.firstElementChild, firstSvg, "identical (scene, moment) render reuses existing SVG DOM");
});

test("Native harness auto-activates Trial Gateway only when zero providers exist, and WebGPU tool loop hot-reloads preview", async () => {
  const mkNativeSb = (existingModels) => {
    const calls = [];
    const sb = {
      calls,
      location: { search: "", href: "http://127.0.0.1:4999/" },
      localStorage: { getItem: () => null, setItem() {} },
      sessionStorage: { getItem: () => "tok-1" },
      crypto: { getRandomValues: (arr) => arr.fill(7) },
      fetch: async (url, init = {}) => {
        const body = init.body ? JSON.parse(init.body) : undefined;
        calls.push({ url, method: init.method || "GET", body });
        if (url === "/api/providers") {
          return { ok: true, json: async () => ({ available_models: existingModels }) };
        }
        if (url === "/api/cloud-gateway/request" && body?.path === "/api/trial/status") {
          return {
            ok: true,
            json: async () => ({
              tier: "free",
              ai_ready: true,
              free_remaining: 3,
              free_limit: 3,
              free_model: "gemini-2.5-flash",
            }),
          };
        }
        return { ok: true, json: async () => ({ ok: true }) };
      },
      document: {
        readyState: "complete",
        getElementById: () => null,
        addEventListener() {},
      },
      URLSearchParams,
      URL,
    };
    sb.globalThis = sb;
    return sb;
  };

  // 1. Existing user with Claude/Gemini/ChatGPT plan: zero auto-overwrite of native provider.
  const withPlan = mkNativeSb([{ provider: "claude-agent", model: "claude-opus-5.5" }]);
  vm.runInNewContext(fs.readFileSync(path.join(UI_DIR, "trial-gateway-client.js"), "utf8"), withPlan);
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(
    withPlan.calls.some((c) => c.url === "/api/providers/connect"),
    false,
    "must not overwrite an existing native provider",
  );

  // 2. Brand-new Mac install with zero configured providers: auto-connects 3 Free Builds in native Rust harness.
  const cleanMac = mkNativeSb([]);
  vm.runInNewContext(fs.readFileSync(path.join(UI_DIR, "trial-gateway-client.js"), "utf8"), cleanMac);
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(
    cleanMac.calls.some((c) => c.url === "/api/providers/connect"),
    true,
    "auto-activates Trial Gateway in native harness when zero providers are configured",
  );

  // 3. WebGPU prompt loop routes through RecodeTrialGateway when ai_ready and hot-reloads Live Preview on file edits.
  let previewReloads = 0;
  const files = { "index.html": "<h1>Old Brand</h1>" };
  const wgSb = {
    window: { sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} }, localStorage: { getItem: () => null, setItem() {}, removeItem() {} } },
    navigator: {},
    performance: { now: () => 100 },
    RecodeAppCreator: { reloadPreview: () => { previewReloads += 1; } },
    RecodeTrialGateway: {
      getGatewayUrl: () => "https://recodeing-trial-gateway.rebaserh-web.workers.dev",
      fetchGatewayStatus: async () => ({ tier: "free", ai_ready: true, free_remaining: 3 }),
      chatCompletion: async (messages) => {
        const last = String(messages[messages.length - 1]?.content || "");
        if (last.startsWith("Tool outputs from step")) {
          return { text: "Updated brand heading to Apex Plumbing.", model: "gemini-2.5-flash" };
        }
        return {
          text: 'Updating heading:\n```tool\n{"tool":"write_file","path":"index.html","content":"<h1>Apex Plumbing</h1>"}\n```',
          model: "gemini-2.5-flash",
        };
      },
    },
  };
  wgSb.globalThis = wgSb;
  vm.runInNewContext(fs.readFileSync(path.join(UI_DIR, "webgpu.js"), "utf8"), wgSb);
  const wasmMock = {
    ws_list_files: () => JSON.stringify(Object.keys(files)),
    ws_read_file: (p) => JSON.stringify({ ok: Boolean(files[p]), content: files[p] || "" }),
    ws_write_file: (p, c) => { files[p] = c; return JSON.stringify({ ok: true }); },
  };
  const out = await wgSb.RecodeWebGPU.runBrowserPrompt("Set company name to Apex Plumbing", wasmMock);
  assert.equal(files["index.html"], "<h1>Apex Plumbing</h1>");
  assert.equal(previewReloads, 1, "Live Split Preview reloads automatically after workspace write_file");
  assert.match(out.text, /Apex Plumbing/);
});

test("live-steer.js performs zero idle HTTP polling and injects no duplicate second text input", async () => {
  let fetches = 0;
  const created = [];
  const mkNode = (tag) => {
    const node = {
      tagName: tag.toUpperCase(),
      className: "",
      id: "",
      hidden: false,
      textContent: "",
      childElementCount: 0,
      children: [],
      classList: { contains: (c) => c === "is-idle", toggle() {} },
      append(...kids) { this.children.push(...kids); this.childElementCount = this.children.length; },
      replaceChildren(...kids) { this.children = [...kids]; this.childElementCount = kids.length; },
      insertBefore(n) { this.children.push(n); this.childElementCount = this.children.length; },
      addEventListener() {},
      isConnected: true,
    };
    created.push(node);
    return node;
  };
  const composerParent = mkNode("div");
  const composer = mkNode("form");
  composer.parentElement = composerParent;
  const stateNode = mkNode("span");
  stateNode.textContent = "Ready";

  const sb = {
    sessionStorage: { getItem: () => "tok" },
    fetch: async () => { fetches += 1; return { ok: true, json: async () => ({ active: false }) }; },
    setInterval: () => { throw new Error("must not start polling interval while idle"); },
    clearInterval() {},
    document: {
      readyState: "complete",
      hidden: false,
      createElement: mkNode,
      getElementById: (id) => (id === "composer" ? composer : id === "state" ? stateNode : null),
      addEventListener() {},
    },
  };
  sb.window = sb;
  sb.globalThis = sb;
  vm.runInNewContext(fs.readFileSync(path.join(UI_DIR, "live-steer.js"), "utf8"), sb);
  await new Promise((r) => setTimeout(r, 15));
  assert.equal(fetches, 0, "zero HTTP requests to /api/tools/stream while idle");
  assert.equal(
    created.some((n) => n.tagName === "INPUT"),
    false,
    "must not create a duplicate second text input above #composer",
  );
  assert.equal(typeof sb.RecodeLiveSteer.steerNow, "function");
});

test("provider-connect.js unifies Test button into Lead model header and embeds Ollama/CLI actions in Accounts without duplicate bar", () => {
  const byId = new Map();
  const mkNode = (tag) => {
    const node = {
      tagName: String(tag).toUpperCase(),
      id: "",
      className: "",
      hidden: false,
      textContent: "",
      dataset: {},
      children: [],
      parentElement: null,
      classList: {
        _set: new Set(),
        add(...cs) { cs.forEach((c) => this._set.add(c)); },
        contains(c) { return this._set.has(c) || String(node.className).split(/\s+/).includes(c); },
      },
      setAttribute() {},
      addEventListener() {},
      append(...kids) {
        for (const k of kids) { if (k && typeof k === "object") k.parentElement = this; this.children.push(k); if (k?.id) byId.set(k.id, k); }
      },
      replaceChildren(...kids) { this.children = []; this.append(...kids); },
      insertBefore(n, ref) {
        n.parentElement = this;
        const idx = this.children.indexOf(ref);
        if (idx >= 0) this.children.splice(idx, 0, n);
        else this.children.push(n);
        if (n?.id) byId.set(n.id, n);
      },
      querySelector(sel) {
        const walk = (el) => {
          for (const ch of el.children || []) {
            if (sel === ".mp-row-body" && String(ch.className).includes("mp-row-body")) return ch;
            if (sel === ".mp-hint" && String(ch.className).includes("mp-hint")) return ch;
            if (sel === "[data-rc-cli-launch]" && ch.dataset?.rcCliLaunch) return ch;
            if (sel === "[data-rc-ollama-box]" && ch.dataset?.rcOllamaBox) return ch;
            if (sel === "[data-rc-trial-strip]" && ch.dataset?.rcTrialStrip) return ch;
            const m = sel.match(/^details\[data-provider="([^"]+)"\]$/);
            if (m && ch.tagName === "DETAILS" && ch.dataset?.provider === m[1]) return ch;
            const sub = walk(ch);
            if (sub) return sub;
          }
          return null;
        };
        return walk(this);
      },
    };
    return node;
  };

  const leadField = mkNode("div");
  const leadLabel = mkNode("span");
  leadLabel.id = "orch-lead-label";
  leadField.append(leadLabel);

  const list = mkNode("div");
  list.id = "providers-list";
  byId.set("providers-list", list);

  for (const pid of ["claude-agent", "gemini-agent", "local"]) {
    const row = mkNode("details");
    row.className = "mp-row acct";
    row.dataset.provider = pid;
    const body = mkNode("div");
    body.className = "mp-row-body";
    const hint = mkNode("p");
    hint.className = "mp-hint";
    body.append(hint);
    row.append(body);
    list.append(row);
  }

  const sb = {
    sessionStorage: { getItem: () => "tok" },
    localStorage: { getItem: () => "", setItem() {} },
    location: { search: "", href: "http://127.0.0.1:4190/" },
    fetch: async () => ({ ok: true, json: async () => ({ ollama_running: true, ollama_models: ["qwen3:8b"] }) }),
    document: {
      readyState: "complete",
      createElement: mkNode,
      getElementById: (id) => byId.get(id) || null,
      querySelector: () => null,
      addEventListener() {},
    },
  };
  sb.window = sb;
  sb.globalThis = sb;
  vm.runInNewContext(fs.readFileSync(path.join(UI_DIR, "provider-connect.js"), "utf8"), sb);
  assert.equal(byId.has("rc-provider-connect-bar"), false, "no duplicate setup card above Accounts");
  assert.equal(byId.has("rc-conn-ping-btn"), true, "Test button mounted in Lead model header");
  assert.equal(leadLabel.parentElement.className, "rc-lead-head-row");
  assert.ok(list.querySelector('details[data-provider="claude-agent"]').querySelector("[data-rc-cli-launch]"));
  assert.ok(list.querySelector('details[data-provider="local"]').querySelector("[data-rc-ollama-box]"));
  assert.equal(byId.has("rc-ollama-pull-btn"), true);
});
