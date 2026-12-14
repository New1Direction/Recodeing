"use strict";

// Physarum: a slime mould laying down, thickening and rerouting its transport veins.
// Technique: an agent simulation on the GPU. Each agent's position and heading live in a float
// texture. Every frame each agent samples the trail ahead at three angles, turns toward the
// strongest, steps, and is drawn as a point that adds to the trail; the trail is then blurred
// and decayed. A slow second channel remembers old routes, shown sunk in the gel. A few
// wandering food sources and a trickle of respawned agents keep the network rerouting. The
// cursor is food. Needs WebGL2 with float render targets; without them the scene is unsupported.

(() => {
  const { register } = globalThis.RecodeScenes;

  const AGENT_SIDE = 224; // agents = side squared, about fifty thousand
  const TRAIL_LONG_SIDE = 576; // trail texels along the longer canvas side
  const SENSOR_REACH = 9; // trail texels ahead that an agent can smell
  const DEPOSIT = 0.55;
  const DECAY = 0.9;
  const CROWDED = 18; // trail strength at which a vein is full
  const RESPAWN_CHANCE = 0.0007; // per agent per step
  const GL_OPTIONS = { antialias: false, alpha: false, powerPreference: "low-power", preserveDrawingBuffer: false };

  const QUAD_VERTEX = "#version 300 es\nin vec2 a_pos; void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }";
  const HEADER = `#version 300 es
    precision highp float;
    uniform sampler2D u_agents; uniform sampler2D u_trail;
    uniform vec2 u_res; uniform vec2 u_tpx; uniform vec2 u_mouse;
    uniform float u_time; uniform float u_act; uniform float u_pulse; uniform float u_frame; uniform float u_seed; uniform float u_food;
    uniform vec3 u_bg; uniform vec3 u_a; uniform vec3 u_b;
    out vec4 outColor;
    float hash(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }
    float noise(vec2 p) {
      vec2 i = floor(p), f = fract(p); vec2 u = f * f * (3.0 - 2.0 * f);
      return mix(mix(hash(i), hash(i + vec2(1.0, 0.0)), u.x), mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), u.x), u.y);
    }`;

  // Sense at three angles, turn toward the strongest trail, step forward.
  const AGENT_FRAGMENT = `${HEADER}
    float smell(vec2 pos, float angle) { return texture(u_trail, pos + vec2(cos(angle), sin(angle)) * u_tpx * ${SENSOR_REACH}.0).r; }
    void main() {
      vec4 agent = texelFetch(u_agents, ivec2(gl_FragCoord.xy), 0);
      vec2 pos = agent.xy;
      float angle = agent.z;
      float dice = hash(gl_FragCoord.xy + u_frame * 0.371 + u_seed);
      // Busier agent: wider sensors and faster steps, so the network reorganises sooner.
      float spread = (0.42 + 0.5 * u_act) * (0.75 + 0.5 * noise(pos * 3.0 + u_time * 0.015));
      float turn = 0.5 + 0.35 * u_act;
      float ahead = smell(pos, angle), left = smell(pos, angle + spread), right = smell(pos, angle - spread);
      if (ahead < left && ahead < right) angle += (dice - 0.5) * 2.0 * turn;
      else if (left > right && left > ahead) angle += turn;
      else if (right > left && right > ahead) angle -= turn;
      // A vein can only carry so much: in a crowded one, agents peel off and found new routes.
      if (ahead > ${CROWDED}.0) angle += (dice - 0.5) * 2.4;
      // A slow current in the gel bends every route, so nothing runs straight for long.
      angle += (noise(pos * 5.0 + vec2(u_time * 0.02, u_seed)) - 0.5) * 0.22;
      // A pulse shakes the colony: some agents lose their bearings and the veins fray.
      if (u_pulse > 0.5 && hash(gl_FragCoord.yx + u_frame) < 0.1) angle = dice * 6.2832;
      pos = fract(pos + vec2(cos(angle), sin(angle)) * u_tpx * (0.9 + 1.5 * u_act));
      if (hash(gl_FragCoord.xy * 1.7 + u_frame * 0.113) < ${RESPAWN_CHANCE}) {
        pos = vec2(hash(pos * 91.7 + u_frame), hash(pos * 37.3 - u_frame));
        angle = dice * 6.2832;
      }
      outColor = vec4(pos, angle, 1.0);
    }`;

  const DEPOSIT_VERTEX = `#version 300 es
    uniform sampler2D u_agents;
    void main() {
      ivec2 id = ivec2(gl_VertexID % ${AGENT_SIDE}, gl_VertexID / ${AGENT_SIDE});
      gl_Position = vec4(texelFetch(u_agents, id, 0).xy * 2.0 - 1.0, 0.0, 1.0);
      gl_PointSize = 1.0;
    }`;
  const DEPOSIT_FRAGMENT = `#version 300 es
    precision highp float; out vec4 outColor;
    void main() { outColor = vec4(${DEPOSIT}, 0.0, 0.0, 0.0); }`;

  // Blur and decay the trail (r); keep a slow memory of where veins have been (g); add food.
  const DIFFUSE_FRAGMENT = `${HEADER}
    float food(vec2 uv, vec2 at, float radius) {
      vec2 d = (uv - at) * vec2(u_tpx.y / u_tpx.x, 1.0);
      return smoothstep(radius, 0.0, length(d));
    }
    void main() {
      vec2 uv = gl_FragCoord.xy * u_tpx;
      float sum = 0.0;
      for (int y = -1; y <= 1; y++) for (int x = -1; x <= 1; x++) sum += texture(u_trail, uv + vec2(float(x), float(y)) * u_tpx).r;
      float trail = sum / 9.0 * ${DECAY};
      float memory = mix(texture(u_trail, uv).g, trail, 0.007);
      trail += 0.9 * u_food * food(uv, u_mouse, 0.05);
      for (int i = 0; i < 6; i++) { // food sources that wander, so no route is ever final
        float k = float(i) * 1.9 + u_seed;
        vec2 at = 0.5 + 0.44 * vec2(sin(u_time * 0.013 * (1.0 + 0.23 * float(i)) + k * 2.3), cos(u_time * 0.017 * (1.0 - 0.11 * float(i)) + k * 1.3));
        trail += 1.2 * food(uv, at, 0.03);
      }
      outColor = vec4(min(trail, 40.0), memory, 0.0, 1.0);
    }`;

  const DISPLAY_FRAGMENT = `${HEADER}
    float height(vec2 uv) { return 1.0 - exp(-texture(u_trail, uv).r * 0.1); }
    void main() {
      vec2 uv = gl_FragCoord.xy / u_res;
      float h = height(uv);
      float memory = 1.0 - exp(-texture(u_trail, uv).g * 2.2);
      vec2 e = u_tpx * 1.5;
      vec2 slope = vec2(height(uv + vec2(e.x, 0.0)) - height(uv - vec2(e.x, 0.0)), height(uv + vec2(0.0, e.y)) - height(uv - vec2(0.0, e.y)));
      vec3 normal = normalize(vec3(-slope * 2.4, 0.4));
      vec3 light = normalize(vec3(-0.45, 0.6, 0.66));
      float diffuse = max(dot(normal, light), 0.0);
      float gloss = pow(max(dot(normal, normalize(light + vec3(0.0, 0.0, 1.0))), 0.0), 42.0);
      float day = step(0.5, dot(u_bg, vec3(0.2126, 0.7152, 0.0722)));
      // The gel the mould lives on, old routes sunk into it, and the shadow the live veins cast.
      vec3 col = u_bg * mix(0.6, 0.97, day) * (0.94 + 0.12 * noise(uv * u_res * 0.02));
      col = mix(col, mix(u_b, u_a, 0.35) * mix(0.3, 0.7, day), memory * mix(0.55, 0.4, day));
      float body = smoothstep(0.04, 0.3, h);
      col *= 1.0 - 0.5 * (1.0 - body) * smoothstep(0.1, 0.5, height(uv + vec2(0.45, -0.6) * u_tpx * 5.0));
      vec3 flesh = mix(u_a * 0.6, u_a * 0.7 + u_b * 0.35 + 0.04, smoothstep(0.22, 0.75, h));
      // Shuttle streaming: the veins pulse as the mould pumps itself back and forth.
      flesh *= 0.86 + 0.14 * sin(u_time * 1.3 + noise(uv * 7.0) * 14.0);
      col = mix(col, flesh * mix(0.25 + 0.8 * diffuse, 0.5 + 0.55 * diffuse, day), body);
      // Thin edges are translucent and let light through; the wet surface takes a highlight.
      float rim = smoothstep(0.015, 0.08, h) * (1.0 - smoothstep(0.08, 0.3, h));
      col += u_a * rim * (0.16 + 0.25 * u_pulse) * (1.0 - day);
      col += vec3(1.0, 0.98, 0.92) * gloss * body * 0.3;
      col *= 0.55 + 0.45 * smoothstep(1.25, 0.3, length(uv - 0.5) * 1.5);
      outColor = vec4(col, 1.0);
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

  function makeTarget(gl, width, height, format, type, filter, wrap, data) {
    const texture = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, texture);
    gl.texImage2D(gl.TEXTURE_2D, 0, format, width, height, 0, gl.RGBA, type, data);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filter);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, filter);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, wrap);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, wrap);
    const framebuffer = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, framebuffer);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
    return { texture, framebuffer };
  }

  function create(canvas) {
    const gl = canvas.getContext("webgl2", GL_OPTIONS);
    // Agent positions need 32-bit float targets: half floats are too coarse to step by a texel.
    if (!gl || !gl.getExtension("EXT_color_buffer_float")) return null;
    const programs = {
      agents: build(gl, QUAD_VERTEX, AGENT_FRAGMENT),
      deposit: build(gl, DEPOSIT_VERTEX, DEPOSIT_FRAGMENT),
      diffuse: build(gl, QUAD_VERTEX, DIFFUSE_FRAGMENT),
      display: build(gl, QUAD_VERTEX, DISPLAY_FRAGMENT),
    };
    if (Object.values(programs).some((program) => !program)) return null;

    const quad = gl.createVertexArray();
    gl.bindVertexArray(quad);
    const buffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    const points = gl.createVertexArray(); // no attributes: the vertex shader reads the agent texture

    const start = new Float32Array(AGENT_SIDE * AGENT_SIDE * 4);
    for (let i = 0; i < start.length; i += 4) { start[i] = Math.random(); start[i + 1] = Math.random(); start[i + 2] = Math.random() * Math.PI * 2; start[i + 3] = 1; }
    let agents = [0, 1].map(() => makeTarget(gl, AGENT_SIDE, AGENT_SIDE, gl.RGBA32F, gl.FLOAT, gl.NEAREST, gl.CLAMP_TO_EDGE, start));
    let trails = [];
    let trailWidth = 0, trailHeight = 0, frameCount = 0;

    function ensureTrail() {
      const aspect = canvas.width / Math.max(1, canvas.height);
      const width = Math.max(8, Math.round(aspect >= 1 ? TRAIL_LONG_SIDE : TRAIL_LONG_SIDE * aspect));
      const height = Math.max(8, Math.round(aspect >= 1 ? TRAIL_LONG_SIDE / aspect : TRAIL_LONG_SIDE));
      if (trails.length && Math.abs(width - trailWidth) <= 2 && Math.abs(height - trailHeight) <= 2) return;
      freeTargets(trails);
      trailWidth = width; trailHeight = height;
      trails = [0, 1].map(() => makeTarget(gl, width, height, gl.RGBA16F, gl.HALF_FLOAT, gl.LINEAR, gl.REPEAT, null));
      for (const target of trails) { gl.bindFramebuffer(gl.FRAMEBUFFER, target.framebuffer); gl.clearColor(0, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); }
    }

    function freeTargets(targets) {
      for (const target of targets) { gl.deleteTexture(target.texture); gl.deleteFramebuffer(target.framebuffer); }
    }

    const locCache = new Map();
    const loc = (p, n) => { let m = locCache.get(p); if (!m) locCache.set(p, (m = new Map())); if (!m.has(n)) m.set(n, gl.getUniformLocation(p, n)); return m.get(n); };
    function use(program, frame) {
      gl.useProgram(program);
      const at = (name) => loc(program, name);
      gl.activeTexture(gl.TEXTURE0); gl.bindTexture(gl.TEXTURE_2D, agents[0].texture); gl.uniform1i(at("u_agents"), 0);
      gl.activeTexture(gl.TEXTURE1); gl.bindTexture(gl.TEXTURE_2D, trails[0].texture); gl.uniform1i(at("u_trail"), 1);
      gl.uniform2f(at("u_res"), canvas.width, canvas.height); gl.uniform2f(at("u_tpx"), 1 / trailWidth, 1 / trailHeight);
      gl.uniform2f(at("u_mouse"), frame.pointer.x, frame.pointer.y); gl.uniform1f(at("u_food"), frame.pointer.active);
      gl.uniform1f(at("u_time"), frame.time); gl.uniform1f(at("u_act"), frame.activity);
      gl.uniform1f(at("u_pulse"), frame.pulse); gl.uniform1f(at("u_frame"), frameCount % 4096); gl.uniform1f(at("u_seed"), frame.seed);
      gl.uniform3fv(at("u_bg"), frame.colors.bg); gl.uniform3fv(at("u_a"), frame.colors.a); gl.uniform3fv(at("u_b"), frame.colors.b);
    }

    return {
      draw(frame) {
        ensureTrail();
        gl.disable(gl.BLEND);
        gl.bindVertexArray(quad);
        // 1. Move every agent.
        gl.bindFramebuffer(gl.FRAMEBUFFER, agents[1].framebuffer);
        gl.viewport(0, 0, AGENT_SIDE, AGENT_SIDE);
        use(programs.agents, frame);
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
        agents = [agents[1], agents[0]];
        // 2. Each agent leaves a dot on the trail.
        gl.bindFramebuffer(gl.FRAMEBUFFER, trails[0].framebuffer);
        gl.viewport(0, 0, trailWidth, trailHeight);
        gl.useProgram(programs.deposit);
        gl.activeTexture(gl.TEXTURE0); gl.bindTexture(gl.TEXTURE_2D, agents[0].texture);
        gl.activeTexture(gl.TEXTURE1); gl.bindTexture(gl.TEXTURE_2D, null); // the trail is being drawn into
        gl.uniform1i(gl.getUniformLocation(programs.deposit, "u_agents"), 0);
        gl.bindVertexArray(points);
        gl.enable(gl.BLEND);
        gl.blendFunc(gl.ONE, gl.ONE);
        gl.drawArrays(gl.POINTS, 0, AGENT_SIDE * AGENT_SIDE);
        gl.disable(gl.BLEND);
        gl.bindVertexArray(quad);
        // 3. Blur and decay.
        gl.bindFramebuffer(gl.FRAMEBUFFER, trails[1].framebuffer);
        use(programs.diffuse, frame);
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
        trails = [trails[1], trails[0]];
        // 4. Show it.
        gl.bindFramebuffer(gl.FRAMEBUFFER, null);
        gl.viewport(0, 0, canvas.width, canvas.height);
        use(programs.display, frame);
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
        frameCount += 1;
      },
      dispose(releaseContext) {
        freeTargets(agents);
        freeTargets(trails);
        for (const program of Object.values(programs)) gl.deleteProgram(program);
        gl.deleteBuffer(buffer);
        gl.deleteVertexArray(quad);
        gl.deleteVertexArray(points);
        if (releaseContext) gl.getExtension("WEBGL_lose_context")?.loseContext();
      },
    };
  }

  register({
    id: "physarum",
    name: "Physarum",
    note: "Slime mould growing its veins",
    family: "living",
    scale: 0.7,
    warmup: 240,
    create,
  });
})();
