"use strict";

// The Pressings gallery. Every piece of text from a pressing (titles, labels, authors) reaches the
// page through textContent, never as HTML: pages and titles are written by agents, and this page
// holds the API token.

(function () {
  const M = globalThis.PressingsModel;
  const TOKEN_KEY = "recode-pressings-token";
  const PARENT_ORIGIN = /^http:\/\/127\.0\.0\.1:\d+$/;
  const RETRY_MS = 2000;
  const SEARCH_DELAY_MS = 200;
  const MENUS = [["new", "new-menu"], ["serving", "serving-menu"]];
  const $ = (id) => document.getElementById(id);
  const embedded = window.parent !== window;
  if (embedded) document.documentElement.dataset.embedded = "";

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
    if (data.type !== "recode:pressings:theme") return;
    // Compared with the mode the cards were drawn in, so the first message does not load every
    // preview twice.
    const update = M.themeUpdate(data.vars, currentMode());
    if (!update) return;
    state.parentOrigin = event.origin;
    // Every value is set or cleared, so a material turned off in the dashboard goes away here.
    for (const [name, value] of Object.entries(update.style)) {
      if (value === null) document.documentElement.style.removeProperty(name);
      else document.documentElement.style.setProperty(name, value);
    }
    state.mode = update.mode;
    document.documentElement.dataset.mode = update.mode;
    if (!update.redraw) return;
    if (state.open) renderFrame();
    else if (state.list) renderGrid();
  });

  // ---- tabs -----------------------------------------------------------------------------------

  function tab(label, count, pressed, change) {
    return el("button", { class: "tab", type: "button", "aria-pressed": String(pressed), on: { click: () => choose(change) } },
      label, count === null ? null : el("span", { class: "count" }, count));
  }

  function renderTabs(response) {
    const kinds = M.tabCounts(response).map((row) =>
      tab(row.label, row.count, !state.deleted && state.kind === row.key, { kind: row.key, deleted: false }));
    $("tabs").replaceChildren(...kinds, tab("Deleted", null, state.deleted, { deleted: true }));
  }

  function choose(change) {
    Object.assign(state, change, { open: null });
    load();
  }

  // ---- grid -----------------------------------------------------------------------------------

  function card(summary) {
    const now = Date.now();
    // A deleted pressing's pages are no longer served, so its card has no preview.
    const preview = state.deleted ? null : el("iframe", M.previewFrame(summary, currentMode()));
    const parts = [
      el("div", { class: "thumb", "aria-hidden": "true" }, preview),
      el("div", { class: "card-text" },
        el("button", { class: "card-open", type: "button", on: { click: () => openPressing(summary.id) } }, summary.title),
        el("span", { class: "meta" }, state.deleted ? `deleted · ${summary.kind}` : M.cardMeta(summary, now))),
    ];
    if (state.deleted) {
      parts.push(el("div", { class: "card-actions" },
        el("button", { class: "button small", type: "button", on: { click: () => act(`/api/pressings/${summary.id}/undelete`, "Brought back.") } }, "Bring back")));
    } else if (summary.delete_requested_by) {
      parts.push(el("div", { class: "ask-banner", role: "group", "aria-label": "Delete request" },
        el("span", {}, `${summary.delete_requested_by} asked to delete this`),
        el("button", { class: "button small danger", type: "button", on: { click: () => act(`/api/pressings/${summary.id}/delete`, "Deleted. Find it under Deleted for 30 days.") } }, "Delete"),
        el("button", { class: "button small", type: "button", on: { click: () => act(`/api/pressings/${summary.id}/keep`, "Kept.") } }, "Keep")));
    }
    return el("article", { class: "card" }, parts);
  }

  /** What the browse area says when it has no cards, and whether to offer a way to make one. */
  function emptyState() {
    if (state.deleted) return ["Nothing deleted", "A deleted pressing stays here for 30 days, then goes for good.", false];
    if (state.query) return ["No matches", "A pressing shows here when its title has every word you searched for.", false];
    return ["No pressings yet", "Ask an agent to make a page and publish it, or upload an HTML file or a folder.", true];
  }

  function renderGrid() {
    const list = state.list || [];
    $("grid").replaceChildren(...list.map(card));
    const [title, text, canMake] = emptyState();
    $("empty").hidden = list.length > 0;
    $("empty-title").textContent = title;
    $("empty-text").textContent = text;
    $("empty-actions").hidden = !canMake;
  }

  /**
   * Scale every preview to its card: one measurement, since all cards are the same width. The
   * width a preview is drawn at is gallery.css's --preview-width.
   */
  function watchPreviewSize() {
    const grid = $("grid");
    const measure = () => {
      const thumb = grid.querySelector(".thumb");
      const drawnAt = parseFloat(getComputedStyle(grid).getPropertyValue("--preview-width"));
      if (thumb && thumb.clientWidth && drawnAt > 0) grid.style.setProperty("--preview-scale", String(thumb.clientWidth / drawnAt));
    };
    new ResizeObserver(measure).observe(grid);
    new MutationObserver(measure).observe(grid, { childList: true });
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
      renderTabs(response);
      if (state.open) await openPressing(state.open.summary.id, true);
      else showGrid();
    } catch (error) {
      notice(error.message, true);
    }
  }

  function showGrid() {
    $("view").hidden = true;
    $("browse").hidden = false;
    $("shell").classList.remove("is-viewing");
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
    $("shell").classList.add("is-viewing");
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

  function setMenu(buttonId, menuId, open) {
    $(menuId).hidden = !open;
    $(buttonId).setAttribute("aria-expanded", String(open));
  }

  function closeMenus() {
    for (const [buttonId, menuId] of MENUS) setMenu(buttonId, menuId, false);
  }

  function askAgent() {
    closeMenus();
    window.parent.postMessage({ type: "recode:pressings:ask" }, state.parentOrigin || "*");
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
    closeMenus();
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

  function wireMenus() {
    for (const [buttonId, menuId] of MENUS) {
      $(buttonId).addEventListener("click", () => {
        const opening = $(menuId).hidden;
        closeMenus();
        setMenu(buttonId, menuId, opening);
      });
    }
    // Escape hands focus back to the button that opened the menu, not to an item now hidden.
    document.addEventListener("keydown", (e) => {
      if (e.key !== "Escape") return;
      const open = MENUS.find(([, menuId]) => !$(menuId).hidden);
      closeMenus();
      if (open) $(open[0]).focus();
    });
    document.addEventListener("click", (e) => { if (!e.target.closest(".menu-wrap")) closeMenus(); });
    // A click in the dashboard around the frame never reaches this page; the frame losing focus does.
    window.addEventListener("blur", closeMenus);
  }

  function wire() {
    wireMenus();
    watchPreviewSize();
    $("ask").hidden = !embedded;
    $("empty-ask").hidden = !embedded;
    $("ask").addEventListener("click", askAgent);
    $("empty-ask").addEventListener("click", askAgent);
    for (const id of ["upload", "upload-folder", "empty-upload"]) $(id).addEventListener("change", (e) => upload(e.target));
    $("search").addEventListener("input", (e) => {
      clearTimeout(wire.searchTimer);
      wire.searchTimer = setTimeout(() => choose({ query: e.target.value.trim() }), SEARCH_DELAY_MS);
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
      closeMenus();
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
