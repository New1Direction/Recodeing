"use strict";

// Lenia: soft luminous creatures gliding through dark water, colliding and reforming.
// Technique: Lenia, a continuous cellular automaton. Every cell takes a ring-shaped weighted
// average of its neighbourhood (radius 10 cells) and grows or shrinks by a Gaussian function of
// that average. With these numbers the rule supports a glider. New gliders are born from a small
// seed table (found by running this same rule on random patches until one survived and swam),
// mostly heading with a slow current so they shoal. A wide, fast-diffusing density field starves
// anything that grows dense and static, so the water can neither empty (births) nor fill up.
// State channels: r = life, g = neighbourhood average, b = density, a = the fading wake a
// creature leaves in the water (also lit by a birth).

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  const KERNEL_RADIUS = 10; // cells
  const GROWTH_CENTRE = 0.15; // the neighbourhood average at which a cell grows fastest
  const GROWTH_WIDTH = 0.015;
  const TIME_STEP = 0.1;
  const BIRTH_CELL = 32; // births are decided per block of this many cells
  const BIRTH_EVERY = 120; // simulation steps between rounds of births
  const SEED_SIDE = 20;
  // One glider, 20 x 20 cells, each digit a ninth of full strength.
  const SEED_ROWS = [
    "00000000000000000000", "00000000000000000000", "00000000000000000000", "00000000020000000000", "00000000621100000000",
    "00000007101121100000", "00000230000014310000", "00001200000123330000", "00003000003301430000", "00012000176322221000",
    "00012127997542011000", "00013488678630012000", "00013576589300012300", "00012456794000027000", "00001346840000070000",
    "00001234410000600000", "00000013321123000000", "00000000122200000000", "00000000000000000000", "00000000000000000000",
  ];
  const SEED_HEADING = -0.174; // radians: the way the unrotated seed swims

  const SEED_GLSL = `
    const int SEED[${SEED_SIDE * SEED_SIDE}] = int[${SEED_SIDE * SEED_SIDE}](${SEED_ROWS.join("").split("").join(",")});
    float seedCell(ivec2 i) {
      if (i.x < 0 || i.y < 0 || i.x >= ${SEED_SIDE} || i.y >= ${SEED_SIDE}) return 0.0;
      return float(SEED[i.y * ${SEED_SIDE} + i.x]) / 9.0;
    }
    // The glider centred on the origin, swimming toward 'heading'; d is in cells.
    float glider(vec2 d, float heading) {
      float turn = heading - (${SEED_HEADING});
      float c = cos(turn), s = sin(turn);
      vec2 t = vec2(c * d.x + s * d.y, -s * d.x + c * d.y) + ${SEED_SIDE / 2 - 0.5};
      ivec2 i = ivec2(floor(t));
      vec2 f = fract(t);
      return mix(mix(seedCell(i), seedCell(i + ivec2(1, 0)), f.x), mix(seedCell(i + ivec2(0, 1)), seedCell(i + ivec2(1, 1)), f.x), f.y);
    }
    // A birth for this block of cells in this round, or nothing. x = life, y = 1 where a birth happened.
    vec2 birth(float round, float chance) {
      vec2 block = floor(gl_FragCoord.xy / ${BIRTH_CELL}.0);
      if (hash(block + round * 7.31 + u_seed) > chance) return vec2(0.0);
      vec2 centre = (block + 0.2 + 0.6 * vec2(hash(block * 1.7 + round), hash(block * 2.3 - round))) * ${BIRTH_CELL}.0;
      if (texture(u_prev, centre / u_sres).g > 0.004) return vec2(0.0); // someone already lives here
      float current = u_seed + u_time * 0.01; // the shoal's heading turns over many minutes
      float life = glider(gl_FragCoord.xy - centre, current + 2.2 * (hash(block - round * 3.1) - 0.5));
      return vec2(life, smoothstep(13.0, 4.0, length(gl_FragCoord.xy - centre)));
    }`;

  register({
    id: "lenia",
    name: "Lenia",
    note: "Soft creatures gliding in dark water",
    family: "living",
    scale: 0.5,
    warmup: 45,
    create: kit.feedback({
      size: 176,
      steps: 2,
      init: `${SEED_GLSL}
        void main() { outColor = vec4(birth(0.0, 0.22).x, 0.0, 0.0, 0.0); }`,
      sim: `${SEED_GLSL}
        void main() {
          vec2 uv = gl_FragCoord.xy / u_sres;
          vec4 cell = texture(u_prev, uv);
          float total = 0.0, weight = 0.0;
          for (int y = -${KERNEL_RADIUS}; y <= ${KERNEL_RADIUS}; y++) for (int x = -${KERNEL_RADIUS}; x <= ${KERNEL_RADIUS}; x++) {
            float r = length(vec2(x, y)) / ${KERNEL_RADIUS}.0;
            if (r < 0.1 || r >= 1.0) continue;
            float w = exp(4.0 - 1.0 / (r * (1.0 - r))); // a smooth ring, strongest at half the radius
            total += w * texture(u_prev, uv + vec2(x, y) * u_px).r;
            weight += w;
          }
          float around = total / weight;
          float growth = 2.0 * exp(-(around - ${GROWTH_CENTRE}) * (around - ${GROWTH_CENTRE}) / ${2 * GROWTH_WIDTH * GROWTH_WIDTH}) - 1.0;
          // Density spreads fast and far. One glider barely registers; a static mass starves.
          vec2 far = u_px * 7.0;
          float density = 0.2 * (cell.b + texture(u_prev, uv + vec2(far.x, 0.0)).b + texture(u_prev, uv - vec2(far.x, 0.0)).b
                               + texture(u_prev, uv + vec2(0.0, far.y)).b + texture(u_prev, uv - vec2(0.0, far.y)).b);
          density += (cell.r - density) / 60.0;
          float life = clamp(cell.r + ${TIME_STEP} * (growth - smoothstep(0.06, 0.102, density)), 0.0, 1.0);
          float glow = 0.2 * (cell.a + texture(u_prev, uv + vec2(u_px.x, 0.0)).a + texture(u_prev, uv - vec2(u_px.x, 0.0)).a
                            + texture(u_prev, uv + vec2(0.0, u_px.y)).a + texture(u_prev, uv - vec2(0.0, u_px.y)).a);
          glow = max(glow * 0.9965, life * 0.5); // the wake spreads and fades behind whatever lives
          // Births: a few per round, more while the agent works. The cursor leaves one in its wake.
          if (mod(u_frame, ${BIRTH_EVERY}.0) < 0.5) {
            vec2 born = birth(floor(u_frame / ${BIRTH_EVERY}.0) + 1.0, 0.03 + 0.25 * u_act);
            life = max(life, born.x);
            glow = max(glow, born.y);
          }
          if (mod(u_frame, 50.0) < 0.5 && length(u_mvel) > 0.12 && texture(u_prev, u_mouse).g < 0.004) {
            vec2 d = gl_FragCoord.xy - u_mouse * u_sres;
            life = max(life, glider(d, atan(u_mvel.y, u_mvel.x)));
            glow = max(glow, smoothstep(13.0, 4.0, length(d)));
          }
          outColor = vec4(clamp(life, 0.0, 1.0), around, density, glow);
        }`,
      display: `
        vec4 soft(vec2 uv) { // four taps half a cell apart: hides the grid when the state is magnified
          vec2 h = u_px * 0.7;
          return 0.25 * (texture(u_state, uv + h) + texture(u_state, uv - h) + texture(u_state, uv + vec2(h.x, -h.y)) + texture(u_state, uv + vec2(-h.x, h.y)));
        }
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          vec4 cell = soft(uv);
          float life = cell.r, around = cell.g;
          vec2 e = u_px * 1.2;
          vec4 east = soft(uv + vec2(e.x, 0.0)), west = soft(uv - vec2(e.x, 0.0)), north = soft(uv + vec2(0.0, e.y)), south = soft(uv - vec2(0.0, e.y));
          vec2 slope = vec2(east.g - west.g, north.g - south.g); // of the smooth neighbourhood field: the bell's surface
          float day = step(0.5, dot(u_bg, vec3(0.2126, 0.7152, 0.0722)));
          // Dark water with slow, faint light moving through it.
          float murk = fbm(uv * vec2(u_res.x / u_res.y, 1.0) * 2.4 + vec2(u_time * 0.012, -u_time * 0.008));
          vec3 water = u_bg * mix(0.45 + 0.7 * murk, 0.9 + 0.1 * murk, day) + mix(u_b, u_a, 0.3) * 0.07 * murk * murk * (1.0 - day);
          // Marine snow: sparse motes on two drifting layers give the water depth.
          for (float layer = 1.0; layer < 2.5; layer++) {
            vec2 g = uv * vec2(u_res.x / u_res.y, 1.0) * (9.0 + 8.0 * layer) + vec2(u_time * 0.01 * layer, u_time * 0.016 + layer * 3.7);
            vec2 id = floor(g);
            vec2 at = fract(g) - 0.5 - 0.3 * (vec2(hash(id), hash(id + 9.1)) - 0.5);
            float mote = smoothstep(0.075, 0.0, length(at)) * step(0.72, hash(id + 4.4)) * (0.5 + 0.5 * sin(u_time * 0.4 + hash(id) * 40.0));
            water += mix(u_b, vec3(1.0), 0.3) * mote * mix(0.3 / layer, -0.08, day);
          }
          // The creature. Its smooth neighbourhood field is drawn as a translucent bell with a lit
          // membrane; the life field inside it is the organs, brightest at the dense core.
          float aura = smoothstep(0.0, 0.22, around) + 14.0 * cell.b;
          float bell = smoothstep(0.045, 0.15, around);
          float membrane = bell * (1.0 - smoothstep(0.1, 0.22, around));
          float organs = smoothstep(0.12, 0.6, life);
          float core = smoothstep(0.5, 1.0, life);
          float threads = smoothstep(0.02, 0.3, life) * (1.0 - organs);
          float growing = max(0.0, 2.0 * exp(-(around - ${GROWTH_CENTRE}) * (around - ${GROWTH_CENTRE}) / ${2 * GROWTH_WIDTH * GROWTH_WIDTH}) - 1.0); // where it is building itself
          vec3 normal = normalize(vec3(-slope * 9.0, 0.5));
          float gloss = pow(max(dot(normal, normalize(vec3(-0.4, 0.55, 0.75))), 0.0), 14.0) * bell;
          // Each stretch of water tints whatever swims through it, so no two creatures match.
          float tint = smoothstep(0.3, 0.7, fbm(uv * 3.1 + 5.0 + u_time * 0.004));
          vec3 skin = mix(u_b, u_a, tint), gut = mix(u_a, u_b, tint * 0.6);
          vec3 night = water + u_b * aura * (0.14 + 0.14 * u_pulse) + mix(u_b, u_a, 0.35) * cell.a * (0.35 + cell.a) * 0.8;
          night = mix(night, night * 0.7 + skin * 0.13, bell) + skin * (0.3 * membrane + 0.22 * threads + 0.18 * growing * bell);
          night = mix(night, mix(gut * 0.85, vec3(1.0), 0.6 * core), organs * 0.9) + vec3(0.9, 0.97, 1.0) * gloss * 0.22;
          vec3 ink = mix(water, mix(u_b, u_a, 0.5), 0.15 * min(1.0, aura) + 0.5 * cell.a);
          ink = mix(ink, skin * 0.8, 0.25 * bell + 0.4 * membrane + 0.3 * threads);
          ink = mix(ink, gut * mix(0.75, 0.35, core), organs * 0.92) + gloss * 0.2;
          vec3 col = mix(night, ink, day);
          col *= mix(0.55, 0.85, day) + (1.0 - mix(0.55, 0.85, day)) * smoothstep(1.25, 0.3, length(uv - 0.5) * 1.5);
          outColor = vec4(col, 1.0);
        }`,
    }),
  });
})();
