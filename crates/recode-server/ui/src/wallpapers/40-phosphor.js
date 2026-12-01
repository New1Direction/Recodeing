"use strict";

// Phosphor: a vector oscilloscope left running in a dark room.
// Technique: an electron beam is moved along a closed figure (a Lissajous sum of integer
// harmonics, a harmonograph that spirals in and out, or a wireframe solid walked edge by edge).
// Each frame the stretch of path the beam covered is drawn as short strokes into a persistence
// buffer; every stroke carries the same energy, so slow stretches and corners burn brighter.
// The buffer holds two phosphor layers that decay at different rates: a fast bright flash and a
// slow afterglow. Which figure is on screen is decided by slow noise, so it morphs for ever.
// The display pass adds bloom, a graticule and the curved glass.

(() => {
  const { register } = globalThis.RecodeScenes;

  const TAU = Math.PI * 2;
  const STATE_LONG_SIDE = 1024;   // persistence buffer size along the longer side
  const CYCLES_PER_SECOND = 1.5;  // how often the beam retraces the whole figure, per clock second
  const STROKES_PER_CYCLE = 1600; // path resolution
  const MAX_STROKES = 420;        // per frame
  const MAX_FRAME_SECONDS = 0.1;  // longest frame drawn without a gap
  const BEAM_RADIUS = 1.5;        // spot size in buffer texels
  const STROKE_ENERGY = 1.9;      // brightness of a stroke of nominal length
  const FAST_DECAY = 0.075;       // seconds: the bright flash
  const SLOW_DECAY = 1.5;         // seconds: the afterglow
  const FIGURE_SIZE = 0.43;       // of the screen height
  const MODE_RATE = 0.011;        // figure changes per clock second
  const HARMONICS = 7;            // the first four are always present, activity adds the rest
  const OCTA = [0, 2, 1, 3, 0, 4, 2, 5, 1, 4, 3, 5, 0];           // one closed walk over all 12 edges
  const CUBE = [0, 1, 3, 2, 0, 4, 5, 1, 5, 7, 3, 7, 6, 2, 6, 4, 0]; // 16 steps, 4 edges twice
  const OCTA_VERTS = [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]];
  const CUBE_VERTS = Array.from({ length: 8 }, (_, i) => [i & 1, (i >> 1) & 1, (i >> 2) & 1].map((bit) => (bit * 2 - 1) * 0.6));

  const fract = (v) => v - Math.floor(v);
  const hash = (n) => fract(Math.sin(n) * 43758.5453);
  const smooth = (a, b, v) => { const x = Math.min(1, Math.max(0, (v - a) / (b - a))); return x * x * (3 - 2 * x); };
  const ringDistance = (a, b) => { const d = Math.abs(a - b); return Math.min(d, 4 - d); };
  // The beam lingers at each corner, as a real vector display does.
  const dwell = (f) => f + (f * f * (3 - 2 * f) - f) * 0.75;

  /** Everything about the figure that only changes slowly, worked out once per frame. */
  function shapeAt(t, frame) {
    const slow = (rate, lane) => {
      const x = t * rate, i = Math.floor(x), f = x - i, k = lane * 311.7 + frame.seed;
      const a = hash(i * 127.1 + k), b = hash((i + 1) * 127.1 + k);
      return a + (b - a) * f * f * (3 - 2 * f);
    };
    const busy = smooth(0.15, 0.9, frame.activity);
    const nudge = [(frame.pointer.x - 0.5) * 0.9, (frame.pointer.y - 0.5) * 0.9];
    // Two wandering dials pick which base harmonic leads on each axis; they are kept apart so
    // the figure is always a true a:b Lissajous, never a plain ellipse.
    const dialX = 4 * fract(t * 0.004 + 2 * slow(0.009, 1));
    const dialY = (dialX + 1 + 1.2 * slow(0.008, 2)) % 4;
    const waves = [];
    let totalX = 0, totalY = 0;
    for (let k = 1; k <= HARMONICS; k++) {
      const base = (k - 1) % 4;
      let ax = Math.exp(-2.6 * ringDistance(base, dialX) ** 2), ay = Math.exp(-2.6 * ringDistance(base, dialY) ** 2);
      if (k > 4) { ax = (0.1 + 0.3 * slow(0.02, k)) * busy; ay = (0.1 + 0.3 * slow(0.02, k + 9)) * busy; }
      waves.push({ k, ax, ay, px: t * (0.05 + 0.013 * k) + k * 1.3 + nudge[0] * k, py: -t * (0.041 + 0.009 * k) + k * 2.9 + nudge[1] * k });
      totalX += ax * (k > 4 ? 0.4 : 1);
      totalY += ay * (k > 4 ? 0.4 : 1);
    }
    const turn = t * MODE_RATE + 0.4 * slow(0.02, 61) + frame.seed;
    const blend = smooth(0.86, 1, fract(turn));
    const modeAt = (n) => Math.floor(hash(n * 91.7 + 3.7) * 3);
    const weights = [0, 0, 0];
    weights[modeAt(Math.floor(turn))] += 1 - blend;
    weights[modeAt(Math.floor(turn) + 1)] += blend;
    return {
      weights, waves, totalX, totalY, busy, nudge,
      swing: t * 0.07, mixX: 0.6 * slow(0.009, 41), mixY: 0.6 * slow(0.008, 47),
      solid: smooth(0.42, 0.58, slow(0.007, 53)),
      spin: t * 0.09 + nudge[0] * 2, tip: t * 0.057 + 0.5 + nudge[1] * 2,
    };
  }

  /** Where the beam is at `u` (0..1 around the figure), written into `out` as x, y in about -1..1. */
  function beamAt(shape, u, out) {
    const th = u * TAU;
    let x = 0, y = 0;
    if (shape.weights[0] > 0) {
      let hx = 0, hy = 0;
      for (const wave of shape.waves) { hx += wave.ax * Math.sin(wave.k * th + wave.px); hy += wave.ay * Math.sin(wave.k * th + wave.py); }
      x += shape.weights[0] * hx / shape.totalX;
      y += shape.weights[0] * hy / shape.totalY;
    }
    if (shape.weights[1] > 0) {
      // Two pendulums losing and regaining their swing: the curve spirals in, then out again.
      const env = (0.16 + 0.84 * Math.abs(1 - 2 * u)) * shape.weights[1], s = shape.swing;
      x += env * (Math.sin(8 * th + s + shape.nudge[0]) * (1 - shape.mixX) + Math.sin(12 * th - s * 0.7) * shape.mixX + shape.busy * 0.14 * Math.sin(31 * th + s * 9));
      y += env * (Math.sin(12 * th + shape.nudge[1]) * (1 - shape.mixY) + Math.sin(10 * th + s * 0.85) * shape.mixY + shape.busy * 0.14 * Math.sin(29 * th - s * 9));
    }
    if (shape.weights[2] > 0) {
      const eo = Math.min(u * 12, 11.9999), ec = Math.min(u * 16, 15.9999);
      const io = Math.floor(eo), ic = Math.floor(ec), fo = dwell(eo - io), fc = dwell(ec - ic);
      const v = [0, 0, 0];
      for (let axis = 0; axis < 3; axis++) {
        const octa = OCTA_VERTS[OCTA[io]][axis] * (1 - fo) + OCTA_VERTS[OCTA[io + 1]][axis] * fo;
        const cube = CUBE_VERTS[CUBE[ic]][axis] * (1 - fc) + CUBE_VERTS[CUBE[ic + 1]][axis] * fc;
        v[axis] = octa + (cube - octa) * shape.solid;
      }
      const cs = Math.cos(shape.spin), sn = Math.sin(shape.spin), ct = Math.cos(shape.tip), st = Math.sin(shape.tip);
      const rx = v[0] * cs - v[2] * sn, rz = v[0] * sn + v[2] * cs;
      const ry = v[1] * ct - rz * st, depth = v[1] * st + rz * ct;
      const scale = (3.1 / (3.4 + depth)) * shape.weights[2];
      // Under load the deflection picks up a ripple, like a signal ringing down a long cable.
      const ring = shape.busy * 0.011 * shape.weights[2];
      x += rx * scale + ring * Math.sin(168 * th + shape.swing * 9);
      y += ry * scale + ring * Math.sin(152 * th - shape.swing * 7);
    }
    out[0] = x;
    out[1] = y;
  }

  const VERTEX_QUAD = "#version 300 es\nin vec2 a_pos; void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }";
  const VERTEX_STROKE = `#version 300 es
    in vec4 a_stroke;   // clip x, clip y, side (-1..1 across the beam), energy
    out vec2 v_beam;
    void main() { v_beam = a_stroke.zw; gl_Position = vec4(a_stroke.xy, 0.0, 1.0); }`;
  const FRAGMENT_STROKE = `#version 300 es
    precision highp float;
    in vec2 v_beam; out vec4 outColor;
    void main() { float e = v_beam.y * exp(-4.5 * v_beam.x * v_beam.x); outColor = vec4(e, e * 0.3, 0.0, 1.0); }`;
  const FRAGMENT_DECAY = `#version 300 es
    precision highp float;
    uniform sampler2D u_state; uniform vec2 u_sres; uniform vec3 u_fade; out vec4 outColor;
    void main() { outColor = vec4(max(texture(u_state, gl_FragCoord.xy / u_sres).rg * u_fade.xy - u_fade.z, 0.0), 0.0, 1.0); }`;
  const FRAGMENT_DISPLAY = `#version 300 es
    precision highp float;
    uniform sampler2D u_state; uniform vec2 u_res; uniform vec2 u_px; uniform vec3 u_bg; uniform vec3 u_a;
    out vec4 outColor;
    const float DIVISIONS = 8.0;   // graticule squares over the screen height
    vec2 trace(vec2 uv) { return texture(u_state, uv).rg; }
    void main() {
      vec2 uv = gl_FragCoord.xy / u_res;
      float aspect = u_res.x / u_res.y;
      vec2 p = (uv - 0.5) * vec2(aspect, 1.0);
      // The tube face bulges: bend the picture a little toward the corners.
      vec2 q = p * (1.0 + 0.07 * dot(p, p));
      vec2 suv = q / vec2(aspect, 1.0) + 0.5;
      vec2 core = trace(suv);
      vec2 halo = vec2(0.0);
      for (int i = 0; i < 8; i++) {
        float a = float(i) * 0.7854 + 0.3;
        halo += trace(suv + vec2(cos(a), sin(a)) * u_px * (i % 2 == 0 ? 3.5 : 8.0));
      }
      halo /= 8.0;
      float hot = 1.0 - exp(-1.1 * core.r);
      float after = 1.0 - exp(-3.0 * core.g);
      float bloom = 1.0 - exp(-1.2 * (halo.r + 0.6 * halo.g));

      float paper = step(0.5, dot(u_bg, vec3(0.2126, 0.7152, 0.0722)));
      float edge = smoothstep(1.05, 0.25, length(p * vec2(0.9, 1.25)));
      // Graticule etched in the glass, with finer ticks on the two centre lines.
      vec2 g = q * DIVISIONS;
      vec2 line = abs(fract(g + 0.5) - 0.5);
      float px = DIVISIONS / u_res.y;
      float grid = max(smoothstep(1.5 * px, 0.0, line.x), smoothstep(1.5 * px, 0.0, line.y));
      vec2 tick = abs(fract(g * 5.0 + 0.5) - 0.5) / 5.0;
      grid = max(grid, smoothstep(1.5 * px, 0.0, tick.x) * step(abs(g.y), 0.12));
      grid = max(grid, smoothstep(1.5 * px, 0.0, tick.y) * step(abs(g.x), 0.12));
      grid *= step(abs(g.y), 4.02) * step(abs(g.x), 5.02) * edge;
      // A window somewhere behind the viewer, caught in the curved glass.
      vec2 r = (p - vec2(-0.52, 0.27)) * mat2(0.96, -0.28, 0.28, 0.96);
      r.y += 0.5 * r.x * r.x;
      float pane = smoothstep(0.17, 0.11, abs(r.x)) * smoothstep(0.09, 0.05, abs(r.y));
      pane *= 0.55 + 0.45 * smoothstep(0.004, 0.012, abs(r.x + 0.02)) * smoothstep(0.004, 0.012, abs(r.y));

      vec3 phosphor = u_a;
      vec3 dark = u_bg * (0.35 + 0.5 * edge) + phosphor * 0.012 * edge;
      dark += phosphor * grid * 0.12 + vec3(0.6, 0.7, 0.8) * pane * 0.04;
      dark += phosphor * (after * 0.6 + bloom * 0.3) + mix(phosphor, vec3(1.0), 0.72) * hot * 0.95;
      vec3 light = u_bg * (0.86 + 0.14 * edge) - grid * 0.07 + pane * 0.03;
      light = mix(light, phosphor * 0.5, clamp(after * 0.6 + bloom * 0.18 + hot, 0.0, 1.0));
      outColor = vec4(mix(dark, light, paper), 1.0);
    }`;

  function build(gl, vertexSource, fragmentSource, attribute) {
    const program = gl.createProgram();
    for (const [type, source] of [[gl.VERTEX_SHADER, vertexSource], [gl.FRAGMENT_SHADER, fragmentSource]]) {
      const shader = gl.createShader(type);
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      gl.attachShader(program, shader);
      gl.deleteShader(shader);
    }
    gl.bindAttribLocation(program, 0, attribute);
    gl.linkProgram(program);
    if (gl.getProgramParameter(program, gl.LINK_STATUS)) return program;
    gl.deleteProgram(program);
    return null;
  }

  function create(canvas) {
    const gl = canvas.getContext("webgl2", { antialias: false, alpha: false, powerPreference: "low-power", preserveDrawingBuffer: false });
    if (!gl) return null;
    const floatTargets = Boolean(gl.getExtension("EXT_color_buffer_float") || gl.getExtension("EXT_color_buffer_half_float"));
    const programs = {
      stroke: build(gl, VERTEX_STROKE, FRAGMENT_STROKE, "a_stroke"),
      decay: build(gl, VERTEX_QUAD, FRAGMENT_DECAY, "a_pos"),
      display: build(gl, VERTEX_QUAD, FRAGMENT_DISPLAY, "a_pos"),
    };
    if (!programs.stroke || !programs.decay || !programs.display) return null;
    const uniform = (program, name) => gl.getUniformLocation(program, name);
    const quad = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, quad);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
    const strokeData = new Float32Array(MAX_STROKES * 24);
    const strokes = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, strokes);
    gl.bufferData(gl.ARRAY_BUFFER, strokeData.byteLength, gl.DYNAMIC_DRAW);
    gl.enableVertexAttribArray(0);

    let targets = [];
    let stateWidth = 0, stateHeight = 0;
    let beam = 0;                 // where the beam is around the figure, 0..1
    const from = [0, 0], to = [0, 0];

    function freeTargets() {
      for (const target of targets) { gl.deleteTexture(target.texture); gl.deleteFramebuffer(target.framebuffer); }
      targets = [];
    }
    // The buffer keeps the canvas aspect; it is only rebuilt when that changes.
    function ensureState() {
      const aspect = canvas.width / Math.max(1, canvas.height);
      const width = Math.max(8, Math.round(aspect >= 1 ? STATE_LONG_SIDE : STATE_LONG_SIDE * aspect));
      const height = Math.max(8, Math.round(aspect >= 1 ? STATE_LONG_SIDE / aspect : STATE_LONG_SIDE));
      if (targets.length && Math.abs(width - stateWidth) <= 2 && Math.abs(height - stateHeight) <= 2) return;
      freeTargets();
      stateWidth = width;
      stateHeight = height;
      for (let index = 0; index < 2; index++) {
        const texture = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, texture);
        if (floatTargets) gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA16F, width, height, 0, gl.RGBA, gl.HALF_FLOAT, null);
        else gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, width, height, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
        for (const [name, value] of [[gl.TEXTURE_MIN_FILTER, gl.LINEAR], [gl.TEXTURE_MAG_FILTER, gl.LINEAR], [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE]]) gl.texParameteri(gl.TEXTURE_2D, name, value);
        const framebuffer = gl.createFramebuffer();
        gl.bindFramebuffer(gl.FRAMEBUFFER, framebuffer);
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
        gl.clearColor(0, 0, 0, 1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        targets.push({ texture, framebuffer });
      }
    }

    /** Fill the stroke buffer with the path covered this frame; returns the vertex count. */
    function layStrokes(frame, span) {
      const shape = shapeAt(frame.time, frame);
      const count = Math.min(MAX_STROKES, Math.max(1, Math.ceil(span * STROKES_PER_CYCLE)));
      const size = FIGURE_SIZE * stateHeight * (1 + 0.07 * frame.pulse);
      const nominal = (5 * stateHeight * span) / count;   // stroke length of an average figure
      const energy = STROKE_ENERGY * (1 + 0.8 * frame.pulse);
      const toClipX = 2 / stateWidth, toClipY = 2 / stateHeight, reach = 2 * BEAM_RADIUS;
      beamAt(shape, beam, from);
      let offset = 0;
      for (let index = 1; index <= count; index++) {
        beamAt(shape, fract(beam + (span * index) / count), to);
        let dx = (to[0] - from[0]) * size, dy = (to[1] - from[1]) * size;
        const length = Math.hypot(dx, dy);
        // A stroke shorter than the spot still lands its full energy: that is the corner glow.
        const drawn = Math.max(length, 1);
        if (length < 1e-4) { dx = 1; dy = 0; } else { dx /= length; dy /= length; }
        const weight = (energy * nominal) / (drawn + 0.6 * nominal);
        const mx = (from[0] + to[0]) * 0.5 * size, my = (from[1] + to[1]) * 0.5 * size;
        const hx = dx * drawn * 0.5, hy = dy * drawn * 0.5, nx = -dy * reach, ny = dx * reach;
        for (const [along, side] of [[-1, -1], [1, -1], [-1, 1], [1, -1], [1, 1], [-1, 1]]) {
          strokeData[offset++] = (mx + along * hx + side * nx) * toClipX;
          strokeData[offset++] = (my + along * hy + side * ny) * toClipY;
          strokeData[offset++] = side;
          strokeData[offset++] = weight;
        }
        from[0] = to[0];
        from[1] = to[1];
      }
      beam = fract(beam + span);
      return offset / 4;
    }

    function bindState(program, texture) {
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, texture);
      gl.uniform1i(uniform(program, "u_state"), 0);
    }

    return {
      draw(frame) {
        ensureState();
        const dt = Math.min(frame.dt || 0, MAX_FRAME_SECONDS);
        if (dt > 0) {
          const [read, write] = targets;
          gl.bindFramebuffer(gl.FRAMEBUFFER, write.framebuffer);
          gl.viewport(0, 0, stateWidth, stateHeight);
          gl.disable(gl.BLEND);
          gl.useProgram(programs.decay);
          bindState(programs.decay, read.texture);
          gl.uniform2f(uniform(programs.decay, "u_sres"), stateWidth, stateHeight);
          // Eight-bit buffers need a small floor taken off, or the afterglow never reaches black.
          gl.uniform3f(uniform(programs.decay, "u_fade"), Math.exp(-dt / FAST_DECAY), Math.exp(-dt / SLOW_DECAY), floatTargets ? 0.0004 : 0.004);
          gl.bindBuffer(gl.ARRAY_BUFFER, quad);
          gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
          gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);

          const vertices = layStrokes(frame, dt * (0.6 + 1.6 * frame.activity) * CYCLES_PER_SECOND);
          gl.useProgram(programs.stroke);
          gl.bindBuffer(gl.ARRAY_BUFFER, strokes);
          gl.bufferSubData(gl.ARRAY_BUFFER, 0, strokeData, 0, vertices * 4);
          gl.vertexAttribPointer(0, 4, gl.FLOAT, false, 0, 0);
          gl.enable(gl.BLEND);
          gl.blendFunc(gl.ONE, gl.ONE);
          gl.drawArrays(gl.TRIANGLES, 0, vertices);
          gl.disable(gl.BLEND);
          targets = [write, read];
        }
        gl.bindFramebuffer(gl.FRAMEBUFFER, null);
        gl.viewport(0, 0, canvas.width, canvas.height);
        gl.useProgram(programs.display);
        bindState(programs.display, targets[0].texture);
        gl.uniform2f(uniform(programs.display, "u_res"), canvas.width, canvas.height);
        gl.uniform2f(uniform(programs.display, "u_px"), 1 / stateWidth, 1 / stateHeight);
        gl.uniform3fv(uniform(programs.display, "u_bg"), frame.colors.bg);
        gl.uniform3fv(uniform(programs.display, "u_a"), frame.colors.a);
        gl.bindBuffer(gl.ARRAY_BUFFER, quad);
        gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      },
      dispose(releaseContext) {
        freeTargets();
        for (const program of Object.values(programs)) gl.deleteProgram(program);
        gl.deleteBuffer(quad);
        gl.deleteBuffer(strokes);
        if (releaseContext) gl.getExtension("WEBGL_lose_context")?.loseContext();
      },
    };
  }

  register({
    id: "phosphor",
    name: "Phosphor",
    note: "A beam drawing on dark glass",
    family: "retro",
    scale: 0.8,
    warmup: 70,
    create,
  });
})();
