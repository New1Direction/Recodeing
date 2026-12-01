"use strict";

// Live wallpapers for the dashboard: built-in generative shaders, the person's own videos and
// images, and self-contained HTML/WebGL pages.
//
// What makes this more than a background:
//   - it is ambient status: the wallpaper speeds up while the agent works, pulses when a turn
//     finishes, and flashes on failure, so you can tell what is happening without reading;
//   - an HTML wallpaper is someone else's program, so it runs in a sandboxed frame with no
//     network and no access to this page;
//   - it stays out of the way: paused when the window is hidden, a single still frame under
//     "reduce motion", rendered below full resolution, and always behind a legibility scrim.
//
// Limits: a wallpaper still costs GPU and battery while visible. Browsers decide which video
// codecs play. An HTML wallpaper only reacts if it listens for the documented message.

(() => {
  const STORAGE_KEY = "recode-wallpaper";
  const DEFAULT_SELECTION = { source: "none", dim: 35, blur: 0, reactive: true };
  const MAX_DIM = 90;
  const MAX_BLUR = 40;
  const RENDER_SCALE = 0.6; // shaders are soft; rendering below full size is invisible and cheap
  const MAX_PIXEL_RATIO = 1.5;
  const FRAME_INTERVAL_MS = 1000 / 30;
  const SAVE_DEBOUNCE_MS = 350;
  const CROSSFADE_MS = 700;
  const PULSE_DECAY_PER_SECOND = 1.6;

  // How busy each dashboard status reads, 0 (resting) to 1 (flat out).
  const ACTIVITY_BY_STATUS = [
    [/fail|error|attention|interrupt/i, 0.3, "alert"],
    [/working|consulting|searching|forking|switching|updating|starting|preparing|finishing/i, 0.9, "busy"],
    [/ready|forked|ended|stopped|handoff/i, 0.12, "rest"],
  ];

  const VERTEX_SHADER = `
    attribute vec2 a_pos;
    void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }
  `;

  const SHADER_HEADER = `
    precision mediump float;
    uniform vec2 u_res;
    uniform float u_time;
    uniform float u_act;
    uniform float u_pulse;
    uniform vec3 u_bg;
    uniform vec3 u_a;
    uniform vec3 u_b;
    float hash(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }
    float noise(vec2 p) {
      vec2 i = floor(p), f = fract(p);
      vec2 u = f * f * (3.0 - 2.0 * f);
      return mix(mix(hash(i), hash(i + vec2(1.0, 0.0)), u.x),
                 mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), u.x), u.y);
    }
    float fbm(vec2 p) {
      float v = 0.0, a = 0.5;
      for (int i = 0; i < 5; i++) { v += a * noise(p); p = p * 2.02 + 11.3; a *= 0.5; }
      return v;
    }
  `;

  // Each built-in draws with the active theme's colours, so it always matches the UI.
  const BUILTINS = [
    {
      id: "aurora",
      name: "Aurora",
      note: "Slow curtains of light",
      fragment: `
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          vec2 p = vec2(uv.x * u_res.x / u_res.y, uv.y);
          float t = u_time * 0.12;
          vec3 col = u_bg * (0.55 + 0.25 * uv.y);
          for (int i = 0; i < 3; i++) {
            float fi = float(i);
            float wave = fbm(vec2(p.x * (1.1 + fi * 0.45) + t * (0.6 + fi * 0.25), fi * 3.7 + t * 0.4));
            float center = 0.42 + fi * 0.13 + (wave - 0.5) * (0.42 + u_act * 0.2);
            float band = smoothstep(0.34, 0.0, abs(uv.y - center));
            float streak = 0.55 + 0.45 * noise(vec2(p.x * 22.0 + fi * 9.0, t * 3.0));
            vec3 tint = mix(u_a, u_b, fi * 0.5 + 0.25 * sin(t + fi));
            col += tint * band * band * streak * (0.42 + 0.3 * u_act + 0.4 * u_pulse);
          }
          float stars = step(0.9985, hash(floor(gl_FragCoord.xy / 2.0)));
          col += stars * 0.22 * (0.5 + 0.5 * sin(u_time * 2.0 + uv.x * 40.0)) * uv.y;
          gl_FragColor = vec4(col, 1.0);
        }`,
    },
    {
      id: "tide",
      name: "Tide",
      note: "Folding ink currents",
      fragment: `
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          vec2 p = (gl_FragCoord.xy - 0.5 * u_res) / u_res.y * 2.2;
          float t = u_time * 0.1;
          vec2 q = vec2(fbm(p + t), fbm(p + vec2(5.2, 1.3) - t));
          vec2 r = vec2(fbm(p + 3.5 * q + vec2(1.7, 9.2) + t * 0.7),
                        fbm(p + 3.5 * q + vec2(8.3, 2.8) - t * 0.5));
          float f = fbm(p + (3.0 + u_act * 1.5) * r);
          vec3 col = mix(u_bg * 0.6, u_a * 0.6, clamp(f * f * 2.4, 0.0, 1.0));
          col = mix(col, u_b * 0.7, clamp(length(q) * 0.55, 0.0, 1.0));
          col += u_a * pow(clamp(r.x, 0.0, 1.0), 4.0) * (0.25 + 0.45 * u_pulse);
          col *= 0.65 + 0.35 * smoothstep(1.3, 0.2, length(uv - 0.5));
          gl_FragColor = vec4(col, 1.0);
        }`,
    },
    {
      id: "embers",
      name: "Embers",
      note: "Sparks rising from below",
      fragment: `
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          float aspect = u_res.x / u_res.y;
          vec3 col = u_bg * (0.5 + 0.3 * (1.0 - uv.y));
          float glow = fbm(vec2(uv.x * 3.0 * aspect, u_time * 0.15)) * (1.0 - uv.y);
          col += u_a * glow * glow * (0.5 + 0.5 * u_act);
          for (int layer = 0; layer < 3; layer++) {
            float fl = float(layer);
            float scale = 9.0 + fl * 7.0;
            vec2 g = vec2(uv.x * aspect, uv.y) * scale;
            g.y -= u_time * (0.25 + fl * 0.14) * (0.6 + u_act);
            vec2 cell = floor(g);
            vec2 local = fract(g) - 0.5;
            float seed = hash(cell + fl * 17.0);
            // Scatter each spark inside its cell so no grid shows through.
            local -= (vec2(hash(cell + 3.1), hash(cell + 7.7)) - 0.5) * 0.7;
            local.x += 0.18 * sin(u_time * (0.6 + seed) + seed * 6.28);
            float alive = step(0.78 - 0.2 * u_act, seed);
            float size = 0.05 + 0.06 * hash(cell + 1.9);
            float spark = alive * smoothstep(size, 0.0, length(local));
            float fade = smoothstep(1.0, 0.1, uv.y);
            col += mix(u_a, u_b, seed * 0.35) * spark * fade * (0.9 + 0.7 * u_pulse);
          }
          gl_FragColor = vec4(col, 1.0);
        }`,
    },
    {
      id: "lattice",
      name: "Lattice",
      note: "A grid that breathes with the work",
      fragment: `
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          vec2 p = (gl_FragCoord.xy - 0.5 * u_res) / u_res.y;
          float t = u_time * 0.2;
          float depth = 1.0 / (abs(p.y + 0.18) + 0.12);
          vec2 plane = vec2(p.x * depth, depth + t * (1.0 + u_act * 2.0));
          vec2 grid = abs(fract(plane) - 0.5);
          float line = smoothstep(0.011 * depth, 0.0, min(grid.x, grid.y));
          float haze = smoothstep(6.0, 0.9, depth);
          vec3 col = u_bg * (0.5 + 0.2 * uv.y);
          col += mix(u_b, u_a, 0.5 + 0.5 * sin(plane.y * 0.6)) * line * haze * (0.7 + 0.4 * u_act);
          float ripple = sin(length(plane - vec2(0.0, t * 3.0)) * 1.4 - u_time * 2.0);
          col += u_a * line * haze * max(ripple, 0.0) * u_pulse;
          col += u_a * 0.12 * smoothstep(0.5, 0.0, abs(p.y + 0.18));
          gl_FragColor = vec4(col, 1.0);
        }`,
    },
  ];

  const clamp = (value, low, high) => Math.min(high, Math.max(low, value));
  const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  function sanitizeSelection(raw) {
    const input = raw && typeof raw === "object" ? raw : {};
    const source = typeof input.source === "string" ? input.source : "none";
    const known =
      source === "none" ||
      (source.startsWith("builtin:") && BUILTINS.some((b) => `builtin:${b.id}` === source)) ||
      source.startsWith("file:");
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

  // ---- built-in shader renderer ------------------------------------------------------------

  function compileProgram(gl, fragmentBody) {
    const build = (type, source) => {
      const shader = gl.createShader(type);
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      return gl.getShaderParameter(shader, gl.COMPILE_STATUS) ? shader : null;
    };
    const vertex = build(gl.VERTEX_SHADER, VERTEX_SHADER);
    const fragment = build(gl.FRAGMENT_SHADER, SHADER_HEADER + fragmentBody);
    if (!vertex || !fragment) return null;
    const program = gl.createProgram();
    gl.attachShader(program, vertex);
    gl.attachShader(program, fragment);
    gl.linkProgram(program);
    return gl.getProgramParameter(program, gl.LINK_STATUS) ? program : null;
  }

  /** Draws one built-in onto `canvas`. Returns null when WebGL is unavailable. */
  function createShaderSurface(canvas, builtin) {
    const gl = canvas.getContext("webgl", { antialias: false, alpha: false, powerPreference: "low-power" });
    if (!gl) return null;
    const program = compileProgram(gl, builtin.fragment);
    if (!program) return null;
    gl.useProgram(program);
    const buffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
    const position = gl.getAttribLocation(program, "a_pos");
    gl.enableVertexAttribArray(position);
    gl.vertexAttribPointer(position, 2, gl.FLOAT, false, 0, 0);
    const uniform = (name) => gl.getUniformLocation(program, name);
    const locations = {
      res: uniform("u_res"),
      time: uniform("u_time"),
      act: uniform("u_act"),
      pulse: uniform("u_pulse"),
      bg: uniform("u_bg"),
      a: uniform("u_a"),
      b: uniform("u_b"),
    };
    return {
      draw(frame) {
        gl.viewport(0, 0, canvas.width, canvas.height);
        gl.uniform2f(locations.res, canvas.width, canvas.height);
        gl.uniform1f(locations.time, frame.time);
        gl.uniform1f(locations.act, frame.activity);
        gl.uniform1f(locations.pulse, frame.pulse);
        gl.uniform3fv(locations.bg, frame.colors.bg);
        gl.uniform3fv(locations.a, frame.colors.a);
        gl.uniform3fv(locations.b, frame.colors.b);
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      },
      /** Free the program. Pass `true` to also give the GPU context back (canvas is done). */
      dispose(releaseContext) {
        gl.deleteProgram(program);
        gl.deleteBuffer(buffer);
        if (releaseContext) gl.getExtension("WEBGL_lose_context")?.loseContext();
      },
    };
  }

  // ---- engine: owns the layer, the current medium and the animation clock -------------------

  function createEngine(layer) {
    const media = layer.querySelector(".wallpaper-media");
    const scrim = layer.querySelector(".wallpaper-scrim");
    const state = {
      selection: { ...DEFAULT_SELECTION },
      current: null, // { element, surface?, kind }
      activityTarget: 0.12,
      activity: 0.12,
      pulse: 0,
      clock: 0,
      lastFrame: 0,
      raf: 0,
      colors: themeColors(),
    };

    function fitCanvas(canvas) {
      const ratio = Math.min(window.devicePixelRatio || 1, MAX_PIXEL_RATIO) * RENDER_SCALE;
      const width = Math.max(2, Math.round(layer.clientWidth * ratio));
      const height = Math.max(2, Math.round(layer.clientHeight * ratio));
      if (canvas.width !== width || canvas.height !== height) {
        canvas.width = width;
        canvas.height = height;
      }
    }

    function drawShader() {
      const current = state.current;
      if (!current?.surface) return;
      fitCanvas(current.element);
      current.surface.draw({
        time: state.clock,
        activity: state.activity,
        pulse: state.pulse,
        colors: state.colors,
      });
    }

    function tick(now) {
      state.raf = 0;
      const elapsed = Math.min(0.1, (now - state.lastFrame) / 1000);
      if (now - state.lastFrame >= FRAME_INTERVAL_MS) {
        state.lastFrame = now;
        const target = state.selection.reactive ? state.activityTarget : 0.12;
        state.activity += (target - state.activity) * Math.min(1, elapsed * 2.2);
        state.pulse = Math.max(0, state.pulse - elapsed * PULSE_DECAY_PER_SECOND);
        // The clock itself speeds up, so motion never jumps when activity changes.
        state.clock += elapsed * (0.6 + state.activity * 1.6);
        drawShader();
        applyReaction();
      }
      schedule();
    }

    function shouldAnimate() {
      return Boolean(state.current) && !document.hidden && !reducedMotion();
    }

    function schedule() {
      if (!state.raf && shouldAnimate() && (state.current.surface || state.pulse > 0 || state.current.kind !== "image")) {
        state.raf = requestAnimationFrame(tick);
      }
    }

    function stop() {
      if (state.raf) cancelAnimationFrame(state.raf);
      state.raf = 0;
    }

    /** Push the current activity into media that is not a shader. */
    function applyReaction() {
      const current = state.current;
      if (!current) return;
      scrim.style.setProperty("--wp-pulse", state.pulse.toFixed(3));
      if (current.kind === "video" && state.selection.reactive) {
        const rate = 1 + state.activity * 0.3;
        if (Math.abs(current.element.playbackRate - rate) > 0.02) current.element.playbackRate = rate;
      }
    }

    function tellFrame(extra) {
      const current = state.current;
      if (current?.kind !== "html") return;
      // The frame is sandboxed into an opaque origin, so "*" is the only possible target. The
      // payload is not secret: an activity number, a status word and the theme colours.
      current.element.contentWindow?.postMessage(
        {
          type: "recode:state",
          activity: state.selection.reactive ? state.activityTarget : 0.12,
          colors: state.colors,
          ...extra,
        },
        "*",
      );
    }

    function syncPlayback() {
      const current = state.current;
      if (current?.kind === "video") {
        if (shouldAnimate()) current.element.play().catch(() => undefined);
        else current.element.pause();
      }
      if (shouldAnimate()) {
        state.lastFrame = performance.now();
        schedule();
      } else {
        stop();
        drawShader(); // one still frame under reduced motion
      }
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
        previous.surface?.dispose(true);
        if (previous.kind === "video") {
          previous.element.pause();
          previous.element.removeAttribute("src");
          previous.element.load();
        }
        previous.element.remove();
      }, CROSSFADE_MS);
    }

    function show(next) {
      const previous = state.current;
      state.current = next;
      if (next) {
        media.append(next.element);
        // Wait a frame so the opacity transition runs.
        requestAnimationFrame(() => next.element.classList.add("is-shown"));
      }
      retire(previous);
      const active = Boolean(next);
      layer.hidden = !active;
      document.documentElement.dataset.wallpaperActive = active ? "true" : "false";
      syncPlayback();
      window.dispatchEvent(new CustomEvent("recode:wallpaper-change", { detail: { active } }));
    }

    function buildBuiltin(id) {
      const builtin = BUILTINS.find((entry) => entry.id === id);
      if (!builtin) return null;
      const canvas = document.createElement("canvas");
      canvas.className = "wallpaper-item";
      const surface = createShaderSurface(canvas, builtin);
      return surface ? { element: canvas, surface, kind: "shader" } : null;
    }

    function buildFile(kind, url) {
      if (kind === "video") {
        const video = document.createElement("video");
        video.className = "wallpaper-item";
        video.muted = true;
        video.loop = true;
        video.playsInline = true;
        video.autoplay = true;
        video.disablePictureInPicture = true;
        video.preload = "auto";
        video.src = url;
        return { element: video, kind };
      }
      if (kind === "image") {
        const image = document.createElement("img");
        image.className = "wallpaper-item";
        image.alt = "";
        image.decoding = "async";
        image.src = url;
        return { element: image, kind };
      }
      const frame = document.createElement("iframe");
      frame.className = "wallpaper-item";
      // Scripts only: no same-origin, no forms, no popups, no top navigation. The server adds
      // the same sandbox and a no-network policy in the response headers.
      frame.setAttribute("sandbox", "allow-scripts");
      frame.setAttribute("referrerpolicy", "no-referrer");
      frame.setAttribute("tabindex", "-1");
      frame.title = "Wallpaper";
      frame.addEventListener("load", () => tellFrame({ event: "ready" }));
      frame.src = url;
      return { element: frame, kind: "html" };
    }

    return {
      get selection() {
        return state.selection;
      },
      isActive: () => Boolean(state.current),
      setLook(selection) {
        state.selection = { ...state.selection, dim: selection.dim, blur: selection.blur, reactive: selection.reactive };
        applyLook();
        tellFrame({});
        drawShader();
      },
      /** `resolved` is null (none), `{ builtin }` or `{ kind, url }`. */
      setSource(selection, resolved) {
        state.selection = { ...selection };
        applyLook();
        if (!resolved) return show(null);
        const next = resolved.builtin ? buildBuiltin(resolved.builtin) : buildFile(resolved.kind, resolved.url);
        show(next);
        return Boolean(next);
      },
      setActivity(level, word) {
        state.activityTarget = clamp(level, 0, 1);
        tellFrame({ status: word });
        schedule();
      },
      pulse(strength, word) {
        state.pulse = clamp(strength, 0, 1);
        scrim.dataset.tone = word === "alert" ? "alert" : "ok";
        tellFrame({ event: word });
        state.lastFrame = performance.now();
        schedule();
      },
      refreshColors() {
        state.colors = themeColors();
        tellFrame({});
        drawShader();
      },
      syncPlayback,
    };
  }

  // ---- thumbnails for the built-ins: one still frame each ----------------------------------

  // One small canvas is reused for every thumbnail, so previews cost a single GPU context.
  let thumbScratch = null;

  function paintBuiltinThumbs(tiles) {
    if (!thumbScratch) {
      thumbScratch = document.createElement("canvas");
      thumbScratch.width = 192;
      thumbScratch.height = 108;
    }
    const scratch = thumbScratch;
    const colors = themeColors();
    for (const { builtin, canvas } of tiles) {
      const surface = createShaderSurface(scratch, builtin);
      if (!surface) continue;
      surface.draw({ time: 14, activity: 0.5, pulse: 0.2, colors });
      canvas.getContext("2d")?.drawImage(scratch, 0, 0, canvas.width, canvas.height);
      surface.dispose(false);
    }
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

  function init(options) {
    const layer = document.getElementById("wallpaper-layer");
    const mount = document.getElementById("wallpaper-controls");
    if (!layer || !mount) return null;
    const apiHeaders = options.apiHeaders;
    const engine = createEngine(layer);
    const model = { items: [], selection: { ...DEFAULT_SELECTION }, online: false, maxBytes: 0, tickets: new Map() };
    let saveTimer = 0;
    let builtinTiles = [];

    // --- DOM
    const head = element("div", "theme-pop-label");
    head.append(element("span", "", "Live wallpaper"), element("span", "theme-pop-hint", "video · image · WebGL page"));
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
      const name = element("span", "wp-slider-name", label);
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
      row.append(name, input, value);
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
    mount.replaceChildren(head, grid, looks, status, picker);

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

    async function apply(selection, announce) {
      model.selection = sanitizeSelection(selection);
      const source = model.selection.source;
      let shown = true;
      try {
        if (source === "none") {
          engine.setSource(model.selection, null);
        } else if (source.startsWith("builtin:")) {
          shown = engine.setSource(model.selection, { builtin: source.slice(8) });
          if (!shown) say("This browser cannot run WebGL wallpapers.", "error");
        } else {
          const ticket = await ticketFor(source.slice(5));
          engine.setSource(model.selection, ticket);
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

    function markActive() {
      for (const tile of grid.querySelectorAll(".wp-tile[data-source]")) {
        const on = tile.dataset.source === model.selection.source;
        tile.classList.toggle("active", on);
        tile.setAttribute("aria-pressed", on ? "true" : "false");
      }
    }

    // --- tiles
    function tile(source, label, note) {
      const button = element("button", "wp-tile");
      button.type = "button";
      button.dataset.source = source;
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
        if (item.kind === "image") {
          const image = element("img");
          image.alt = "";
          image.loading = "lazy";
          image.src = ticket.url;
          preview.append(image);
        } else {
          const video = element("video");
          video.muted = true;
          video.playsInline = true;
          video.preload = "metadata";
          video.src = `${ticket.url}#t=0.5`;
          preview.append(video);
        }
      } catch {
        preview.append(element("span", "wp-glyph", "?"));
      }
    }

    function renderGrid() {
      const none = tile("none", "None", "Plain theme");
      none.preview.classList.add("is-none");
      builtinTiles = BUILTINS.map((builtin) => {
        const made = tile(`builtin:${builtin.id}`, builtin.name, builtin.note);
        const canvas = element("canvas");
        canvas.width = 192;
        canvas.height = 108;
        made.preview.append(canvas);
        return { builtin, canvas, button: made.button };
      });
      const fileTiles = model.items.map((item) => {
        const made = tile(`file:${item.name}`, item.name, `${item.kind} · ${formatBytes(item.bytes)}`);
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
      grid.replaceChildren(none.button, ...builtinTiles.map((entry) => entry.button), ...fileTiles, add);
      paintBuiltinThumbs(builtinTiles);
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

    // --- environment changes
    document.addEventListener("visibilitychange", () => engine.syncPlayback());
    window.matchMedia("(prefers-reduced-motion: reduce)").addEventListener("change", () => engine.syncPlayback());
    window.addEventListener("resize", () => engine.setLook(model.selection));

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
        model.online = false; // the browser-only build has no library; built-ins still work
      }
      renderGrid();
      const wanted = sanitizeSelection(stored);
      const missingFile =
        wanted.source.startsWith("file:") && !model.items.some((item) => `file:${item.name}` === wanted.source);
      await apply(missingFile ? { ...wanted, source: "none" } : wanted, false);
    }
    void load();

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
        paintBuiltinThumbs(builtinTiles);
      },
    };
  }

  globalThis.RecodeWallpaper = { init, builtins: BUILTINS.map(({ id, name }) => ({ id, name })) };
})();
