"use strict";

// Live wallpapers for the dashboard: built-in generative scenes, the person's own videos and
// images, and self-contained HTML/WebGL pages.
//
// What makes this more than a background:
//   - it is ambient status: the wallpaper gets busier while the agent works, pulses when a turn
//     finishes, and flashes on failure, so you can tell what is happening without reading;
//   - an HTML wallpaper is someone else's program, so it runs in a sandboxed frame with no
//     network and no access to this page;
//   - it stays out of the way: paused when the window is hidden, a single still frame under
//     "reduce motion", rendered below full resolution, and always behind a legibility scrim.
//
// The scenes themselves and the player that runs them live in wallpaper-scenes.js
// (`RecodeScenes`); this file owns the layer, the library of files and the picker.
//
// Limits: a wallpaper still costs GPU and battery while visible. Browsers decide which video
// codecs play. An HTML wallpaper only reacts if it listens for the documented message.

(() => {
  const scenes = globalThis.RecodeScenes;
  const STORAGE_KEY = "recode-wallpaper";
  const DEFAULT_SELECTION = { source: "none", dim: 35, blur: 0, reactive: true };
  const MAX_DIM = 90;
  const MAX_BLUR = 40;
  const SAVE_DEBOUNCE_MS = 350;
  const CROSSFADE_MS = 700;
  const REST_ACTIVITY = 0.12;
  const THUMB_WIDTH = 240;
  const THUMB_HEIGHT = 135;
  const SAMPLE_SIZE = 8; // pixels per side when averaging the wallpaper's colour

  // How busy each dashboard status reads, 0 (resting) to 1 (flat out).
  const ACTIVITY_BY_STATUS = [
    [/fail|error|attention|interrupt/i, 0.3, "alert"],
    [/working|consulting|searching|forking|switching|updating|starting|preparing|finishing/i, 0.9, "busy"],
    [/ready|forked|ended|stopped|handoff/i, REST_ACTIVITY, "rest"],
  ];

  // Picker groups, in display order. "yours" holds the person's own files.
  const FAMILIES = [
    ["all", "All"],
    ["craft", "Craft"],
    ["living", "Living"],
    ["optics", "Optics"],
    ["world", "Worlds"],
    ["retro", "Retro"],
    ["classic", "Classic"],
    ["yours", "Yours"],
  ];

  const clamp = (value, low, high) => Math.min(high, Math.max(low, value));
  const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  function sanitizeSelection(raw) {
    const input = raw && typeof raw === "object" ? raw : {};
    const source = typeof input.source === "string" ? input.source : "none";
    const known =
      source === "none" || (source.startsWith("builtin:") && scenes.has(source.slice(8))) || source.startsWith("file:");
    return {
      source: known ? source : "none",
      dim: clamp(Math.round(Number(input.dim ?? DEFAULT_SELECTION.dim)) || 0, 0, MAX_DIM),
      blur: clamp(Math.round(Number(input.blur ?? DEFAULT_SELECTION.blur)) || 0, 0, MAX_BLUR),
      reactive: input.reactive !== false,
    };
  }

  function parseColor(text, fallback) {
    const hex = /^#([0-9a-f]{6})$/i.exec(String(text || "").trim());
    if (!hex) return fallback;
    const value = parseInt(hex[1], 16);
    return [((value >> 16) & 255) / 255, ((value >> 8) & 255) / 255, (value & 255) / 255];
  }

  function themeColors() {
    const style = getComputedStyle(document.documentElement);
    return {
      bg: parseColor(style.getPropertyValue("--bg"), [0.04, 0.05, 0.07]),
      a: parseColor(style.getPropertyValue("--mint"), [0.29, 0.87, 0.5]),
      b: parseColor(style.getPropertyValue("--violet"), [0.65, 0.55, 0.98]),
    };
  }

  const colorKey = (colors) => [...colors.bg, ...colors.a, ...colors.b].map((value) => value.toFixed(3)).join(",");

  // ---- engine: owns the layer and whatever is currently shown on it -------------------------

  function createEngine(layer) {
    const media = layer.querySelector(".wallpaper-media");
    const scrim = layer.querySelector(".wallpaper-scrim");
    const state = {
      selection: { ...DEFAULT_SELECTION },
      current: null, // { element, kind, player? }
      activity: REST_ACTIVITY,
      colors: themeColors(),
    };
    // Read by the scene player every frame, so toggling "react" needs no restart.
    const sceneEnv = {
      colors: () => state.colors,
      get reactive() {
        return state.selection.reactive;
      },
    };

    const canPlay = () => !document.hidden && !reducedMotion();

    function tellFrame(extra) {
      const current = state.current;
      if (current?.kind !== "html") return;
      // The frame is sandboxed into an opaque origin, so "*" is the only possible target. The
      // payload is not secret: an activity number, a status word and the theme colours.
      current.element.contentWindow?.postMessage(
        {
          type: "recode:state",
          activity: state.selection.reactive ? state.activity : REST_ACTIVITY,
          colors: state.colors,
          ...extra,
        },
        "*",
      );
    }

    function applyActivity() {
      const current = state.current;
      if (!current) return;
      current.player?.setActivity(state.activity);
      if (current.kind === "video") {
        current.element.playbackRate = state.selection.reactive ? 1 + state.activity * 0.3 : 1;
      }
    }

    function syncPlayback() {
      const current = state.current;
      if (current?.kind !== "video") return; // scenes pause themselves; images have nothing to pause
      if (canPlay()) current.element.play().catch(() => undefined);
      else current.element.pause();
    }

    function applyLook() {
      layer.style.setProperty("--wp-dim", `${state.selection.dim}%`);
      layer.style.setProperty("--wp-blur", `${state.selection.blur}px`);
      // Blurring pulls in transparent edges; scale up just enough to hide them.
      layer.style.setProperty("--wp-zoom", String(1 + state.selection.blur / 260));
    }

    function retire(previous) {
      if (!previous) return;
      previous.element.classList.remove("is-shown");
      window.setTimeout(() => {
        previous.player?.dispose();
        if (previous.kind === "video") {
          previous.element.pause();
          previous.element.removeAttribute("src");
          previous.element.load();
        }
        previous.element.remove();
      }, CROSSFADE_MS);
    }

    function buildScene(id) {
      const canvas = document.createElement("canvas");
      canvas.className = "wallpaper-item";
      // The player sizes the canvas from its box, so it has to be in the page first.
      media.append(canvas);
      const player = scenes.play(canvas, id, sceneEnv);
      if (!player) {
        canvas.remove();
        return null;
      }
      return { element: canvas, kind: "scene", player };
    }

    function buildFile(kind, url) {
      let node;
      if (kind === "video") {
        node = document.createElement("video");
        node.muted = true;
        node.loop = true;
        node.playsInline = true;
        node.autoplay = true;
        node.disablePictureInPicture = true;
        node.preload = "auto";
      } else if (kind === "image") {
        node = document.createElement("img");
        node.alt = "";
        node.decoding = "async";
      } else {
        node = document.createElement("iframe");
        // Scripts only: no same-origin, no forms, no popups, no top navigation. The server adds
        // the same sandbox and a no-network policy in the response headers.
        node.setAttribute("sandbox", "allow-scripts");
        node.setAttribute("referrerpolicy", "no-referrer");
        node.setAttribute("tabindex", "-1");
        node.title = "Wallpaper";
        node.addEventListener("load", () => tellFrame({ event: "ready" }));
      }
      node.className = "wallpaper-item";
      node.src = url;
      media.append(node);
      return { element: node, kind: kind === "video" || kind === "image" ? kind : "html" };
    }

    function show(next) {
      const previous = state.current;
      state.current = next;
      if (next) {
        // Wait a frame so the opacity transition runs.
        requestAnimationFrame(() => next.element.classList.add("is-shown"));
      }
      retire(previous);
      const active = Boolean(next);
      layer.hidden = !active;
      document.documentElement.dataset.wallpaperActive = active ? "true" : "false";
      applyActivity();
      syncPlayback();
      window.dispatchEvent(new CustomEvent("recode:wallpaper-change", { detail: { active } }));
    }

    return {
      isActive: () => Boolean(state.current),
      setLook(selection) {
        state.selection = { ...state.selection, dim: selection.dim, blur: selection.blur, reactive: selection.reactive };
        applyLook();
        applyActivity();
        tellFrame({});
      },
      /** `resolved` is null (none), `{ scene }` or `{ kind, url }`. Returns false if it cannot run. */
      setSource(selection, resolved) {
        state.selection = { ...selection };
        applyLook();
        if (!resolved) {
          show(null);
          return true;
        }
        layer.hidden = false; // a scene needs a laid-out box to size itself
        const next = resolved.scene ? buildScene(resolved.scene) : buildFile(resolved.kind, resolved.url);
        show(next);
        return Boolean(next);
      },
      setActivity(level, word) {
        state.activity = clamp(level, 0, 1);
        applyActivity();
        tellFrame({ status: word });
      },
      pulse(strength, word) {
        state.current?.player?.pulse(strength);
        // Restart the scrim's glow animation.
        scrim.dataset.tone = word === "alert" ? "alert" : "ok";
        scrim.classList.remove("is-pulsing");
        void scrim.offsetWidth;
        scrim.classList.add("is-pulsing");
        tellFrame({ event: word });
      },
      refreshColors() {
        state.colors = themeColors();
        state.current?.player?.refresh();
        tellFrame({});
      },
      /**
       * The average colour of what is showing, as #rrggbb, or null when it cannot be read
       * (nothing showing, or a sandboxed page). Surface materials use it for an ambient tint.
       */
      sampleColor() {
        const current = state.current;
        if (!current || current.kind === "html") return null;
        try {
          // A WebGL frame can only be copied in the same task that drew it.
          current.player?.drawNow();
          const probe = document.createElement("canvas");
          probe.width = probe.height = SAMPLE_SIZE;
          const context = probe.getContext("2d", { willReadFrequently: true });
          context.drawImage(current.element, 0, 0, SAMPLE_SIZE, SAMPLE_SIZE);
          const data = context.getImageData(0, 0, SAMPLE_SIZE, SAMPLE_SIZE).data;
          const sum = [0, 0, 0];
          for (let index = 0; index < data.length; index += 4) {
            sum[0] += data[index];
            sum[1] += data[index + 1];
            sum[2] += data[index + 2];
          }
          const count = data.length / 4;
          return `#${sum.map((channel) => Math.round(channel / count).toString(16).padStart(2, "0")).join("")}`;
        } catch {
          return null; // a media file the browser will not let a canvas read
        }
      },
      syncPlayback,
    };
  }

  // ---- picker -------------------------------------------------------------------------------

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function formatBytes(bytes) {
    if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
    return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  }

  // Work per turn when making stills: well inside one 16 ms frame, so the page keeps drawing.
  const THUMB_SLICE_MS = 6;

  /**
   * Renders scene stills a slice at a time and remembers them. Each slice runs just after a frame
   * is drawn (or when the browser says it is idle), so opening the picker never stalls the page;
   * Safari has no requestIdleCallback, and a still can need 130 ms of drawing.
   */
  function createThumbnailer() {
    const cache = new Map();
    let queue = [];
    let current = null;
    let running = false;
    const nextTurn = window.requestIdleCallback
      ? (work) => window.requestIdleCallback(work, { timeout: 400 })
      : (work) => window.requestAnimationFrame(() => window.setTimeout(work, 0));

    function budget(deadline) {
      if (!deadline || typeof deadline.timeRemaining !== "function") return THUMB_SLICE_MS;
      return Math.max(2, Math.min(THUMB_SLICE_MS, deadline.timeRemaining()));
    }

    function startNext() {
      while (queue.length) {
        const job = queue.shift();
        const key = `${job.id}|${job.key}`;
        if (cache.has(key)) {
          job.done(cache.get(key));
          continue;
        }
        return { job, key, work: scenes.thumbnailJob(job.id, job.colors, THUMB_WIDTH, THUMB_HEIGHT) };
      }
      return null;
    }

    function pump(deadline) {
      current = current || startNext();
      if (!current) {
        running = false;
        return;
      }
      if (current.work.step(budget(deadline))) {
        cache.set(current.key, current.work.url);
        current.job.done(current.work.url);
        current = null;
      }
      nextTurn(pump);
    }

    return {
      /** Replace the pending work with `jobs`: [{ id, done(url|null) }]. */
      request(jobs, colors) {
        const key = colorKey(colors);
        queue = jobs.map((job) => ({ ...job, colors, key }));
        if (!running) {
          running = true;
          nextTurn(pump);
        }
      },
    };
  }

  function init(options) {
    const layer = document.getElementById("wallpaper-layer");
    const mount = document.getElementById("wallpaper-controls");
    if (!layer || !mount || !scenes) return null;
    const apiHeaders = options.apiHeaders;
    const engine = createEngine(layer);
    const thumbnailer = createThumbnailer();
    // New scenes lead and the four originals close, in the same order as the group tabs.
    const familyRank = (family) => {
      const index = FAMILIES.findIndex(([id]) => id === family);
      return index < 0 ? FAMILIES.length : index;
    };
    const builtins = scenes
      .list()
      .map((scene, index) => ({ scene, index }))
      .sort((first, second) => familyRank(first.scene.family) - familyRank(second.scene.family) || first.index - second.index)
      .map(({ scene }) => scene);
    const model = {
      items: [],
      selection: { ...DEFAULT_SELECTION },
      online: false,
      maxBytes: 0,
      tickets: new Map(),
      family: "all",
    };
    let saveTimer = 0;
    let sceneTiles = [];
    let pickerSeen = false;

    // --- DOM
    const head = element("div", "theme-pop-label");
    head.append(
      element("span", "", "Live wallpaper"),
      element("span", "theme-pop-hint", `${builtins.length} scenes · or your own file`),
    );
    const pills = element("div", "font-pills wp-pills");
    pills.setAttribute("role", "group");
    pills.setAttribute("aria-label", "Wallpaper groups");
    const grid = element("div", "wp-grid");
    grid.setAttribute("role", "group");
    grid.setAttribute("aria-label", "Wallpapers");
    const status = element("p", "wp-status");
    status.setAttribute("aria-live", "polite");
    const picker = element("input");
    picker.type = "file";
    picker.hidden = true;
    picker.accept = ".mp4,.m4v,.webm,.mov,.mkv,.ogv,.gif,.png,.jpg,.jpeg,.webp,.avif,.html,.htm";

    const slider = (label, key, max, unit) => {
      const row = element("label", "wp-slider");
      const input = element("input");
      input.type = "range";
      input.min = "0";
      input.max = String(max);
      input.step = "1";
      const value = element("span", "wp-slider-value");
      input.addEventListener("input", () => {
        model.selection = { ...model.selection, [key]: Number(input.value) };
        value.textContent = `${input.value}${unit}`;
        engine.setLook(model.selection);
        queueSave();
      });
      row.append(element("span", "wp-slider-name", label), input, value);
      return {
        row,
        sync() {
          input.value = String(model.selection[key]);
          value.textContent = `${model.selection[key]}${unit}`;
        },
      };
    };
    const dim = slider("Dim", "dim", MAX_DIM, "%");
    const blur = slider("Blur", "blur", MAX_BLUR, "px");
    const reactiveRow = element("label", "ascii-toggle-row");
    const reactiveBox = element("input");
    reactiveBox.type = "checkbox";
    reactiveRow.append(reactiveBox, element("span", "", "React to what the agent is doing"));
    reactiveBox.addEventListener("change", () => {
      model.selection = { ...model.selection, reactive: reactiveBox.checked };
      engine.setLook(model.selection);
      queueSave();
    });
    const looks = element("div", "wp-looks");
    looks.append(dim.row, blur.row, reactiveRow);
    mount.replaceChildren(head, pills, grid, looks, status, picker);

    function say(message, tone) {
      status.textContent = message;
      status.dataset.tone = tone || "";
    }

    // --- persistence: the server when there is one, this browser otherwise
    function remember() {
      try {
        localStorage.setItem(STORAGE_KEY, JSON.stringify(model.selection));
      } catch {
        // Storage can be unavailable; the choice then lasts for this visit only.
      }
    }

    function queueSave() {
      remember();
      if (!model.online) return;
      window.clearTimeout(saveTimer);
      saveTimer = window.setTimeout(async () => {
        try {
          const response = await fetch("/api/wallpapers/selection", {
            method: "POST",
            headers: apiHeaders(true),
            body: JSON.stringify(model.selection),
          });
          if (!response.ok) say("Could not save the wallpaper choice.", "error");
        } catch {
          say("Could not save the wallpaper choice.", "error");
        }
      }, SAVE_DEBOUNCE_MS);
    }

    async function ticketFor(name) {
      if (model.tickets.has(name)) return model.tickets.get(name);
      const response = await fetch(`/api/wallpapers/${encodeURIComponent(name)}/ticket`, {
        method: "POST",
        headers: apiHeaders(false),
      });
      if (!response.ok) throw new Error("ticket");
      const data = await response.json();
      const ticket = { url: data.url, kind: data.kind };
      model.tickets.set(name, ticket);
      return ticket;
    }

    function markActive() {
      for (const tile of grid.querySelectorAll(".wp-tile[data-source]")) {
        const on = tile.dataset.source === model.selection.source;
        tile.classList.toggle("active", on);
        tile.setAttribute("aria-pressed", on ? "true" : "false");
      }
    }

    async function apply(selection, announce) {
      model.selection = sanitizeSelection(selection);
      const source = model.selection.source;
      let shown = true;
      try {
        if (source === "none") {
          engine.setSource(model.selection, null);
        } else if (source.startsWith("builtin:")) {
          shown = engine.setSource(model.selection, { scene: source.slice(8) });
          if (!shown) say("This browser cannot run that scene.", "error");
        } else {
          engine.setSource(model.selection, await ticketFor(source.slice(5)));
        }
      } catch {
        shown = false;
        say("That wallpaper could not be loaded.", "error");
      }
      if (!shown) {
        model.selection = { ...model.selection, source: "none" };
        engine.setSource(model.selection, null);
      }
      dim.sync();
      blur.sync();
      reactiveBox.checked = model.selection.reactive;
      looks.hidden = model.selection.source === "none";
      markActive();
      if (announce) queueSave();
    }

    // --- tiles
    function tile(source, label, note, family) {
      const button = element("button", "wp-tile");
      button.type = "button";
      button.dataset.source = source;
      button.dataset.family = family;
      button.setAttribute("aria-pressed", "false");
      const preview = element("span", "wp-thumb");
      const caption = element("span", "wp-caption");
      caption.append(element("span", "wp-name", label));
      if (note) caption.append(element("span", "wp-note", note));
      button.append(preview, caption);
      button.addEventListener("click", () => {
        say("");
        void apply({ ...model.selection, source }, true);
      });
      return { button, preview };
    }

    async function fillFilePreview(preview, item) {
      if (item.kind === "html") {
        preview.append(element("span", "wp-glyph", "</>"));
        return;
      }
      try {
        const ticket = await ticketFor(item.name);
        const node = element(item.kind === "image" ? "img" : "video");
        if (item.kind === "image") {
          node.alt = "";
          node.loading = "lazy";
          node.src = ticket.url;
        } else {
          node.muted = true;
          node.playsInline = true;
          node.preload = "metadata";
          node.src = `${ticket.url}#t=0.5`;
        }
        preview.append(node);
      } catch {
        preview.append(element("span", "wp-glyph", "?"));
      }
    }

    /** Ask for stills of the scene tiles that are showing, once the picker has been opened. */
    function requestThumbs() {
      if (!pickerSeen) return;
      const jobs = sceneTiles
        .filter((entry) => !entry.button.hidden)
        .map((entry) => ({
          id: entry.id,
          done(url) {
            if (!url) {
              entry.button.classList.add("is-unsupported");
              return;
            }
            entry.image.src = url;
            entry.image.hidden = false;
          },
        }));
      thumbnailer.request(jobs, themeColors());
    }

    function applyFamily() {
      for (const pill of pills.children) pill.classList.toggle("active", pill.dataset.family === model.family);
      for (const node of grid.querySelectorAll(".wp-tile")) {
        const family = node.dataset.family;
        node.hidden = !(model.family === "all" || family === model.family || family === "always");
      }
      requestThumbs();
    }

    function renderPills() {
      const shown = FAMILIES.filter(
        ([id]) => id === "all" || id === "yours" || builtins.some((scene) => scene.family === id),
      );
      pills.replaceChildren(
        ...shown.map(([id, label]) => {
          const pill = element("button", "font-pill", label);
          pill.type = "button";
          pill.dataset.family = id;
          pill.addEventListener("click", () => {
            model.family = id;
            applyFamily();
          });
          return pill;
        }),
      );
    }

    function renderGrid() {
      const none = tile("none", "None", "Plain theme", "always");
      none.preview.classList.add("is-none");
      sceneTiles = builtins.map((scene) => {
        const made = tile(`builtin:${scene.id}`, scene.name, scene.note, scene.family);
        const image = element("img");
        image.alt = "";
        image.hidden = true;
        made.preview.append(image);
        return { id: scene.id, button: made.button, image };
      });
      const fileTiles = model.items.map((item) => {
        const made = tile(`file:${item.name}`, item.name, `${item.kind} · ${formatBytes(item.bytes)}`, "yours");
        void fillFilePreview(made.preview, item);
        const remove = element("span", "wp-remove", "×");
        remove.setAttribute("role", "button");
        remove.setAttribute("tabindex", "0");
        remove.setAttribute("aria-label", `Delete ${item.name}`);
        const onRemove = (event) => {
          event.stopPropagation();
          event.preventDefault();
          void removeItem(item.name);
        };
        remove.addEventListener("click", onRemove);
        remove.addEventListener("keydown", (event) => {
          if (event.key === "Enter" || event.key === " ") onRemove(event);
        });
        made.button.append(remove);
        return made.button;
      });
      const add = element("button", "wp-tile wp-add");
      add.type = "button";
      add.dataset.family = "yours";
      add.disabled = !model.online;
      const plus = element("span", "wp-thumb");
      plus.append(element("span", "wp-glyph", "+"));
      const addCaption = element("span", "wp-caption");
      addCaption.append(
        element("span", "wp-name", "Add your own"),
        element("span", "wp-note", model.online ? "Drop a file or browse" : "Needs the local app"),
      );
      add.append(plus, addCaption);
      add.addEventListener("click", () => picker.click());
      grid.replaceChildren(none.button, ...sceneTiles.map((entry) => entry.button), ...fileTiles, add);
      applyFamily();
      markActive();
    }

    // --- library changes
    function upload(file) {
      if (!model.online) return;
      if (model.maxBytes && file.size > model.maxBytes) {
        say(`${file.name} is larger than ${formatBytes(model.maxBytes)}.`, "error");
        return;
      }
      const request = new XMLHttpRequest();
      request.open("POST", `/api/wallpapers/upload?name=${encodeURIComponent(file.name)}`);
      for (const [key, value] of Object.entries(apiHeaders(false))) request.setRequestHeader(key, value);
      request.setRequestHeader("Content-Type", "application/octet-stream");
      request.upload.addEventListener("progress", (event) => {
        if (event.lengthComputable) say(`Adding ${file.name}… ${Math.round((event.loaded / event.total) * 100)}%`);
      });
      request.addEventListener("load", () => {
        let data = {};
        try {
          data = JSON.parse(request.responseText || "{}");
        } catch {
          data = {};
        }
        if (request.status !== 200 || !data.ok) {
          say(data.message || "That file could not be added.", "error");
          return;
        }
        model.items = data.items || [];
        model.tickets.delete(data.name);
        model.family = "yours";
        renderGrid();
        say(`Added ${data.name}.`);
        void apply({ ...model.selection, source: `file:${data.name}` }, true);
      });
      request.addEventListener("error", () => say("That file could not be added.", "error"));
      say(`Adding ${file.name}…`);
      request.send(file);
    }

    async function removeItem(name) {
      if (!window.confirm(`Delete the wallpaper "${name}"?`)) return;
      try {
        const response = await fetch(`/api/wallpapers/${encodeURIComponent(name)}`, {
          method: "DELETE",
          headers: apiHeaders(false),
        });
        const data = await response.json();
        if (!response.ok) throw new Error(data.message);
        model.items = data.items || [];
        model.tickets.delete(name);
        renderGrid();
        await apply(data.selection || model.selection, false);
        say(`Deleted ${name}.`);
      } catch {
        say("That wallpaper could not be deleted.", "error");
      }
    }

    picker.addEventListener("change", () => {
      const [file] = picker.files || [];
      picker.value = "";
      if (file) upload(file);
    });
    for (const type of ["dragenter", "dragover"]) {
      mount.addEventListener(type, (event) => {
        if (!model.online || !event.dataTransfer?.types?.includes("Files")) return;
        event.preventDefault();
        mount.classList.add("is-dropping");
      });
    }
    mount.addEventListener("dragleave", (event) => {
      if (!mount.contains(event.relatedTarget)) mount.classList.remove("is-dropping");
    });
    mount.addEventListener("drop", (event) => {
      mount.classList.remove("is-dropping");
      const [file] = event.dataTransfer?.files || [];
      if (!model.online || !file) return;
      event.preventDefault();
      upload(file);
    });

    // Stills cost a little GPU each, so none are made until the picker is first on screen.
    new IntersectionObserver((entries) => {
      if (!entries.some((entry) => entry.isIntersecting)) return;
      pickerSeen = true;
      requestThumbs();
    }).observe(grid);

    // --- environment changes
    document.addEventListener("visibilitychange", () => engine.syncPlayback());
    window.matchMedia("(prefers-reduced-motion: reduce)").addEventListener("change", () => engine.syncPlayback());

    // --- start
    async function load() {
      let stored = null;
      try {
        stored = JSON.parse(localStorage.getItem(STORAGE_KEY) || "null");
      } catch {
        stored = null;
      }
      try {
        const response = await fetch("/api/wallpapers", { headers: apiHeaders(false) });
        const type = response.headers.get("content-type") || "";
        if (response.ok && type.includes("application/json")) {
          const data = await response.json();
          model.online = true;
          model.items = data.items || [];
          model.maxBytes = Number(data.max_bytes) || 0;
          stored = data.selection || stored;
        }
      } catch {
        model.online = false; // the browser-only build has no library; scenes still work
      }
      renderPills();
      renderGrid();
      const wanted = sanitizeSelection(stored);
      const missingFile =
        wanted.source.startsWith("file:") && !model.items.some((item) => `file:${item.name}` === wanted.source);
      await apply(missingFile ? { ...wanted, source: "none" } : wanted, false);
    }
    void load();

    // Offered to the rest of the app (surface materials read the scene's colour; an imported
    // workspace theme sets the wallpaper).
    globalThis.RecodeWallpaper.sampleColor = () => engine.sampleColor();
    globalThis.RecodeWallpaper.applySelection = (selection) => {
      void apply(selection, true);
      return true;
    };

    return {
      isActive: engine.isActive,
      /** Call with the dashboard's status label whenever it changes. */
      setStatus(label) {
        const match = ACTIVITY_BY_STATUS.find(([pattern]) => pattern.test(String(label)));
        const [, level, word] = match || [null, 0.2, "rest"];
        engine.setActivity(level, word);
        if (word === "alert") engine.pulse(1, "alert");
      },
      /** A turn finished: one soft pulse. */
      turnFinished() {
        engine.pulse(0.9, "done");
      },
      /** The theme changed: repaint with its colours. Does not rebuild the wallpaper. */
      refreshColors() {
        engine.refreshColors();
        requestThumbs();
      },
    };
  }

  globalThis.RecodeWallpaper = { init, createThumbnailer };
})();
