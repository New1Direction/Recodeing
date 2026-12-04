"use strict";

// Scene runtime for Recodeing's generative wallpapers.
//
// A scene is a small real-time artwork: { id, name, note, family, create }. This file gives
// scenes three ways to draw (a single fragment shader, a feedback simulation, or Canvas 2D)
// and one player that runs any of them the same way: sized to its box, capped in frame rate,
// lowered in resolution when the machine falls behind, paused when hidden, and still under
// "reduce motion". The dashboard and the development gallery both use this player, so what
// is tuned in the gallery is what ships.
//
// Limits: a scene that needs WebGL2 or float textures reports "unsupported" on a browser
// without them instead of drawing something else. Frame cost is inferred from frame pacing,
// not read from the GPU, so quality adapts a second or two after load changes.

(() => {
  const registry = new Map();

  const MAX_PIXEL_RATIO = 1.5;
  const DEFAULT_SCALE = 0.6;
  const MIN_QUALITY = 0.45;
  const QUALITY_DOWN = 0.85;
  const QUALITY_UP = 1.08;
  const SLOW_FRAME_FACTOR = 1.45;
  const FAST_FRAME_FACTOR = 1.12;
  const QUALITY_REVIEW_MS = 1500;
  const DEFAULT_FPS = 30;
  const PULSE_DECAY_PER_SECOND = 1.6;
  const POINTER_EASE = 6;

  const clamp = (value, low, high) => Math.min(high, Math.max(low, value));

  // ---- shared GLSL -------------------------------------------------------------------------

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

  function compile(gl, vertexSource, fragmentSource, sceneId) {
    const build = (type, source) => {
      const shader = gl.createShader(type);
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      if (gl.getShaderParameter(shader, gl.COMPILE_STATUS)) return shader;
      reportProblem(sceneId, gl.getShaderInfoLog(shader) || "shader did not compile");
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

  // Shader errors are kept for the gallery to show; nothing is written to the console.
  const problems = new Map();
  function reportProblem(sceneId, message) {
    problems.set(sceneId, String(message).slice(0, 600));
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
    return {
      at,
      /** Set every standard uniform a program declares from one frame. */
      frame(frame, width, height) {
        gl.uniform2f(at("u_res"), width, height);
        gl.uniform1f(at("u_time"), frame.time);
        gl.uniform1f(at("u_act"), frame.activity);
        gl.uniform1f(at("u_pulse"), frame.pulse);
        gl.uniform3fv(at("u_bg"), frame.colors.bg);
        gl.uniform3fv(at("u_a"), frame.colors.a);
        gl.uniform3fv(at("u_b"), frame.colors.b);
        gl.uniform2f(at("u_mouse"), frame.pointer.x, frame.pointer.y);
        gl.uniform2f(at("u_mvel"), frame.pointer.vx, frame.pointer.vy);
        gl.uniform1f(at("u_seed"), frame.seed);
      },
    };
  }

  const GL_OPTIONS = { antialias: false, alpha: false, powerPreference: "low-power", preserveDrawingBuffer: false };

  // ---- kit: three ways for a scene to draw -------------------------------------------------

  /** One fragment shader over the whole canvas. `fragment` must define `void main()`. */
  function shader(fragment) {
    return (canvas, scene) => {
      const gl = canvas.getContext("webgl", GL_OPTIONS);
      if (!gl) return null;
      const program = compile(gl, VERTEX_1, HEADER_1 + fragment, scene.id);
      if (!program) return null;
      const buffer = fullscreenQuad(gl);
      const uniforms = uniformSetter(gl, program);
      return {
        draw(frame) {
          gl.viewport(0, 0, canvas.width, canvas.height);
          gl.useProgram(program);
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

  /**
   * A simulation that reads its own previous state, plus a shader that shows it.
   *
   * options:
   *   sim      fragment body; reads `u_prev` (previous state), writes `outColor`
   *   display  fragment body; reads `u_state`, writes `outColor`
   *   init     optional fragment body that writes the first state (default: all zero)
   *   size     state size in texels along the longer side (default 384)
   *   steps    simulation steps per drawn frame (default 1)
   *   linear   sample state with linear filtering (default true)
   *
   * Both `sim` and `display` also get `u_px` (one state texel in uv) and `u_sres` (state size).
   * Needs WebGL2. State is 16-bit float where the browser allows it, 8-bit otherwise.
   */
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
      const filter = options.linear === false || (floatTargets && !linearFloat) ? gl.NEAREST : gl.LINEAR;
      let targets = [];
      let stateWidth = 0;
      let stateHeight = 0;
      let frameCount = 0;

      function makeTarget(width, height) {
        const texture = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, texture);
        if (floatTargets) {
          gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA16F, width, height, 0, gl.RGBA, gl.HALF_FLOAT, null);
        } else {
          gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, width, height, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
        }
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filter);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, filter);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, options.wrap === "clamp" ? gl.CLAMP_TO_EDGE : gl.REPEAT);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, options.wrap === "clamp" ? gl.CLAMP_TO_EDGE : gl.REPEAT);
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

      // The state keeps the canvas aspect so a simulation never looks stretched.
      function ensureState(frame) {
        const longSide = options.size || 384;
        const aspect = canvas.width / Math.max(1, canvas.height);
        const width = Math.max(8, Math.round(aspect >= 1 ? longSide : longSide * aspect));
        const height = Math.max(8, Math.round(aspect >= 1 ? longSide / aspect : longSide));
        if (targets.length && Math.abs(width - stateWidth) <= 2 && Math.abs(height - stateHeight) <= 2) return;
        freeTargets();
        stateWidth = width;
        stateHeight = height;
        targets = [makeTarget(width, height), makeTarget(width, height)];
        frameCount = 0;
        for (const target of targets) {
          gl.bindFramebuffer(gl.FRAMEBUFFER, target.framebuffer);
          gl.viewport(0, 0, width, height);
          if (initProgram) {
            gl.useProgram(initProgram);
            const init = uniformSetter(gl, initProgram);
            init.frame(frame, width, height);
            gl.uniform2f(init.at("u_sres"), width, height);
            gl.uniform2f(init.at("u_px"), 1 / width, 1 / height);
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
          const steps = Math.max(1, Math.round((options.steps || 1) * (frame.still ? 1 : 1)));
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

  /**
   * Canvas 2D. `setup(ctx)` returns `{ draw(frame), dispose?() }`. The canvas is resized by
   * the player before each frame; read `ctx.canvas.width/height` every frame.
   */
  function canvas2d(setup) {
    return (canvas) => {
      const context = canvas.getContext("2d", { alpha: false });
      if (!context) return null;
      const scene = setup(context);
      return {
        draw: (frame) => scene.draw(frame),
        dispose() {
          scene.dispose?.();
        },
      };
    };
  }

  // ---- player ------------------------------------------------------------------------------

  const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  /**
   * Run scene `id` on `canvas`. `env` supplies `colors()` and may set `reactive`.
   * Returns null when the scene is unknown or cannot run in this browser.
   */
  function play(canvas, id, env) {
    const scene = registry.get(id);
    if (!scene) return null;
    problems.delete(id);
    const surface = scene.create(canvas, scene);
    if (!surface) return null;
    if (scene.pixelated) canvas.style.imageRendering = "pixelated";

    // `env.fps` lets the gallery run a scene uncapped to see how much headroom it has.
    const frameInterval = 1000 / (env.fps || scene.fps || DEFAULT_FPS);
    const state = {
      raf: 0,
      last: 0,
      clock: 0,
      activity: 0.12,
      activityTarget: 0.12,
      pulse: 0,
      quality: 1,
      paceTotal: 0,
      paceFrames: 0,
      paceSince: 0,
      pointer: { x: 0.5, y: 0.5, vx: 0, vy: 0, tx: 0.5, ty: 0.5, active: 0 },
      seed: Math.random() * 1000,
      disposed: false,
      frames: 0,
      warmed: false,
    };

    function fit() {
      const box = canvas.getBoundingClientRect();
      const cssWidth = Math.max(2, box.width || canvas.clientWidth || 2);
      const cssHeight = Math.max(2, box.height || canvas.clientHeight || 2);
      let width;
      let height;
      if (scene.fixedHeight) {
        // Pixel-art scenes draw on a fixed grid and are scaled up crisply.
        height = scene.fixedHeight;
        width = Math.max(2, Math.round((height * cssWidth) / cssHeight));
      } else {
        const ratio = Math.min(window.devicePixelRatio || 1, MAX_PIXEL_RATIO) * (scene.scale || DEFAULT_SCALE) * state.quality;
        width = Math.max(2, Math.round(cssWidth * ratio));
        height = Math.max(2, Math.round(cssHeight * ratio));
      }
      if (canvas.width !== width || canvas.height !== height) {
        canvas.width = width;
        canvas.height = height;
      }
    }

    function buildFrame(dt, still) {
      const pointer = state.pointer;
      return {
        time: state.clock,
        dt,
        activity: state.activity,
        pulse: state.pulse,
        colors: env.colors(),
        pointer: { x: pointer.x, y: pointer.y, vx: pointer.vx, vy: pointer.vy, active: pointer.active },
        seed: state.seed,
        still: Boolean(still),
        width: canvas.width,
        height: canvas.height,
      };
    }

    function advance(dt) {
      const target = env.reactive === false ? 0.12 : state.activityTarget;
      state.activity += (target - state.activity) * Math.min(1, dt * 2.2);
      state.pulse = Math.max(0, state.pulse - dt * PULSE_DECAY_PER_SECOND);
      const pointer = state.pointer;
      const ease = Math.min(1, dt * POINTER_EASE);
      const nextX = pointer.x + (pointer.tx - pointer.x) * ease;
      const nextY = pointer.y + (pointer.ty - pointer.y) * ease;
      pointer.vx = dt > 0 ? (nextX - pointer.x) / dt : 0;
      pointer.vy = dt > 0 ? (nextY - pointer.y) / dt : 0;
      pointer.x = nextX;
      pointer.y = nextY;
      pointer.active = Math.max(0, pointer.active - dt * 0.5);
      // The clock itself speeds up with activity, so motion never jumps when activity changes.
      state.clock += dt * (0.6 + state.activity * 1.6);
    }

    function drawOnce(dt, still) {
      fit();
      surface.draw(buildFrame(dt, still));
      state.frames += 1;
    }

    /** Simulations need some history before they look like anything. */
    function warmUp() {
      if (state.warmed) return;
      state.warmed = true;
      const frames = scene.warmup || 0;
      for (let index = 0; index < frames; index++) {
        advance(1 / 30);
        drawOnce(1 / 30, true);
      }
    }

    function reviewQuality(now, delta) {
      if (scene.fixedHeight) return;
      state.paceTotal += delta;
      state.paceFrames += 1;
      if (now - state.paceSince < QUALITY_REVIEW_MS) return;
      const average = state.paceTotal / Math.max(1, state.paceFrames);
      if (average > frameInterval * SLOW_FRAME_FACTOR) {
        state.quality = Math.max(MIN_QUALITY, state.quality * QUALITY_DOWN);
      } else if (average < frameInterval * FAST_FRAME_FACTOR) {
        state.quality = Math.min(1, state.quality * QUALITY_UP);
      }
      state.paceTotal = 0;
      state.paceFrames = 0;
      state.paceSince = now;
    }

    function tick(now) {
      state.raf = 0;
      if (state.disposed) return;
      const delta = now - state.last;
      if (delta >= frameInterval - 1) {
        state.last = now;
        const dt = Math.min(0.1, delta / 1000);
        advance(dt);
        drawOnce(dt, false);
        reviewQuality(now, delta);
      }
      schedule();
    }

    function canAnimate() {
      return !state.disposed && !document.hidden && !reducedMotion();
    }

    function schedule() {
      if (!state.raf && canAnimate()) state.raf = requestAnimationFrame(tick);
    }

    function sync() {
      if (state.disposed) return;
      warmUp();
      if (canAnimate()) {
        state.last = performance.now();
        state.paceSince = state.last;
        schedule();
      } else {
        if (state.raf) cancelAnimationFrame(state.raf);
        state.raf = 0;
        drawOnce(0, true); // one still frame while hidden or under reduced motion
      }
    }

    function onPointer(event) {
      const box = canvas.getBoundingClientRect();
      if (!box.width || !box.height) return;
      state.pointer.tx = clamp((event.clientX - box.left) / box.width, 0, 1);
      state.pointer.ty = clamp(1 - (event.clientY - box.top) / box.height, 0, 1);
      state.pointer.active = 1;
    }

    const motionQuery = window.matchMedia("(prefers-reduced-motion: reduce)");
    window.addEventListener("pointermove", onPointer, { passive: true });
    document.addEventListener("visibilitychange", sync);
    motionQuery.addEventListener("change", sync);
    sync();

    return {
      setActivity(level) {
        state.activityTarget = clamp(level, 0, 1);
      },
      pulse(strength) {
        state.pulse = clamp(strength, 0, 1);
      },
      /** Redraw now, for example after the theme colours changed while still. */
      refresh() {
        if (!state.raf) drawOnce(0, true);
      },
      sync,
      /** Draw one frame immediately, whatever the animation state. For measurement. */
      drawNow(dt) {
        if (dt) advance(dt);
        drawOnce(dt || 0, !dt);
      },
      stats: () => ({ frames: state.frames, quality: state.quality, width: canvas.width, height: canvas.height }),
      dispose() {
        state.disposed = true;
        if (state.raf) cancelAnimationFrame(state.raf);
        window.removeEventListener("pointermove", onPointer);
        document.removeEventListener("visibilitychange", sync);
        motionQuery.removeEventListener("change", sync);
        surface.dispose(true);
      },
    };
  }

  /**
   * Returns a function that waits for a canvas's queued drawing by reading one pixel back. GPU
   * drawing is queued, not done, when draw() returns; without this the whole warm-up lands on
   * the final toDataURL in one long stall instead of in the slices that queued it.
   */
  function readBack(canvas) {
    const gl = canvas.getContext("webgl2") || canvas.getContext("webgl");
    if (gl) {
      const pixel = new Uint8Array(4);
      return () => gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
    }
    const context = canvas.getContext("2d");
    return context ? () => context.getImageData(0, 0, 1, 1) : () => {};
  }

  /**
   * A still image of a scene, made a little at a time so no single piece of work holds the page
   * for longer than part of a frame. Simulated scenes need up to a few hundred warm-up draws,
   * which together cost over 100 ms. `step(budgetMs)` draws until the budget is spent and returns
   * true once `url` holds the data URL (or null when the scene cannot draw here).
   */
  function thumbnailJob(id, colors, width, height) {
    const scene = registry.get(id);
    const job = { url: null, step: () => true, cancel() {} };
    if (!scene) return job;
    const canvas = document.createElement("canvas");
    canvas.width = scene.fixedHeight ? Math.round((scene.fixedHeight * width) / height) : width;
    canvas.height = scene.fixedHeight || height;
    const surface = scene.create(canvas, scene);
    if (!surface) return job;
    const frame = (time) => ({
      time,
      dt: 1 / 30,
      activity: 0.5,
      pulse: 0.15,
      colors,
      pointer: { x: 0.5, y: 0.5, vx: 0, vy: 0, active: 0 },
      seed: 7.31,
      still: true,
      width: canvas.width,
      height: canvas.height,
    });
    const warm = scene.warmup || 0;
    let drawn = 0;
    let done = false;
    let settle = null; // made after the first draw, once the scene has its context
    const draw = (time) => {
      surface.draw(frame(time));
      settle = settle || readBack(canvas);
      settle();
    };
    const finish = () => {
      done = true;
      surface.dispose(true);
    };
    job.step = (budgetMs) => {
      if (done) return true;
      const start = performance.now();
      while (drawn <= warm) {
        // The warm-up draws, then the frame the still shows.
        draw(12 + drawn / 30);
        drawn += 1;
        if (performance.now() - start >= budgetMs) return false;
      }
      try {
        job.url = canvas.toDataURL("image/jpeg", 0.82);
      } catch {
        job.url = null;
      }
      finish();
      return true;
    };
    job.cancel = () => {
      if (!done) finish();
    };
    return job;
  }

  /** One still image of a scene as a data URL, or null, made in one go. */
  function thumbnail(id, colors, width, height) {
    const job = thumbnailJob(id, colors, width, height);
    job.step(Infinity);
    return job.url;
  }

  globalThis.RecodeScenes = {
    /** Add a scene. Later registrations with the same id replace earlier ones. */
    register(scene) {
      registry.set(scene.id, scene);
    },
    list: () => [...registry.values()].map(({ id, name, note, family }) => ({ id, name, note, family })),
    has: (id) => registry.has(id),
    problem: (id) => problems.get(id) || null,
    play,
    thumbnail,
    thumbnailJob,
    kit: { shader, feedback, canvas2d },
  };
})();
