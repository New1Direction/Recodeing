// Draws the booth on its rainy street with WebGL 2 and no library. The page says where to look,
// how fast the rain falls and what happens inside; this file only draws it. Where WebGL 2 is
// missing it stops at once, and the still picture in the page's background stays.
(function () {
  "use strict";
  const doc = window.document,
    shaders = window.boothShaders,
    models = window.boothModels,
    prints = window.boothPrints;
  if (!doc || typeof doc.getElementById !== "function" || !shaders || !models || !prints) return;
  const canvas = doc.getElementById("stage");
  const gl =
    canvas &&
    canvas.getContext("webgl2", {
      antialias: false,
      alpha: false,
      powerPreference: "high-performance",
      preserveDrawingBuffer: false,
      failIfMajorPerformanceCaveat: true,
    });
  if (!gl || !(gl.getExtension("EXT_color_buffer_float") || gl.getExtension("EXT_color_buffer_half_float"))) return;

  const DROPS = 5200,
    BOX = [12, 6.6, 12],
    MAX_ROWS = 8,
    GLOW_LEVELS = 5,
    // Some graphics cards can't smooth the edges of pictures this bright. They draw without.
    SAMPLES = Math.min(4, (gl.getInternalformatParameter(gl.RENDERBUFFER, gl.RGBA16F, gl.SAMPLES) || [])[0] || 0);
  const NEAR = 0.05,
    FAR = 140,
    LAMP_Y = 2.036,
    EFFECTS = ["flight", "spray", "ghost", "spill"],
    SPLASH = 520, // drops
    HOOK = [0.077, 0.961, -0.155]; // the handset turns around its lower end
  const { PART, TONES, DECALS, SHEET, SHELF, STRIDE } = models,
    { sheet, screen, words } = prints;

  // What the page can change. Everything here is read once per frame.
  const state = {
    shot: { az: -0.42, el: 0.045, dist: 7.2, at: [0, 1.12, 0], fov: 0.5, sx: 0.36, sy: -0.06 },
    rate: 0,
    time: 40, // for the rain, which can stand still and go back
    now: 0, // seconds, for what never stops: ripples, haze and grain
    isStill: false, // whether the visitor asked for less motion
    lamp: 1,
    gap: [0, 0, 0, 0],
    lift: 0,
    hot: [0, 0, 0, 0],
    mist: [0, 0, 0, 0],
    touch: [0.115, 0.767, 0.357],
    heat: 0,
    dim: 1,
    wet: 1,
    glow: 0.1,
    rows: [[0, 0, 1, 0]],
    water: [],
    shown: [1], // how much of each booth is there
    signs: [0, 0, 1, 1], // which sign the first two booths carry, and how bright it is
    next: [0, 0, 0, 1], // the next request: where it stands, how tall it is, how much it shows, and ten cents
    ring: [1, 0], // light on the road: how far out, and how bright
    note: 0, // how much of the list on the frosted glass shows
    screenLight: [0.32, 1, 0.66],
    key: [0, 0, 0, 0], // the phone key that matters now: where it is, how far it is pressed, and how much it shines
    flight: null, // a command on its way to a wall
    towers: [
      [0, 0, 0, 0],
      [0, 0, 0, 0],
    ],
    floor: 0.05,
    lit: new Uint32Array(4),
    handset: [0, 0, 0, 0], // how far it is from its hook, and how far it tilts
    chans: [], // each is one Recodeing-chan: seat, at, figure, eyes and mood
  };

  // ---- small helpers for WebGL ----
  /* All programs are started first and looked at later, so the browser prepares them side by side and the page stays free. */
  function start([vertex, fragment]) {
    const id = gl.createProgram(),
      made = [
        [gl.VERTEX_SHADER, vertex],
        [gl.FRAGMENT_SHADER, fragment],
      ].map(([type, text]) => {
        const s = gl.createShader(type);
        gl.shaderSource(s, text);
        gl.compileShader(s);
        gl.attachShader(id, s);
        return s;
      });
    gl.linkProgram(id);
    return { id, made };
  }
  const beside = gl.getExtension("KHR_parallel_shader_compile"),
    LOOK_MS = 25;
  const finished = (all) =>
    new Promise((go) => {
      (function look() {
        if (!beside || all.every(({ id }) => gl.getProgramParameter(id, beside.COMPLETION_STATUS_KHR))) go();
        else window.setTimeout(look, LOOK_MS);
      })();
    });
  function program({ id, made }) {
    if (!gl.getProgramParameter(id, gl.LINK_STATUS))
      throw new Error(
        [...made.map((s) => gl.getShaderInfoLog(s)), gl.getProgramInfoLog(id)].filter(Boolean).join(" ") ||
          "a program did not link",
      );
    const seen = new Map(),
      at = (name) => {
        if (!seen.has(name)) seen.set(name, gl.getUniformLocation(id, name));
        return seen.get(name);
      };
    const set = (values) => {
      for (const [name, v] of Object.entries(values)) {
        const u = at(name);
        if (u === null) continue;
        if (typeof v === "number") gl.uniform1f(u, v);
        else if (v.length === 16 && v.isMatrix) gl.uniformMatrix4fv(u, false, v);
        else if (name === "uPart") gl.uniformMatrix4fv(u, false, v);
        else if (v instanceof Uint32Array) gl.uniform4uiv(u, v);
        else gl[`uniform${v.per || v.length}fv`](u, v);
      }
    };
    return { id, set, int: (name, v) => gl.uniform1i(at(name), v), use: () => gl.useProgram(id) };
  }
  const buffer = (data, target = gl.ARRAY_BUFFER) => {
    const b = gl.createBuffer();
    gl.bindBuffer(target, b);
    gl.bufferData(target, data, gl.STATIC_DRAW);
    return b;
  };
  function shape(parts, order) {
    const vao = gl.createVertexArray();
    gl.bindVertexArray(vao);
    let slot = 0;
    for (const { data, sizes, each = 0 } of parts) {
      buffer(data);
      const step = sizes.reduce((a, n) => a + n, 0) * 4;
      let offset = 0;
      for (const n of sizes) {
        gl.enableVertexAttribArray(slot);
        gl.vertexAttribPointer(slot, n, gl.FLOAT, false, step, offset);
        gl.vertexAttribDivisor(slot, each);
        offset += n * 4;
        slot++;
      }
    }
    if (order) buffer(order, gl.ELEMENT_ARRAY_BUFFER);
    gl.bindVertexArray(null);
    return vao;
  }
  function picture(source, { flip = false, mips = false, smooth = true } = {}) {
    const t = gl.createTexture();
    const load = (from) => {
      gl.bindTexture(gl.TEXTURE_2D, t);
      gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, flip);
      gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, from);
      if (mips) gl.generateMipmap(gl.TEXTURE_2D);
    };
    load(source);
    wrap(mips ? gl.LINEAR_MIPMAP_LINEAR : gl.LINEAR, smooth ? gl.LINEAR : gl.NEAREST);
    const more = mips && gl.getExtension("EXT_texture_filter_anisotropic");
    if (more) gl.texParameterf(gl.TEXTURE_2D, more.TEXTURE_MAX_ANISOTROPY_EXT, 8);
    return { t, load };
  }
  function wrap(min, mag) {
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, min);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, mag);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  }
  /** A picture to draw into. With `mips` it can be read blurred; with `depth` things hide each other. */
  function target(w, h, { mips = false, depth = false } = {}) {
    const t = gl.createTexture(),
      f = gl.createFramebuffer();
    gl.bindTexture(gl.TEXTURE_2D, t);
    gl.texStorage2D(gl.TEXTURE_2D, mips ? 1 + Math.floor(Math.log2(Math.max(w, h))) : 1, gl.RGBA16F, w, h);
    wrap(mips ? gl.LINEAR_MIPMAP_LINEAR : gl.LINEAR, gl.LINEAR);
    gl.bindFramebuffer(gl.FRAMEBUFFER, f);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
    let d = null;
    if (depth) {
      d = gl.createRenderbuffer();
      gl.bindRenderbuffer(gl.RENDERBUFFER, d);
      gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_COMPONENT24, w, h);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, d);
    }
    return {
      t,
      f,
      w,
      h,
      drop: () => {
        gl.deleteTexture(t);
        gl.deleteFramebuffer(f);
        if (d) gl.deleteRenderbuffer(d);
      },
    };
  }
  function manySamples(w, h) {
    const f = gl.createFramebuffer(),
      c = gl.createRenderbuffer(),
      d = gl.createRenderbuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, f);
    [
      [c, gl.RGBA16F, gl.COLOR_ATTACHMENT0],
      [d, gl.DEPTH_COMPONENT24, gl.DEPTH_ATTACHMENT],
    ].forEach(([b, format, where]) => {
      gl.bindRenderbuffer(gl.RENDERBUFFER, b);
      gl.renderbufferStorageMultisample(gl.RENDERBUFFER, SAMPLES, format, w, h);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, where, gl.RENDERBUFFER, b);
    });
    return {
      f,
      w,
      h,
      drop: () => {
        gl.deleteFramebuffer(f);
        gl.deleteRenderbuffer(c);
        gl.deleteRenderbuffer(d);
      },
    };
  }

  // ---- the camera ----
  const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2],
    unit = (a) => {
      const l = Math.hypot(...a) || 1;
      return a.map((v) => v / l);
    };
  const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
  /** Where the camera stands and the matrix that puts a point on the screen. `sx` and `sy` slide the whole picture. */
  function look({ az, el, dist, at, fov, sx = 0, sy = 0 }, aspect) {
    const eye = [
        at[0] + dist * Math.cos(el) * Math.sin(az),
        Math.max(0.12, at[1] + dist * Math.sin(el)),
        at[2] + dist * Math.cos(el) * Math.cos(az),
      ],
      f = unit(at.map((v, i) => v - eye[i])),
      r = unit(cross(f, [0, 1, 0])),
      u = cross(r, f);
    const h = 1 / Math.tan(fov / 2),
      w = h / aspect,
      a = (FAR + NEAR) / (NEAR - FAR),
      b = (2 * FAR * NEAR) / (NEAR - FAR),
      er = dot(eye, r),
      eu = dot(eye, u),
      ef = dot(eye, f),
      m = new Float32Array(16);
    for (let i = 0; i < 3; i++) {
      m[i * 4] = w * r[i] + sx * f[i];
      m[i * 4 + 1] = h * u[i] + sy * f[i];
      m[i * 4 + 2] = -a * f[i];
      m[i * 4 + 3] = f[i];
    }
    m[12] = -w * er - sx * ef;
    m[13] = -h * eu - sy * ef;
    m[14] = a * ef + b;
    m[15] = -ef;
    m.isMatrix = true;
    return { eye, right: r, up: u, forward: f, m, h };
  }
  /** The point's place on the screen in CSS pixels, or null when it is behind the camera. */
  function project(p) {
    const m = lens.m,
      w = m[3] * p[0] + m[7] * p[1] + m[11] * p[2] + m[15];
    if (w <= 0) return null;
    const x = (m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12]) / w,
      y = (m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13]) / w;
    return { x: (x * 0.5 + 0.5) * canvas.clientWidth, y: (0.5 - y * 0.5) * canvas.clientHeight, w };
  }

  /** The ray that leaves the eye through a spot on the screen, given in CSS pixels. */
  function ray(x, y) {
    const {
        shot: { sx = 0, sy = 0 },
      } = state,
      a = (((x / canvas.clientWidth) * 2 - 1 - sx) * (canvas.clientWidth / canvas.clientHeight)) / lens.h,
      b = (1 - (y / canvas.clientHeight) * 2 - sy) / lens.h;
    return { from: lens.eye, along: unit(lens.forward.map((v, i) => v + lens.right[i] * a + lens.up[i] * b)) };
  }
  /** How high on the screen the horizon is, from -1 at the bottom to 1 at the top. */
  const horizon = () => (state.shot.sy || 0) - (lens.forward[1] / Math.max(0.05, lens.up[1])) * lens.h;

  let P,
    V,
    T,
    size = null,
    lens = null;
  /* Lets the page breathe between two pieces of work. */
  const rest = () => new Promise((go) => window.setTimeout(go));

  const loaded = (src) =>
    new Promise((go) => {
      const img = new window.Image();
      img.onload = () => go(img);
      img.onerror = () => go(null);
      img.src = src;
    });

  /* Recodeing-chan is built from code. That takes a moment, so a worker does it wherever there are workers. */
  const modelled = () =>
    new Promise((go) => {
      const here = () => go(window.boothChanWhole ? window.boothChanWhole() : null);
      try {
        const maker = new window.Worker("booth-chan-build.js");
        maker.onmessage = ({ data }) => go(data);
        maker.onerror = here;
      } catch {
        here(); // no workers in this browser
      }
    });
  function showChan(parts) {
    if (!parts) return;
    const list = (data, n) => ({ data, sizes: [n] });
    V.chan = shape(
      [
        list(parts.place, 3),
        list(parts.normal, 3),
        list(parts.marks, 2),
        list(parts.joints, 4),
        list(parts.weights, 4),
      ],
      parts.order,
    );
    V.chanCount = parts.order.length;
  }

  async function build() {
    const her = modelled();
    await rest();
    const names = ["solid", "road", "pane", "water", "rain", "chan", "city", "sky", "down", "up", "last"].concat(
        EFFECTS,
      ),
      started = names.map((k) => start(shaders[k]));
    await finished(started);
    P = Object.fromEntries(names.map((k, i) => [k, program(started[i])]));
    await rest();
    const booth = models.booth();
    await rest();
    const panes = models.panes(),
      tank = models.tank(),
      solidSizes = [3, 3, 2, 2];
    const quad = new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]);
    let seed = 7;
    const random = () => {
      seed = (seed * 16807) % 2147483647;
      return seed / 2147483647;
    };
    const drops = Float32Array.from({ length: DROPS * 4 }, random),
      town = [];
    for (let i = 0; i < 150; i++) {
      const a = random() * Math.PI * 2,
        far = 38 + random() * 34,
        low = random(),
        kind = random(),
        y = 0.6 + low * low * 15,
        tint =
          kind > 0.955
            ? [1, 0.1, 0.05]
            : kind > 0.8
              ? [0.18, 0.95, 0.52]
              : kind > 0.66
                ? [1, 0.8, 0.52]
                : [0.82, 0.92, 0.95],
        bright = 0.035 + 0.15 * random() ** 2.4;
      town.push(
        Math.sin(a) * far,
        y,
        Math.cos(a) * far,
        0.009 + 0.021 * random() ** 1.6,
        ...tint.map((v) => v * bright),
        kind > 0.955 && y > 5 ? 1 : 0,
      );
    }
    const g = 130;
    V = {
      booth: shape([{ data: booth.data, sizes: solidSizes }]),
      panes: shape([{ data: panes.data, sizes: solidSizes }]),
      tank: shape([{ data: tank.data, sizes: solidSizes }]),
      rain: shape([
        { data: quad, sizes: [2] },
        { data: drops, sizes: [4], each: 1 },
      ]),
      city: shape([
        { data: quad, sizes: [2] },
        { data: new Float32Array(town), sizes: [4, 4], each: 1 },
      ]),
      road: shape([{ data: new Float32Array([-g, -g, g, -g, -g, g, g, g]), sizes: [2] }]),
      flat: shape([{ data: quad, sizes: [2] }]),
      main: booth.mainCount,
      all: booth.count,
      tankCount: tank.count,
      town: town.length / 8,
    };
    if (STRIDE !== 10) throw new Error("the models changed shape");
    await rest();
    prints.drawSheet();
    prints.write(["", "recode"], { size: 96 });
    T = {
      decals: picture(sheet, { mips: true }),
      screen: picture(screen, { mips: true }),
      words: picture(words, { flip: true }),
      text: picture(doc.createElement("canvas"), { mips: true }),
    };
    const [shade, parts] = await Promise.all([loaded("booth-chan-shade.webp"), her]);
    showChan(parts);
    if (shade) T.shade = picture(shade, { smooth: false });
    if (doc.fonts && doc.fonts.load)
      doc.fonts
        .load(prints.font)
        .then(prints.drawSheet)
        .catch(() => {}); // without the font the signs keep the fallback
  }
  function resize(scale) {
    const w = Math.max(2, Math.round(canvas.clientWidth * scale)),
      h = Math.max(2, Math.round(canvas.clientHeight * scale));
    if (size && size.w === w && size.h === h) return;
    if (size) [size.many, size.behind, size.scene, size.mirror, ...size.glow].forEach((t) => t.drop());
    canvas.width = w;
    canvas.height = h;
    const half = (v, n) => Math.max(2, Math.round(v / 2 ** n));
    size = {
      w,
      h,
      many: manySamples(w, h),
      behind: target(w, h, { mips: true }),
      scene: target(w, h),
      mirror: target(half(w, 1), half(h, 1), { mips: true, depth: true }),
      glow: Array.from({ length: GLOW_LEVELS }, (_, i) => target(half(w, i + 1), half(h, i + 1))),
    };
  }

  // ---- one frame ----
  const parts = new Float32Array(16 * 16),
    rowsAt = new Float32Array(MAX_ROWS * 4),
    feet = new Float32Array(MAX_ROWS * 4),
    tones = new Float32Array(16 * 4),
    feels = new Float32Array(16 * 4),
    towers = new Float32Array(8),
    more = new Float32Array(MAX_ROWS * 4);
  [rowsAt, more, feet, tones, feels, towers].forEach((a) => {
    a.per = 4;
  });
  TONES.forEach(([r, g, b, rough, metal], i) => {
    tones.set([r, g, b, rough], i * 4);
    feels[i * 4] = metal;
  });
  const put = (part, m) => parts.set(m, part * 16),
    moved = (x, y, z) => [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, y, z, 1];
  /* The handset on its hook, a little off it, and turned around its lower end. */
  function tilted([x, y, z, angle]) {
    const [c, s] = [Math.cos(angle), Math.sin(angle)],
      [hx, hy] = HOOK;
    return [c, s, 0, 0, -s, c, 0, 0, 0, 0, 1, 0, x + hx - c * hx + s * hy, y + hy - s * hx - c * hy, z, 1];
  }
  function arrange() {
    for (let i = 0; i < 16; i++) put(i, moved(0, 0, 0));
    const [f, r, b, l] = state.gap;
    put(PART.front, moved(0, 0, f));
    put(PART.right, moved(r, 0, 0));
    put(PART.back, moved(0, 0, -b));
    put(PART.left, moved(-l, 0, 0));
    put(PART.roof, moved(0, state.lift, 0));
    put(PART.handset, tilted(state.handset));
    more.fill(0);
    state.rows.forEach((_, i) => more.set([...(state.water[i] || [0, 0, 0]), state.shown[i] ?? 1], i * 4));
    rowsAt.fill(0);
    state.rows.forEach(([x, z, power, red = 0], i) => rowsAt.set([x, z, power, red], i * 4));
    state.towers.forEach((t, i) => towers.set(t, i * 4));
    feet.fill(0);
    state.chans.forEach(({ seat, at, figure }) =>
      feet.set([at[0], at[2], at[1] + figure.rise * at[3], at[3]], seat * 4),
    );
  }
  const bind = (p, name, texture, unitAt) => {
    gl.activeTexture(gl.TEXTURE0 + unitAt);
    gl.bindTexture(gl.TEXTURE_2D, texture);
    p.int(name, unitAt);
  };
  function common(p, eye, w, h) {
    p.use();
    p.set({
      uVP: lens.m,
      uCam: eye,
      uLampAt: [0, LAMP_Y + state.lift, 0],
      uGap: state.gap,
      uRes: [w, h],
      uT: state.time,
      uRate: state.rate,
      uNow: state.now,
      uLamp: state.lamp,
      uLift: state.lift,
      uPixel: 2 / (lens.h * h),
      uRow: rowsAt,
      uMore: more,
      uPart: parts,
    });
    p.int("uRows", state.rows.length);
  }
  function solids(eye, w, h, flip) {
    const n = state.rows.length,
      { sx = 0, sy = 0 } = state.shot;
    gl.depthMask(false);
    common(P.sky, eye, w, h);
    P.sky.set({
      uRight: lens.right,
      uUp: lens.up,
      uForward: lens.forward,
      uLens: [(lens.h * h) / w, lens.h, sx, sy],
      uFlip: flip,
      uTower: towers,
      uGround: [horizon(), state.floor],
      uLit: state.lit,
    });
    gl.bindVertexArray(V.flat);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE);
    gl.depthMask(false);
    common(P.city, eye, w, h);
    P.city.set({ uFlip: flip });
    gl.bindVertexArray(V.city);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, V.town);
    gl.depthMask(true);
    gl.disable(gl.BLEND);
    common(P.solid, eye, w, h);
    P.solid.set({
      uFlip: flip,
      uTone: tones,
      uFeel: feels,
      uHeat: state.heat,
      uFeet: feet,
      uSigns: state.signs,
      uScreenLight: state.screenLight,
      uKey: state.key,
    });
    bind(P.solid, "uDecals", T.decals.t, 0);
    bind(P.solid, "uScreen", T.screen.t, 1);
    gl.bindVertexArray(V.booth);
    gl.drawArraysInstanced(gl.TRIANGLES, 0, V.main, n);
    gl.drawArrays(gl.TRIANGLES, V.main, V.all - V.main);
    if (V.chan && T.shade) figures(eye, w, h, flip);
    if (state.flight) letters(eye, w, h, flip);
  }
  /* A command on its way, and the drops it breaks into. */
  function letters(eye, w, h, flip) {
    const { canvas: text, count, fly, to, tone } = state.flight;
    if (text.stale) {
      T.text.load(text);
      text.stale = false;
    }
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    gl.depthMask(false);
    gl.bindVertexArray(V.flat);
    for (const [p, many] of [
      [P.flight, count],
      [P.spray, SPLASH],
    ]) {
      common(p, eye, w, h);
      p.set({ uFlip: flip, uFly: fly, uTo: to, uTone: tone });
      bind(p, "uText", T.text.t, 0);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, many);
    }
    gl.depthMask(true);
    gl.disable(gl.BLEND);
  }
  /* Each of them has bones of her own, so each is drawn by herself. */
  function figures(eye, w, h, flip) {
    common(P.chan, eye, w, h);
    P.chan.set({ uFlip: flip, uScreenLight: state.screenLight });
    bind(P.chan, "uShade", T.shade.t, 0);
    gl.bindVertexArray(V.chan);
    for (const { seat, at, figure, eyes, mood } of state.chans) {
      const [x, z] = state.rows[seat] || [0, 0];
      P.chan.set({ uAt: at, uStreet: [x, z], uBone: figure.rows, uHands: figure.hands, uLook: eyes, uMood: mood });
      P.chan.int("uSeat", seat);
      gl.drawElements(gl.TRIANGLES, V.chanCount, gl.UNSIGNED_SHORT, 0);
    }
  }
  function water(eye, w, h, flip) {
    if (!state.water.some(([level]) => level > 0.004)) return;
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    gl.enable(gl.CULL_FACE);
    gl.cullFace(flip < 0 ? gl.FRONT : gl.BACK);
    common(P.water, eye, w, h);
    P.water.set({ uFlip: flip });
    gl.bindVertexArray(V.tank);
    gl.drawArraysInstanced(gl.TRIANGLES, 0, V.tankCount, state.rows.length);
    gl.disable(gl.CULL_FACE);
    gl.disable(gl.BLEND);
  }
  /* The next request stands on what is spent, and what doesn't fit runs down the outside. */
  function overflow(p, count, eye, w, h, flip) {
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    gl.depthMask(false);
    common(p, eye, w, h);
    p.set({ uFlip: flip, uNext: state.next });
    gl.bindVertexArray(V.tank);
    gl.drawArraysInstanced(gl.TRIANGLES, 0, V.tankCount, count);
    gl.depthMask(true);
    gl.disable(gl.BLEND);
  }
  const ghost = (...view) => state.next[2] > 0.01 && overflow(P.ghost, 1, ...view),
    spill = (...view) => state.water.some(([, , much]) => much > 0.01) && overflow(P.spill, state.rows.length, ...view);
  function panes(eye, w, h, flip) {
    common(P.pane, eye, w, h);
    P.pane.set({
      uFlip: flip,
      uHot: state.hot,
      uMist: state.mist,
      uTouch: state.touch,
      uNote: state.note,
      uSimple: flip < 0 ? 1 : 0,
    });
    bind(P.pane, "uBehind", size.behind.t, 0);
    bind(P.pane, "uWords", T.words.t, 1);
    gl.bindVertexArray(V.panes);
    const out = [
      [0, 0, 1],
      [1, 0, 0],
      [0, 0, -1],
      [-1, 0, 0],
    ]
      .map((n, i) => ({ i, d: dot(n, eye) }))
      .sort((a, b) => a.d - b.d);
    for (const { i } of out) gl.drawArraysInstanced(gl.TRIANGLES, i * 6, 6, state.rows.length);
  }
  const into = (t) => {
    gl.bindFramebuffer(gl.FRAMEBUFFER, t ? t.f : null);
    gl.viewport(0, 0, t ? t.w : size.w, t ? t.h : size.h);
  };
  const resolve = (from, to) => {
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, from.f);
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, to.f);
    gl.blitFramebuffer(0, 0, from.w, from.h, 0, 0, to.w, to.h, gl.COLOR_BUFFER_BIT, gl.NEAREST);
  };
  const blurred = (t) => {
    gl.bindTexture(gl.TEXTURE_2D, t.t);
    gl.generateMipmap(gl.TEXTURE_2D);
  };
  /** Turns the camera to `state.shot`. `project` and `ray` go by it. */
  const aim = () => {
    lens = look(state.shot, canvas.clientWidth / canvas.clientHeight);
  };
  function draw() {
    const { w, h } = size;
    aim();
    arrange();
    if (screen.stale) {
      T.screen.load(screen);
      screen.stale = false;
    }
    if (sheet.stale) {
      T.decals.load(sheet);
      sheet.stale = false;
    }
    if (words.stale) {
      T.words.load(words);
      words.stale = false;
    }
    gl.enable(gl.DEPTH_TEST);
    gl.disable(gl.CULL_FACE);
    gl.clearColor(0, 0, 0, 1);
    const under = [lens.eye[0], -lens.eye[1], lens.eye[2]];
    into(size.mirror);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    solids(under, size.mirror.w, size.mirror.h, -1);
    water(under, size.mirror.w, size.mirror.h, -1);
    ghost(under, size.mirror.w, size.mirror.h, -1);
    spill(under, size.mirror.w, size.mirror.h, -1);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    gl.depthMask(false);
    panes(under, size.mirror.w, size.mirror.h, -1);
    gl.depthMask(true);
    gl.disable(gl.BLEND);
    gl.activeTexture(gl.TEXTURE0);
    blurred(size.mirror);
    into(size.many);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    solids(lens.eye, w, h, 1);
    common(P.road, lens.eye, w, h);
    P.road.set({ uWet: state.wet, uRing: state.ring });
    bind(P.road, "uMirror", size.mirror.t, 0);
    gl.bindVertexArray(V.road);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    water(lens.eye, w, h, 1);
    ghost(lens.eye, w, h, 1);
    resolve(size.many, size.behind);
    gl.activeTexture(gl.TEXTURE0);
    blurred(size.behind);
    into(size.many);
    panes(lens.eye, w, h, 1);
    spill(lens.eye, w, h, 1);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    gl.depthMask(false);
    common(P.rain, lens.eye, w, h);
    const mid = lens.eye.map((v, i) => v + lens.forward[i] * 4.4 - BOX[i] / 2);
    mid[1] = -0.05;
    P.rain.set({ uBox: BOX, uBoxAt: mid });
    bind(P.rain, "uBehind", size.behind.t, 0);
    gl.bindVertexArray(V.rain);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, DROPS);
    gl.depthMask(true);
    gl.disable(gl.BLEND);
    gl.disable(gl.DEPTH_TEST);
    resolve(size.many, size.scene);
    finish();
  }
  function finish() {
    const g = size.glow;
    gl.bindVertexArray(V.flat);
    P.down.use();
    let from = size.scene;
    g.forEach((t, i) => {
      into(t);
      bind(P.down, "uFrom", from.t, 0);
      P.down.set({ uStep: [1 / from.w, 1 / from.h], uAmount: i ? 0 : 0.35 });
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      from = t;
    });
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE);
    P.up.use();
    for (let i = g.length - 1; i > 0; i--) {
      into(g[i - 1]);
      bind(P.up, "uFrom", g[i].t, 0);
      P.up.set({ uStep: [1 / g[i].w, 1 / g[i].h], uAmount: 0.9 });
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    }
    gl.disable(gl.BLEND);
    into(null);
    P.last.use();
    bind(P.last, "uFrom", size.scene.t, 0);
    bind(P.last, "uGlow", g[0].t, 1);
    P.last.set({
      uAmount: state.glow,
      uNow: state.now,
      uDim: state.dim,
      uTint: [1, 1, 1, 1],
    });
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  }

  /** `prepared` settles when the first picture can be drawn, or fails when it never can. */
  window.booth = {
    prepared: build(),
    shelf: SHELF,
    state,
    aim,
    draw,
    resize,
    project,
    ray,
    words,
    prints,
    SIGNS: {
      name: 0,
      limit: (DECALS.limit[1] - DECALS.sign[1]) / SHEET,
      other: (DECALS.other[1] - DECALS.sign[1]) / SHEET,
    },
    rest,
    canvas,
  };
})();
