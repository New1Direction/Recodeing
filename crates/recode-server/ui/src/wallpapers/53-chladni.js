"use strict";

// Chladni: a vibrating metal plate dusted with sand that gathers into nodal figures.
// Technique: the plate's standing wave for a pair of modes (n, m) is
// cos(n pi x) cos(m pi y) + s cos(m pi x) cos(n pi y). Every grain of sand takes a random step
// each frame whose length is the plate's vibration amplitude where the grain lies, so grains
// are thrown about on the moving parts and come to rest on the still lines. Every so often
// the driving frequency changes (a new pair of modes) and the sand migrates into the new figure.
// Grains are simulated on the CPU and drawn as WebGL points over a brushed-metal shader. A
// finger (the cursor) damps the plate around it.

(() => {
  const { register } = globalThis.RecodeScenes;

  const GRAIN_COUNT = 20000;
  const GRID_WIDTH = 160; // amplitude lookup grid, read with interpolation
  const GRID_HEIGHT = 90;
  const STEP = 0.022;
  const REST_JITTER = 0.012; // grains never lie perfectly still, so a line of sand has some width // a grain's throw at full amplitude, in plate heights per frame
  const RETUNE_SECONDS = [24, 40]; // scene seconds between changes of frequency
  const RETUNE_BLEND = 0.5; // how fast one figure gives way to the next, per second
  const FINGER_RADIUS = 0.2; // plate heights
  const GL_OPTIONS = { antialias: false, alpha: false, powerPreference: "low-power", preserveDrawingBuffer: false };

  const PLATE_VERTEX = "#version 300 es\nin vec2 a_pos; void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }";
  const PLATE_FRAGMENT = `#version 300 es
    precision highp float;
    uniform vec2 u_res; uniform float u_time; uniform float u_act; uniform float u_blend; uniform float u_finger;
    uniform vec3 u_bg; uniform vec3 u_a; uniform vec3 u_b; uniform vec3 u_from; uniform vec3 u_to; uniform vec2 u_mouse;
    out vec4 outColor;
    float hash(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }
    float noise(vec2 p) {
      vec2 i = floor(p), f = fract(p); vec2 u = f * f * (3.0 - 2.0 * f);
      return mix(mix(hash(i), hash(i + vec2(1.0, 0.0)), u.x), mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), u.x), u.y);
    }
    float wave(vec2 p, vec3 mode) {
      vec2 n = cos(mode.x * 3.14159265 * p), m = cos(mode.y * 3.14159265 * p);
      return n.x * m.y + mode.z * m.x * n.y;
    }
    void main() {
      vec2 uv = gl_FragCoord.xy / u_res;
      float aspect = u_res.x / u_res.y;
      float day = step(0.5, dot(u_bg, vec3(0.2126, 0.7152, 0.0722)));
      // Brushed metal: fine scratches along x, broader bands of polish.
      float scratch = 0.55 * noise(vec2(uv.x * aspect * 7.0, gl_FragCoord.y * 0.9)) + 0.45 * noise(vec2(uv.x * aspect * 1.6 + 7.0, gl_FragCoord.y * 0.22));
      // A soft reflection lies across the brushing and leans a little with the cursor.
      float lean = uv.y - 0.64 - 0.06 * sin(u_time * 0.05) - (u_mouse.y - 0.5) * 0.08 + (uv.x - 0.5) * 0.1;
      float sheen = exp(-lean * lean / 0.05) + 0.35 * exp(-(uv.y - 0.08) * (uv.y - 0.08) / 0.012);
      vec2 finger = (uv - u_mouse) * vec2(aspect, 1.0);
      float touch = u_finger * smoothstep(${FINGER_RADIUS}, 0.03, length(finger));
      // Where the plate moves, its reflection blurs: the mode shows faintly in the metal itself.
      float moving = abs(mix(wave(uv, u_from), wave(uv, u_to), u_blend)) * (1.0 - touch);
      vec3 steel = mix(u_bg * 1.25 + 0.022 + u_b * 0.015, u_bg * 0.84, day);
      vec3 glint = mix(mix(vec3(0.5, 0.56, 0.62), u_b, 0.3) * 0.27, vec3(0.13), day);
      vec3 col = steel * (0.62 + 0.5 * scratch) + glint * sheen * (0.35 + 0.9 * scratch) * (1.0 - 0.35 * moving * (0.4 + u_act));
      col *= 1.0 - 0.4 * touch; // the finger's shadow
      // The bolt that clamps the plate at its centre.
      float bolt = length((uv - 0.5) * vec2(aspect, 1.0));
      col = mix(col, steel * (0.5 + 1.4 * smoothstep(0.012, -0.012, (uv.y - 0.5) - (uv.x - 0.5) * aspect)), smoothstep(0.024, 0.021, bolt));
      col *= 1.0 - 0.45 * smoothstep(0.021, 0.026, bolt) * smoothstep(0.045, 0.026, bolt);
      col *= mix(0.5, 0.82, day) + (1.0 - mix(0.5, 0.82, day)) * smoothstep(1.25, 0.25, length(uv - 0.5) * 1.5);
      outColor = vec4(col, 1.0);
    }`;

  const GRAIN_VERTEX = `#version 300 es
    in vec2 a_pos;
    uniform vec2 u_shift; uniform float u_size;
    out float v_tone;
    void main() {
      v_tone = fract(sin(float(gl_VertexID) * 12.9898) * 43758.5453); // every grain its own size and shade
      gl_Position = vec4(a_pos * 2.0 - 1.0 + u_shift, 0.0, 1.0);
      gl_PointSize = u_size * (0.7 + 0.7 * v_tone);
    }`;
  const GRAIN_FRAGMENT = `#version 300 es
    precision highp float;
    uniform vec4 u_color;
    in float v_tone;
    out vec4 outColor;
    void main() {
      float disc = smoothstep(0.5, 0.25, length(gl_PointCoord - 0.5));
      outColor = vec4(u_color.rgb * (0.72 + 0.4 * v_tone), u_color.a * disc);
    }`;

  function build(gl, vertexSource, fragmentSource) {
    const program = gl.createProgram();
    for (const [type, source] of [[gl.VERTEX_SHADER, vertexSource], [gl.FRAGMENT_SHADER, fragmentSource]]) {
      const shader = gl.createShader(type);
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      gl.attachShader(program, shader);
      gl.deleteShader(shader); // freed with the program
    }
    gl.bindAttribLocation(program, 0, "a_pos");
    gl.linkProgram(program);
    if (gl.getProgramParameter(program, gl.LINK_STATUS)) return program;
    gl.deleteProgram(program);
    return null;
  }

  /** A pair of modes and the sign that joins them: one Chladni figure. */
  function pickMode(previous) {
    for (;;) {
      const n = 1 + Math.floor(Math.random() * 7), m = 1 + Math.floor(Math.random() * 7);
      if (n === m || n + m < 5 || n + m > 11 || (previous && n === previous[0] && m === previous[1])) continue;
      return [n, m, Math.random() < 0.5 ? -1 : 1];
    }
  }

  function create(canvas) {
    const gl = canvas.getContext("webgl2", GL_OPTIONS);
    if (!gl) return null;
    const plate = build(gl, PLATE_VERTEX, PLATE_FRAGMENT);
    const grainProgram = build(gl, GRAIN_VERTEX, GRAIN_FRAGMENT);
    if (!plate || !grainProgram) return null;

    const quad = gl.createVertexArray();
    gl.bindVertexArray(quad);
    const quadBuffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, quadBuffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);

    const grains = new Float32Array(GRAIN_COUNT * 2).map(() => Math.random());
    const sand = gl.createVertexArray();
    gl.bindVertexArray(sand);
    const sandBuffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, sandBuffer);
    gl.bufferData(gl.ARRAY_BUFFER, grains, gl.DYNAMIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);

    const amplitude = new Float32Array(GRID_WIDTH * GRID_HEIGHT);
    const tables = { fromX: [], fromY: [], toX: [], toY: [] }; // cos(k pi x) for each mode number, per column and row
    let from = pickMode(null), to = from, blend = 1, retuneAt = -1, lastPulse = 0, dice = (Math.random() * 4294967296) | 0;

    /** cos(n pi t) and cos(m pi t) sampled along one axis. */
    function axisTable(mode, length) {
      const table = new Float32Array(length * 2);
      for (let i = 0; i < length; i++) {
        const t = (i + 0.5) / length;
        table[i * 2] = Math.cos(mode[0] * Math.PI * t);
        table[i * 2 + 1] = Math.cos(mode[1] * Math.PI * t);
      }
      return table;
    }

    function retune(time) {
      from = to; to = pickMode(from); blend = 0;
      retuneAt = time + RETUNE_SECONDS[0] + Math.random() * (RETUNE_SECONDS[1] - RETUNE_SECONDS[0]);
      tables.fromX = axisTable(from, GRID_WIDTH); tables.fromY = axisTable(from, GRID_HEIGHT);
      tables.toX = axisTable(to, GRID_WIDTH); tables.toY = axisTable(to, GRID_HEIGHT);
    }

    // The joining sign drifts a little, so even between retunes the lines sway and the sand follows.
    const sway = (mode, time) => mode[2] * (0.9 + 0.1 * Math.sin(time * 0.07 + mode[0]));

    function fillAmplitude(frame, aspect) {
      const { fromX, fromY, toX, toY } = tables;
      const swayFrom = sway(from, frame.time), swayTo = sway(to, frame.time);
      const finger = frame.pointer.active, fingerX = frame.pointer.x, fingerY = frame.pointer.y;
      for (let j = 0; j < GRID_HEIGHT; j++) {
        const y = (j + 0.5) / GRID_HEIGHT;
        for (let i = 0; i < GRID_WIDTH; i++) {
          const a = fromX[i * 2] * fromY[j * 2 + 1] + swayFrom * fromX[i * 2 + 1] * fromY[j * 2];
          const b = toX[i * 2] * toY[j * 2 + 1] + swayTo * toX[i * 2 + 1] * toY[j * 2];
          let value = a + (b - a) * blend; // signed, so the still line survives interpolation
          if (finger > 0.02) { // a finger on the plate stills it nearby
            const distance = Math.hypot(((i + 0.5) / GRID_WIDTH - fingerX) * aspect, y - fingerY);
            value *= 1 - finger * Math.min(1, Math.max(0, (FINGER_RADIUS - distance) / (FINGER_RADIUS - 0.03)));
          }
          amplitude[j * GRID_WIDTH + i] = value;
        }
      }
    }

    function shake(frame, aspect) {
      const rate = Math.min(2, (frame.dt || 1 / 30) * 30);
      const loudness = 0.45 + 1.9 * frame.activity; // louder driving: more jitter, faster settling
      const throwY = (STEP * loudness * rate * 2) / 4294967296, throwX = throwY / aspect; // per unit of a signed 32-bit random number
      for (let k = 0; k < GRAIN_COUNT * 2; k += 2) {
        const x = grains[k], y = grains[k + 1];
        const gx = Math.min(GRID_WIDTH - 1.001, Math.max(0, x * GRID_WIDTH - 0.5)), gy = Math.min(GRID_HEIGHT - 1.001, Math.max(0, y * GRID_HEIGHT - 0.5));
        const i = gx | 0, j = gy | 0, fx = gx - i, fy = gy - j, cell = j * GRID_WIDTH + i;
        const top = amplitude[cell] + (amplitude[cell + 1] - amplitude[cell]) * fx;
        const bottom = amplitude[cell + GRID_WIDTH] + (amplitude[cell + GRID_WIDTH + 1] - amplitude[cell + GRID_WIDTH]) * fx;
        const here = Math.abs(top + (bottom - top) * fy) + REST_JITTER;
        dice = (Math.imul(dice, 1664525) + 1013904223) | 0; // a quick generator: two draws per grain, tens of thousands of grains
        const nextX = x + dice * here * throwX;
        dice = (Math.imul(dice, 1664525) + 1013904223) | 0;
        const nextY = y + dice * here * throwY;
        grains[k] = nextX < 0 ? -nextX : nextX > 1 ? 2 - nextX : nextX; // grains bounce off the plate's edge
        grains[k + 1] = nextY < 0 ? -nextY : nextY > 1 ? 2 - nextY : nextY;
      }
    }

    return {
      draw(frame) {
        const aspect = canvas.width / Math.max(1, canvas.height);
        if (retuneAt < 0 || frame.time > retuneAt || frame.pulse > lastPulse + 0.3) retune(frame.time);
        lastPulse = frame.pulse;
        blend = Math.min(1, blend + (frame.dt || 0) * RETUNE_BLEND);
        fillAmplitude(frame, aspect);
        shake(frame, aspect);

        const isLight = 0.2126 * frame.colors.bg[0] + 0.7152 * frame.colors.bg[1] + 0.0722 * frame.colors.bg[2] > 0.5;
        gl.viewport(0, 0, canvas.width, canvas.height);
        gl.disable(gl.BLEND);
        gl.useProgram(plate);
        const at = (name) => gl.getUniformLocation(plate, name);
        gl.uniform2f(at("u_res"), canvas.width, canvas.height);
        gl.uniform1f(at("u_time"), frame.time);
        gl.uniform1f(at("u_act"), frame.activity);
        gl.uniform1f(at("u_blend"), blend);
        gl.uniform1f(at("u_finger"), frame.pointer.active);
        gl.uniform2f(at("u_mouse"), frame.pointer.x, frame.pointer.y);
        gl.uniform3fv(at("u_bg"), frame.colors.bg);
        gl.uniform3fv(at("u_a"), frame.colors.a);
        gl.uniform3fv(at("u_b"), frame.colors.b);
        gl.uniform3f(at("u_from"), from[0], from[1], sway(from, frame.time));
        gl.uniform3f(at("u_to"), to[0], to[1], sway(to, frame.time));
        gl.bindVertexArray(quad);
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);

        // Sand: first each grain's shadow, then the grain. Where grains pile up they cover the metal.
        gl.useProgram(grainProgram);
        gl.bindVertexArray(sand);
        gl.bindBuffer(gl.ARRAY_BUFFER, sandBuffer);
        gl.bufferSubData(gl.ARRAY_BUFFER, 0, grains);
        gl.enable(gl.BLEND);
        gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
        const size = Math.max(1.35, canvas.height / 270);
        const sandColor = isLight ? [0.2, 0.17, 0.13] : [0.84 + 0.04 * frame.colors.a[0], 0.78 + 0.04 * frame.colors.a[1], 0.66 + 0.04 * frame.colors.a[2]];
        gl.uniform1f(gl.getUniformLocation(grainProgram, "u_size"), size * 1.25);
        gl.uniform2f(gl.getUniformLocation(grainProgram, "u_shift"), (size * 1.1) / canvas.width, (-size * 1.4) / canvas.height);
        gl.uniform4f(gl.getUniformLocation(grainProgram, "u_color"), 0, 0, 0, isLight ? 0.15 : 0.34);
        gl.drawArrays(gl.POINTS, 0, GRAIN_COUNT);
        gl.uniform1f(gl.getUniformLocation(grainProgram, "u_size"), size);
        gl.uniform2f(gl.getUniformLocation(grainProgram, "u_shift"), 0, 0);
        gl.uniform4f(gl.getUniformLocation(grainProgram, "u_color"), sandColor[0], sandColor[1], sandColor[2], 0.72);
        gl.drawArrays(gl.POINTS, 0, GRAIN_COUNT);
        gl.disable(gl.BLEND);
      },
      dispose(releaseContext) {
        gl.deleteProgram(plate);
        gl.deleteProgram(grainProgram);
        gl.deleteBuffer(quadBuffer);
        gl.deleteBuffer(sandBuffer);
        gl.deleteVertexArray(quad);
        gl.deleteVertexArray(sand);
        if (releaseContext) gl.getExtension("WEBGL_lose_context")?.loseContext();
      },
    };
  }

  register({
    id: "chladni",
    name: "Chladni",
    note: "Sand finding a plate's still lines",
    family: "living",
    scale: 0.55,
    warmup: 80,
    create,
  });
})();
