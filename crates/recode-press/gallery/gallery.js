"use strict";

// The Pressings gallery. Every piece of text from a pressing (titles, labels, authors) reaches the
// page through textContent, never as HTML: pages and titles are written by agents, and this page
// holds the API token.

(function () {
  const M = globalThis.PressingsModel;
  const TOKEN_KEY = "recode-pressings-token";
  const PARENT_ORIGIN = /^http:\/\/127\.0\.0\.1:\d+$/;
  const RETRY_MS = 2000;
  const $ = (id) => document.getElementById(id);

  const state = { token: null, kind: "all", query: "", deleted: false, list: null, open: null, version: null, parentOrigin: null, mode: null };

  function el(tag, props, ...children) {
    const node = document.createElement(tag);
    for (const [key, value] of Object.entries(props || {})) {
      if (key === "on") for (const [event, fn] of Object.entries(value)) node.addEventListener(event, fn);
      else if (key === "class") node.className = value;
      else if (value === true) node.setAttribute(key, "");
      else if (value !== false && value != null) node.setAttribute(key, String(value));
    }
    for (const child of children.flat()) {
      if (child != null && child !== false) node.append(child instanceof Node ? child : String(child));
    }
    return node;
  }

  // ---- token and API --------------------------------------------------------------------------

  function takeToken() {
    const fromHash = M.tokenFromHash(location.hash);
    if (fromHash) {
      sessionStorage.setItem(TOKEN_KEY, fromHash);
      history.replaceState(null, "", location.pathname + location.search);
    }
    return fromHash || sessionStorage.getItem(TOKEN_KEY);
  }

  async function api(path, options) {
    const init = Object.assign({ headers: {} }, options || {});
    init.headers.Authorization = `Bearer ${state.token}`;
    if (init.json !== undefined) {
      init.method = init.method || "POST";
      init.headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(init.json);
      delete init.json;
    }
    const reply = await fetch(path, init);
    if (reply.status === 401) {
      sessionStorage.removeItem(TOKEN_KEY);
      showNoToken();
      throw new Error("The gallery token is missing or out of date.");
    }
    const body = await reply.json().catch(() => ({}));
    if (!reply.ok) throw new Error(body.error || `The server answered ${reply.status}.`);
    return body;
  }

  const post = (path, json) => api(path, { method: "POST", json: json || {} });

  function notice(text, isError) {
    const box = $("notice");
    box.textContent = text || "";
    box.classList.toggle("error", Boolean(isError));
  }

  function showNoToken() {
    $("shell").hidden = true;
    $("no-token").hidden = false;
  }

  // ---- theme ----------------------------------------------------------------------------------

  function currentMode() {
    return state.mode || (matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark");
  }

  window.addEventListener("message", (event) => {
    if (event.source !== window.parent || window.parent === window) return;
    if (!PARENT_ORIGIN.test(event.origin)) return;
    const data = event.data || {};
    if (data.type !== "recode:pressings:theme" || typeof data.vars !== "object") return;
    state.parentOrigin = event.origin;
    const names = ["bg", "panel", "card", "text", "muted", "border", "accent"];
    for (const name of names) {
      const value = data.vars[name];
      if (typeof value === "string" && value.length < 80 && !/[;{}]/.test(value)) {
        document.documentElement.style.setProperty(`--${name}`, value);
      }
    }
    state.mode = M.modeFromColor(data.vars.bg);
    document.documentElement.dataset.mode = state.mode;
    if (state.open) renderFrame();
  });

  // ---- sidebar --------------------------------------------------------------------------------

  function renderSidebar(response) {
    $("kinds").replaceChildren(
      ...M.sidebarCounts(response).map((row) =>
        el("li", {}, el("button", {
          class: "side-item", "aria-current": !state.deleted && state.kind === row.key ? "page" : false,
          on: { click: () => choose({ kind: row.key, deleted: false }) },
        }, el("span", {}, row.label), el("span", { class: "count" }, row.count))),
      ),
    );
    $("recent").replaceChildren(
      ...(response.recent || []).map((item) =>
        el("li", {}, el("button", { class: "side-item recent", on: { click: () => openPressing(item.id) } }, item.title)),
      ),
    );
    $("deleted-view").setAttribute("aria-current", state.deleted ? "page" : "false");
  }

  function choose(change) {
    Object.assign(state, change, { open: null });
    load();
  }

  // ---- grid -----------------------------------------------------------------------------------

  function card(summary) {
    const now = Date.now();
    const open = el("button", { class: "card", on: { click: () => openPressing(summary.id) } },
      el("span", { class: "thumb", "aria-hidden": "true" }, el("span", {}, summary.title)),
      el("span", { class: "card-title" }, summary.title),
      el("span", { class: "meta" }, state.deleted ? `deleted · ${summary.kind}` : M.cardMeta(summary, now)));
    const parts = [open];
    if (state.deleted) {
      parts.push(el("div", { class: "card-actions" },
        el("button", { class: "small", on: { click: () => act(`/api/pressings/${summary.id}/undelete`, "Brought back.") } }, "Bring back")));
    } else if (summary.delete_requested_by) {
      parts.push(el("div", { class: "ask-banner", role: "group", "aria-label": "Delete request" },
        el("span", {}, `${summary.delete_requested_by} asked to delete this`),
        el("button", { class: "small danger", on: { click: () => act(`/api/pressings/${summary.id}/delete`, "Deleted. Find it under Deleted for 30 days.") } }, "Delete"),
        el("button", { class: "small", on: { click: () => act(`/api/pressings/${summary.id}/keep`, "Kept.") } }, "Keep")));
    }
    return el("div", { class: "card-wrap" }, parts);
  }

  function renderGrid() {
    const list = state.list || [];
    $("heading").textContent = state.deleted ? "Deleted" : state.kind === "all" ? "All pressings" : "Pages";
    $("grid").replaceChildren(...list.map(card));
    $("empty").hidden = list.length > 0;
    $("empty").textContent = state.deleted
      ? "Nothing deleted in the last 30 days."
      : state.query ? "No pressing has every word of that search in its title."
        : "No pressings yet. Ask an agent to publish one, or upload files.";
  }

  async function act(path, done) {
    try {
      await post(path);
      notice(done);
      await load();
    } catch (error) {
      notice(error.message, true);
    }
  }

  async function load() {
    const params = new URLSearchParams();
    if (state.kind !== "all") params.set("kind", state.kind);
    if (state.query) params.set("q", state.query);
    if (state.deleted) params.set("deleted", "1");
    try {
      const response = await api(`/api/pressings?${params}`);
      state.list = response.pressings;
      renderSidebar(response);
      if (state.open) await openPressing(state.open.summary.id, true);
      else showGrid();
    } catch (error) {
      notice(error.message, true);
    }
  }

  function showGrid() {
    $("view").hidden = true;
    $("browse").hidden = false;
    renderGrid();
  }

  // ---- page view ------------------------------------------------------------------------------

  async function openPressing(id, keepVersion) {
    try {
      const detail = await api(`/api/pressings/${encodeURIComponent(id)}`);
      const sameOne = state.open && state.open.summary.id === id;
      state.open = detail;
      if (!(keepVersion && sameOne && state.version)) state.version = detail.summary.version;
      renderView();
    } catch (error) {
      if (keepVersion) { state.open = null; showGrid(); }
      notice(error.message, true);
    }
  }

  function pageUrl() {
    return `/p/${encodeURIComponent(state.open.summary.id)}/v/${state.version}/`;
  }

  function renderFrame() {
    $("frame").src = `${pageUrl()}?theme=${currentMode()}`;
  }

  function renderView() {
    const { summary, versions } = state.open;
    $("browse").hidden = true;
    $("view").hidden = false;
    $("view-title").textContent = summary.title;
    $("open-window").href = pageUrl();
    $("restore").hidden = state.version === summary.version;
    $("restore").textContent = `Restore version ${state.version}`;
    confirmDelete(false);
    const now = Date.now();
    $("versions").replaceChildren(...versions.map((v) =>
      el("li", {}, el("button", {
        class: "version", "aria-current": v.number === state.version ? "true" : false,
        on: { click: () => { state.version = v.number; renderView(); } },
      },
      el("span", { class: "v-number" }, `v${v.number}`),
      el("span", { class: "v-label" }, M.versionCaption(v, summary.version)),
      el("span", { class: "meta" }, `${v.author} · ${M.relativeTime(now, v.created_at_ms)}`)))));
    renderFrame();
  }

  function confirmDelete(asking) {
    $("delete").hidden = asking;
    $("delete-confirm").hidden = !asking;
  }

  // ---- new: ask and upload --------------------------------------------------------------------

  function toggleMenu(open) {
    $("new-menu").hidden = !open;
    $("new").setAttribute("aria-expanded", String(open));
  }

  function readBase64(file) {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result).replace(/^data:[^,]*,/, ""));
      reader.onerror = () => reject(new Error(`Could not read ${file.name}.`));
      reader.readAsDataURL(file);
    });
  }

  async function upload(input) {
    toggleMenu(false);
    const chosen = Array.from(input.files || []);
    input.value = "";
    if (!chosen.length) return;
    const all = chosen.map((f) => ({ name: f.name, relative: f.webkitRelativePath || "", file: f }));
    const items = M.visibleUploads(all);
    const hidden = all.length - items.length;
    const left = hidden ? ` (leaving out ${hidden} hidden file${hidden === 1 ? "" : "s"})` : "";
    if (!items.length) {
      notice("Nothing to upload: every file chosen is hidden.", true);
      return;
    }
    const paths = M.placeUploads(items);
    try {
      notice(`Uploading ${items.length} file${items.length === 1 ? "" : "s"}${left}…`);
      const files = await Promise.all(items.map(async (item, i) => ({ path: paths[i], base64: await readBase64(item.file) })));
      const published = await post("/api/pressings", { title: M.uploadTitle(items), files });
      notice("Published.");
      Object.assign(state, { kind: "all", deleted: false });
      await load();
      await openPressing(published.id);
    } catch (error) {
      notice(error.message, true);
    }
  }

  // ---- live updates ---------------------------------------------------------------------------

  async function watchChanges() {
    let since = null;
    for (;;) {
      try {
        const reply = await api(`/api/wait?since=${since === null ? -1 : since}`);
        if (since !== null && reply.data_version !== since) await load();
        since = reply.data_version;
      } catch (error) {
        if ($("no-token").hidden === false) return;
        await new Promise((resolve) => setTimeout(resolve, RETRY_MS));
      }
    }
  }

  // ---- start ----------------------------------------------------------------------------------

  function wire() {
    const embedded = window.parent !== window;
    $("ask").hidden = !embedded;
    $("new").addEventListener("click", () => toggleMenu($("new-menu").hidden));
    document.addEventListener("keydown", (e) => { if (e.key === "Escape") toggleMenu(false); });
    $("ask").addEventListener("click", () => {
      toggleMenu(false);
      window.parent.postMessage({ type: "recode:pressings:ask" }, state.parentOrigin || "*");
    });
    $("upload").addEventListener("change", (e) => upload(e.target));
    $("upload-folder").addEventListener("change", (e) => upload(e.target));
    $("deleted-view").addEventListener("click", () => choose({ deleted: true }));
    $("search").addEventListener("input", (e) => {
      clearTimeout(wire.searchTimer);
      wire.searchTimer = setTimeout(() => choose({ query: e.target.value.trim() }), 200);
    });
    $("back").addEventListener("click", () => { state.open = null; showGrid(); });
    $("restore").addEventListener("click", async () => {
      try {
        const done = await post(`/api/pressings/${state.open.summary.id}/restore`, { version: state.version });
        notice(`Version ${state.version} is live again as version ${done.version}.`);
        state.version = done.version;
        await load();
      } catch (error) { notice(error.message, true); }
    });
    $("delete").addEventListener("click", () => confirmDelete(true));
    $("delete-no").addEventListener("click", () => confirmDelete(false));
    $("delete-yes").addEventListener("click", async () => {
      const id = state.open.summary.id;
      state.open = null;
      await act(`/api/pressings/${id}/delete`, "Deleted. Find it under Deleted for 30 days.");
    });
    $("stop").addEventListener("click", async () => {
      try {
        await post("/api/stop");
        $("shell").hidden = true;
        $("stopped").hidden = false;
      } catch (error) { notice(error.message, true); }
    });
  }

  state.token = takeToken();
  if (!state.token) {
    showNoToken();
    return;
  }
  wire();
  load().then(watchChanges);
})();
