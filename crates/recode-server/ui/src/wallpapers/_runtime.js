"use strict";

// Scene runtime for Recodeing's generative wallpapers.
// Runs single-pass shaders, ping-pong feedback simulations, and Canvas 2D scenes with
// non-spinning frame pacing, unfocused 8 FPS power-save, dirty-checked uniforms, and adaptive resolution.

(() => {
  const registry = new Map();
  const MAX_PIXEL_RATIO = 1.25, MAX_C2D_PIXEL_RATIO = 1.0, DEFAULT_SCALE = 0.6, MIN_QUALITY = 0.38;
  const QUALITY_DOWN = 0.82, QUALITY_UP = 1.06, SLOW_FRAME_FACTOR = 1.45, FAST_FRAME_FACTOR = 1.12;
  const MAX_DRAW_MS = 6.5, FAST_DRAW_MS = 3.0;
  const QUALITY_REVIEW_MS = 900, DEFAULT_FPS = 30, IDLE_UNFOCUSED_FPS = 8;
  const PULSE_DECAY_PER_SECOND = 1.6, POINTER_EASE = 6;
  const clamp = (value, low, high) => Math.min(high, Math.max(low, value));
  const sameVec3 = (a, b) => Boolean(a && b && a[0] === b[0] && a[1] === b[1] && a[2] === b[2]);

  const COMMON_UNIFORMS = `
    uniform vec2 u_res;
    uniform float u_time;
    uniform float u_act;
    uniform float u_pulse;
    uniform vec3 u_bg;
    uniform vec3 u_a;
    uniform vec3 u_b;
    uniform vec2 u_mouse;
    uniform vec2 u_mvel;
    uniform float u_seed;
  `;

  const COMMON_NOISE = `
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

  const VERTEX_1 = "attribute vec2 a_pos; void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }";
  const VERTEX_2 = "#version 300 es\nin vec2 a_pos; void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }";
  const HEADER_1 = `precision highp float;${COMMON_UNIFORMS}${COMMON_NOISE}`;
  const HEADER_2 = `#version 300 es\nprecision highp float;${COMMON_UNIFORMS}${COMMON_NOISE}out vec4 outColor;`;

  const problems = new Map();
  function reportProblem(sceneId, message) {
    problems.set(sceneId, String(message).slice(0, 600));
  }

  function compile(gl, vertexSource, fragmentSource, sceneId) {
    const build = (type, source) => {
      const s = gl.createShader(type);
      gl.shaderSource(s, source);
      gl.compileShader(s);
      if (gl.getShaderParameter(s, gl.COMPILE_STATUS)) return s;
      reportProblem(sceneId, gl.getShaderInfoLog(s) || "shader did not compile");
      return null;
    };
    const vertex = build(gl.VERTEX_SHADER, vertexSource);
    const fragment = build(gl.FRAGMENT_SHADER, fragmentSource);
    if (!vertex || !fragment) return null;
    const program = gl.createProgram();
    gl.attachShader(program, vertex);
    gl.attachShader(program, fragment);
    gl.bindAttribLocation(program, 0, "a_pos");
    gl.linkProgram(program);
    if (gl.getProgramParameter(program, gl.LINK_STATUS)) return program;
    reportProblem(sceneId, gl.getProgramInfoLog(program) || "program did not link");
    return null;
  }

  function fullscreenQuad(gl) {
    const buffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    return buffer;
  }

  function uniformSetter(gl, program) {
    const cache = new Map();
    const at = (name) => {
      if (!cache.has(name)) cache.set(name, gl.getUniformLocation(program, name));
      return cache.get(name);
    };
    let lastW = -1, lastH = -1, lastSeed = NaN, lastBg = null, lastA = null, lastB = null;
    return {
      at,
      frame(frame, width, height) {
        if (width !== lastW || height !== lastH) {
          lastW = width; lastH = height;
          gl.uniform2f(at("u_res"), width, height);
        }
        gl.uniform1f(at("u_time"), frame.time);
        gl.uniform1f(at("u_act"), frame.activity);
        gl.uniform1f(at("u_pulse"), frame.pulse);
        if (!sameVec3(lastBg, frame.colors.bg)) { lastBg = frame.colors.bg.slice(0, 3); gl.uniform3fv(at("u_bg"), lastBg); }
        if (!sameVec3(lastA, frame.colors.a)) { lastA = frame.colors.a.slice(0, 3); gl.uniform3fv(at("u_a"), lastA); }
        if (!sameVec3(lastB, frame.colors.b)) { lastB = frame.colors.b.slice(0, 3); gl.uniform3fv(at("u_b"), lastB); }
        gl.uniform2f(at("u_mouse"), frame.pointer.x, frame.pointer.y);
        gl.uniform2f(at("u_mvel"), frame.pointer.vx, frame.pointer.vy);
        if (frame.seed !== lastSeed) { lastSeed = frame.seed; gl.uniform1f(at("u_seed"), frame.seed); }
      },
    };
  }

  const GL_OPTIONS = { antialias: false, alpha: false, powerPreference: "low-power", preserveDrawingBuffer: false };

  function shader(fragment) {
    return (canvas, scene) => {
      const gl = canvas.getContext("webgl", GL_OPTIONS);
      if (!gl) return null;
      const program = compile(gl, VERTEX_1, HEADER_1 + fragment, scene.id);
      if (!program) return null;
      const buffer = fullscreenQuad(gl);
      const uniforms = uniformSetter(gl, program);
      let vpW = 0, vpH = 0;
      gl.useProgram(program);
      return {
        draw(frame) {
          if (canvas.width !== vpW || canvas.height !== vpH) {
            vpW = canvas.width; vpH = canvas.height;
            gl.viewport(0, 0, vpW, vpH);
          }
          uniforms.frame(frame, canvas.width, canvas.height);
          gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
        },
        dispose(releaseContext) {
          gl.deleteProgram(program);
          gl.deleteBuffer(buffer);
          if (releaseContext) gl.getExtension("WEBGL_lose_context")?.loseContext();
        },
      };
    };
  }

  function feedback(options) {
    return (canvas, scene) => {
      const gl = canvas.getContext("webgl2", GL_OPTIONS);
      if (!gl) return null;
      const floatTargets = Boolean(gl.getExtension("EXT_color_buffer_float") || gl.getExtension("EXT_color_buffer_half_float"));
      const linearFloat = Boolean(gl.getExtension("OES_texture_float_linear") || gl.getExtension("OES_texture_half_float_linear"));
      const stateHeader = `${HEADER_2}uniform sampler2D u_prev; uniform sampler2D u_state; uniform vec2 u_px; uniform vec2 u_sres; uniform float u_dt; uniform float u_frame;`;
      const simProgram = compile(gl, VERTEX_2, stateHeader + options.sim, scene.id);
      const displayProgram = compile(gl, VERTEX_2, stateHeader + options.display, scene.id);
      const initProgram = options.init ? compile(gl, VERTEX_2, stateHeader + options.init, scene.id) : null;
      if (!simProgram || !displayProgram || (options.init && !initProgram)) return null;
      const buffer = fullscreenQuad(gl);
      const simUniforms = uniformSetter(gl, simProgram);
      const displayUniforms = uniformSetter(gl, displayProgram);
      const initUniforms = initProgram ? uniformSetter(gl, initProgram) : null;
      const filter = options.linear === false || (floatTargets && !linearFloat) ? gl.NEAREST : gl.LINEAR;
      let targets = [], stateWidth = 0, stateHeight = 0, frameCount = 0;

      function makeTarget(width, height) {
        const texture = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, texture);
        if (floatTargets) gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA16F, width, height, 0, gl.RGBA, gl.HALF_FLOAT, null);
        else gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, width, height, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filter);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, filter);
        const wrap = options.wrap === "clamp" ? gl.CLAMP_TO_EDGE : gl.REPEAT;
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, wrap);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, wrap);
        const framebuffer = gl.createFramebuffer();
        gl.bindFramebuffer(gl.FRAMEBUFFER, framebuffer);
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
        return { texture, framebuffer };
      }

      function freeTargets() {
        for (const target of targets) {
          gl.deleteTexture(target.texture);
          gl.deleteFramebuffer(target.framebuffer);
        }
        targets = [];
      }

      function ensureState(frame) {
        const longSide = options.size || 384;
        const aspect = canvas.width / Math.max(1, canvas.height);
        const width = Math.max(8, Math.round(aspect >= 1 ? longSide : longSide * aspect));
        const height = Math.max(8, Math.round(aspect >= 1 ? longSide / aspect : longSide));
        if (targets.length && Math.abs(width - stateWidth) <= 2 && Math.abs(height - stateHeight) <= 2) return;
        freeTargets();
        stateWidth = width; stateHeight = height;
        targets = [makeTarget(width, height), makeTarget(width, height)];
        frameCount = 0;
        for (const target of targets) {
          gl.bindFramebuffer(gl.FRAMEBUFFER, target.framebuffer);
          gl.viewport(0, 0, width, height);
          if (initProgram && initUniforms) {
            gl.useProgram(initProgram);
            initUniforms.frame(frame, width, height);
            gl.uniform2f(initUniforms.at("u_sres"), width, height);
            gl.uniform2f(initUniforms.at("u_px"), 1 / width, 1 / height);
            gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
          } else {
            gl.clearColor(0, 0, 0, 0);
            gl.clear(gl.COLOR_BUFFER_BIT);
          }
        }
      }

      function bindState(uniforms, name, texture) {
        gl.activeTexture(gl.TEXTURE0);
        gl.bindTexture(gl.TEXTURE_2D, texture);
        gl.uniform1i(uniforms.at(name), 0);
        gl.uniform2f(uniforms.at("u_px"), 1 / stateWidth, 1 / stateHeight);
        gl.uniform2f(uniforms.at("u_sres"), stateWidth, stateHeight);
      }

      return {
        draw(frame) {
          ensureState(frame);
          const steps = Math.max(1, Math.round(options.steps || 1));
          gl.useProgram(simProgram);
          for (let step = 0; step < steps; step++) {
            const [read, write] = targets;
            gl.bindFramebuffer(gl.FRAMEBUFFER, write.framebuffer);
            gl.viewport(0, 0, stateWidth, stateHeight);
            simUniforms.frame(frame, stateWidth, stateHeight);
            gl.uniform1f(simUniforms.at("u_dt"), frame.dt);
            gl.uniform1f(simUniforms.at("u_frame"), frameCount);
            bindState(simUniforms, "u_prev", read.texture);
            gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
            targets = [write, read];
            frameCount += 1;
          }
          gl.bindFramebuffer(gl.FRAMEBUFFER, null);
          gl.viewport(0, 0, canvas.width, canvas.height);
          gl.useProgram(displayProgram);
          displayUniforms.frame(frame, canvas.width, canvas.height);
          bindState(displayUniforms, "u_state", targets[0].texture);
          gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
        },
        dispose(releaseContext) {
          freeTargets();
          gl.deleteProgram(simProgram);
          gl.deleteProgram(displayProgram);
          if (initProgram) gl.deleteProgram(initProgram);
          gl.deleteBuffer(buffer);
          if (releaseContext) gl.getExtension("WEBGL_lose_context")?.loseContext();
        },
      };
    };
  }

  function canvas2d(setup) {
    const fn = (canvas) => {
      const context = canvas.getContext("2d", { alpha: false });
      if (!context) return null;
      const scene = setup(context);
      return {
        draw: (frame) => scene.draw(frame),
        dispose() { scene.dispose?.(); },
      };
    };
    fn.isCanvas2d = true;
    return fn;
  }

  const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  function play(canvas, id, env) {
    const scene = registry.get(id);
    if (!scene) return null;
    problems.delete(id);
    const surface = scene.create(canvas, scene);
    if (!surface) return null;
    if (scene.pixelated) canvas.style.imageRendering = "pixelated";

    const frameInterval = 1000 / (env.fps || scene.fps || DEFAULT_FPS);
    const idleInterval = 1000 / IDLE_UNFOCUSED_FPS;
    const state = {
      raf: 0, timer: 0, last: 0, clock: 0, activity: 0.12, activityTarget: 0.12, pulse: 0,
      quality: 1, paceTotal: 0, drawTotal: 0, paceFrames: 0, paceSince: 0,
      pointer: { x: 0.5, y: 0.5, vx: 0, vy: 0, tx: 0.5, ty: 0.5, active: 0 },
      seed: Math.random() * 1000, disposed: false, frames: 0, warmed: false,
    };

    let boxLeft = 0, boxTop = 0, boxWidth = 0, boxHeight = 0;
    let sizeDirty = true, rectDirty = true, lastQuality = state.quality, lastPointerMs = 0;
    const markSizeDirty = () => { sizeDirty = true; rectDirty = true; };

    const resizeObs = typeof ResizeObserver !== "undefined"
      ? new ResizeObserver((entries) => {
          const cr = entries[0]?.contentRect;
          if (cr && cr.width > 0 && cr.height > 0) { boxWidth = cr.width; boxHeight = cr.height; }
          sizeDirty = true; rectDirty = true;
        })
      : null;
    resizeObs?.observe(canvas);

    function refreshRect() {
      if (!rectDirty && boxWidth > 0 && boxHeight > 0) return;
      rectDirty = false;
      const box = canvas.getBoundingClientRect();
      boxLeft = box.left; boxTop = box.top;
      boxWidth = box.width || canvas.clientWidth || 2;
      boxHeight = box.height || canvas.clientHeight || 2;
    }

    function fit() {
      if (!sizeDirty && boxWidth > 0 && state.quality === lastQuality) return;
      sizeDirty = false; lastQuality = state.quality;
      refreshRect();
      const cssWidth = Math.max(2, boxWidth), cssHeight = Math.max(2, boxHeight);
      let width, height;
      if (scene.fixedHeight) {
        height = scene.fixedHeight;
        width = Math.max(2, Math.round((height * cssWidth) / cssHeight));
      } else {
        const maxDpr = scene.create?.isCanvas2d ? MAX_C2D_PIXEL_RATIO : MAX_PIXEL_RATIO;
        const ratio = Math.min(window.devicePixelRatio || 1, maxDpr) * (scene.scale || DEFAULT_SCALE) * state.quality;
        width = Math.max(2, Math.round(cssWidth * ratio));
        height = Math.max(2, Math.round(cssHeight * ratio));
      }
      if (canvas.width !== width || canvas.height !== height) { canvas.width = width; canvas.height = height; }
    }

    function targetInterval() {
      if (env.fps) return frameInterval;
      const focused = typeof document.hasFocus === "function" ? document.hasFocus() : true;
      if (!focused && state.activityTarget <= 0.2 && state.pulse <= 0.02 && state.pointer.active <= 0.05) {
        return Math.max(frameInterval, idleInterval);
      }
      return frameInterval;
    }

    function buildFrame(dt, still) {
      const p = state.pointer;
      return {
        time: state.clock, dt, activity: state.activity, pulse: state.pulse, colors: env.colors(),
        pointer: { x: p.x, y: p.y, vx: p.vx, vy: p.vy, active: p.active },
        seed: state.seed, still: Boolean(still), width: canvas.width, height: canvas.height,
      };
    }

    function advance(dt) {
      const target = env.reactive === false ? 0.12 : state.activityTarget;
      state.activity += (target - state.activity) * Math.min(1, dt * 2.2);
      state.pulse = Math.max(0, state.pulse - dt * PULSE_DECAY_PER_SECOND);
      const p = state.pointer, ease = Math.min(1, dt * POINTER_EASE);
      const nextX = p.x + (p.tx - p.x) * ease, nextY = p.y + (p.ty - p.y) * ease;
      p.vx = dt > 0 ? (nextX - p.x) / dt : 0;
      p.vy = dt > 0 ? (nextY - p.y) / dt : 0;
      p.x = nextX; p.y = nextY;
      p.active = Math.max(0, p.active - dt * 0.5);
      state.clock += dt * (0.6 + state.activity * 1.6);
    }

    function drawOnce(dt, still) {
      fit();
      surface.draw(buildFrame(dt, still));
      state.frames += 1;
    }

    function warmUp() {
      if (state.warmed) return;
      state.warmed = true;
      const frames = Math.min(scene.warmup || 0, 24);
      const t0 = typeof performance !== "undefined" ? performance.now() : 0;
      for (let index = 0; index < frames; index++) {
        advance(1 / 30);
        drawOnce(1 / 30, true);
        if (index >= 2 && typeof performance !== "undefined" && performance.now() - t0 > 16) break;
      }
    }

    function reviewQuality(now, delta, drawMs, interval) {
      if (scene.fixedHeight || interval > frameInterval) return;
      state.paceTotal += delta;
      state.drawTotal += drawMs;
      state.paceFrames += 1;
      if (now - state.paceSince < QUALITY_REVIEW_MS) return;
      const frames = Math.max(1, state.paceFrames);
      const average = state.paceTotal / frames, avgDraw = state.drawTotal / frames;
      if (avgDraw > MAX_DRAW_MS || average > frameInterval * SLOW_FRAME_FACTOR) state.quality = Math.max(MIN_QUALITY, state.quality * QUALITY_DOWN);
      else if (avgDraw < FAST_DRAW_MS && average < frameInterval * FAST_FRAME_FACTOR) state.quality = Math.min(1, state.quality * QUALITY_UP);
      state.paceTotal = 0; state.drawTotal = 0; state.paceFrames = 0; state.paceSince = now;
    }

    function cancelPending() {
      if (state.timer) { clearTimeout(state.timer); state.timer = 0; }
      if (state.raf) { cancelAnimationFrame(state.raf); state.raf = 0; }
    }

    function canAnimate() {
      return !state.disposed && !document.hidden && !reducedMotion();
    }

    function tick(now) {
      state.raf = 0;
      if (state.disposed) return;
      const interval = targetInterval();
      const delta = now - state.last;
      if (delta >= interval - 4) {
        state.last = now;
        const dt = Math.min(0.1, delta / 1000);
        advance(dt);
        const t0 = performance.now();
        drawOnce(dt, false);
        reviewQuality(now, delta, performance.now() - t0, interval);
      }
      schedule();
    }

    function schedule() {
      if (state.raf || state.timer || !canAnimate()) return;
      const interval = targetInterval();
      if (interval > frameInterval + 1) {
        const wait = state.last > 0 ? interval - (performance.now() - state.last) : 0;
        if (wait > 12) {
          state.timer = window.setTimeout(() => {
            state.timer = 0;
            if (!state.raf && canAnimate()) state.raf = requestAnimationFrame(tick);
          }, Math.max(8, Math.floor(wait - 4)));
          return;
        }
      }
      state.raf = requestAnimationFrame(tick);
    }

    function wake() {
      if (state.timer) { clearTimeout(state.timer); state.timer = 0; }
      state.paceSince = performance.now();
      state.paceTotal = 0; state.drawTotal = 0; state.paceFrames = 0;
      schedule();
    }

    function sync() {
      if (state.disposed) return;
      warmUp();
      if (canAnimate()) {
        state.last = performance.now();
        state.paceSince = state.last;
        schedule();
      } else {
        cancelPending();
        drawOnce(0, true);
      }
    }

    function onPointer(event) {
      const now = performance.now();
      if (now - lastPointerMs < 16) return;
      lastPointerMs = now;
      refreshRect();
      if (!boxWidth || !boxHeight) return;
      state.pointer.tx = clamp((event.clientX - boxLeft) / boxWidth, 0, 1);
      state.pointer.ty = clamp(1 - (event.clientY - boxTop) / boxHeight, 0, 1);
      state.pointer.active = 1;
    }

    const motionQuery = window.matchMedia("(prefers-reduced-motion: reduce)");
    window.addEventListener("pointermove", onPointer, { passive: true });
    window.addEventListener("resize", markSizeDirty, { passive: true });
    window.addEventListener("focus", wake, { passive: true });
    document.addEventListener("visibilitychange", sync);
    motionQuery.addEventListener("change", sync);
    sync();

    return {
      setActivity(level) {
        const next = clamp(level, 0, 1);
        const rose = next > state.activityTarget + 0.1;
        state.activityTarget = next;
        if (rose) wake();
      },
      pulse(strength) { state.pulse = clamp(strength, 0, 1); wake(); },
      refresh() { if (!state.raf && !state.timer) drawOnce(0, true); else wake(); },
      sync,
      drawNow(dt) { if (dt) advance(dt); drawOnce(dt || 0, !dt); },
      stats: () => ({ frames: state.frames, quality: state.quality, width: canvas.width, height: canvas.height }),
      dispose() {
        state.disposed = true;
        cancelPending();
        resizeObs?.disconnect();
        window.removeEventListener("pointermove", onPointer);
        window.removeEventListener("resize", markSizeDirty);
        window.removeEventListener("focus", wake);
        document.removeEventListener("visibilitychange", sync);
        motionQuery.removeEventListener("change", sync);
        surface.dispose(true);
      },
    };
  }

  function thumbnail(id, colors, width, height) {
    const scene = registry.get(id);
    if (!scene) return null;
    const canvas = document.createElement("canvas");
    canvas.width = scene.fixedHeight ? Math.round((scene.fixedHeight * width) / height) : width;
    canvas.height = scene.fixedHeight || height;
    const surface = scene.create(canvas, scene);
    if (!surface) return null;
    const frame = (time) => ({
      time, dt: 1 / 30, activity: 0.5, pulse: 0.15, colors,
      pointer: { x: 0.5, y: 0.5, vx: 0, vy: 0, active: 0 },
      seed: 7.31, still: true, width: canvas.width, height: canvas.height,
    });
    const warm = scene.warmup || 0;
    for (let index = 0; index < warm; index++) surface.draw(frame(12 + index / 30));
    surface.draw(frame(12 + warm / 30));
    let url = null;
    try { url = canvas.toDataURL("image/jpeg", 0.82); } catch { url = null; }
    surface.dispose(true);
    return url;
  }

  globalThis.RecodeScenes = {
    register(scene) { registry.set(scene.id, scene); },
    list: () => [...registry.values()].map(({ id, name, note, family }) => ({ id, name, note, family })),
    has: (id) => registry.has(id),
    problem: (id) => problems.get(id) || null,
    play, thumbnail,
    kit: { shader, feedback, canvas2d },
  };
})();
