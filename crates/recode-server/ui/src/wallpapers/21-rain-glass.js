"use strict";

// Rain on glass: a window at night, the city behind it out of focus.
// Technique: the city is a field of defocused lights (discs with a bright rim, as a lens draws
// them). The glass keeps a memory in a feedback texture: how clear of mist each point is.
// Running drops and the cursor wipe it clear; it fogs over again slowly. Drops are small lenses:
// inside one, the city is looked up mirrored through the drop's centre, so each drop holds the
// lights upside-down and sharp. Beads that sit on the glass grow back as the mist returns, so a
// runner eats the beads in its path and leaves a clean trail that slowly breaks up.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  // Shared by the simulation (what a drop wipes) and the picture (what a drop looks like).
  const RUNNERS = `
    const float RUN_RADIUS = 0.017;
    const vec2 SECOND_SHIFT = vec2(3.3, 0.0);   // the second set of runners sits between the first
    // One running drop per column and period. Returns its centre (xy) and radius (z, 0 if none).
    vec3 runner(vec2 p, float columns, float t, float rain) {
      float column = floor(p.x * columns);
      float h = hash(vec2(column, columns));
      float cycle = t * (0.035 + 0.05 * h) + h * 37.0;
      float period = floor(cycle), f = fract(cycle);
      float alive = step(hash(vec2(column + period * 7.3, 1.7)), rain);
      // Stick and slip: the drop hesitates, then lets go.
      float fall = f + 0.02 * sin(f * 31.0 + h * 6.0) + 0.012 * sin(f * 73.0 + h * 11.0);
      float y = 1.12 - 1.26 * fall;
      float lane = (hash(vec2(column, period)) - 0.5) * 0.3;
      float x = (column + 0.5 + lane + 0.1 * sin(y * 11.0 + h * 20.0 + period) + 0.04 * sin(y * 37.0 + period * 3.0)) / columns;
      return vec3(x, y, alive * RUN_RADIUS * (0.65 + 0.6 * hash(vec2(period, column))));
    }
  `;

  register({
    id: "rain-glass",
    name: "Rain on glass",
    note: "City lights through a wet window",
    family: "optics",
    scale: 0.65,
    warmup: 120,
    create: kit.feedback({
      size: 384,
      wrap: "clamp",
      sim: `${RUNNERS}
        const float REFOG_PER_SECOND = 0.035;
        const float WIPE_WIDTH = 0.034;
        float wiped(vec2 p, vec3 drop) {
          vec2 d = p - drop.xy;
          return drop.z > 0.0 ? smoothstep(drop.z, drop.z * 0.55, length(d)) : 0.0;
        }
        void main() {
          vec2 uv = gl_FragCoord.xy / u_sres;
          float aspect = u_sres.x / u_sres.y;
          vec2 p = vec2(uv.x * aspect, uv.y);
          float clear = max(0.0, texture(u_prev, uv).r - REFOG_PER_SECOND * u_dt * (0.6 + u_act));
          float rain = 0.3 + 0.7 * u_act;
          clear = max(clear, wiped(p, runner(p, 5.0, u_time, rain)));
          clear = max(clear, wiped(p + SECOND_SHIFT, runner(p + SECOND_SHIFT, 8.0, u_time * 1.3, rain)) * 0.9);
          // The cursor is a fingertip: it wipes a streak from where it was to where it is.
          vec2 m = vec2(u_mouse.x * aspect, u_mouse.y);
          vec2 back = vec2(u_mvel.x * aspect, u_mvel.y) * 0.05;
          float along = clamp(dot(p - m, -back) / max(dot(back, back), 1e-6), 0.0, 1.0);
          float finger = smoothstep(WIPE_WIDTH, WIPE_WIDTH * 0.6, length(p - m + back * along));
          clear = max(clear, finger * step(0.03, length(u_mvel)) * 0.95);
          outColor = vec4(clear, 0.0, 0.0, 1.0);
        }`,
      display: `${RUNNERS}
        const float LENS = 9.0;           // how much of the city a drop gathers into itself
        const float BEAD_CELLS = 30.0;
        const float WIPED_FOCUS = 0.38;   // clear glass shows the city crisper, but it is still far away    // resting beads per unit height
        float lum(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }
        vec2 hash2(vec2 p) { return vec2(hash(p), hash(p + 41.3)); }
        // The city: defocused lights. focus 0 = through mist (wide and soft), 1 = clear glass.
        vec3 city(vec2 p, float focus) {
          vec3 sum = vec3(0.0);
          for (int layer = 0; layer < 2; layer++) {
            float fl = float(layer);
            float cells = 2.3 + 2.4 * fl;
            vec2 g = p * cells + fl * 17.3 + u_seed;
            g.x += u_time * 0.012 * (fl - 0.4);   // slow traffic
            vec2 id = floor(g), f = fract(g);
            for (int j = -1; j <= 1; j++) for (int i = -1; i <= 1; i++) {
              vec2 cell = id + vec2(float(i), float(j));
              vec2 rnd = hash2(cell);
              // Lights crowd along the street and thin out above it.
              float height = (cell.y + 0.5 - fl * 17.3 - u_seed) / cells;
              float crowd = 0.3 + 0.65 * exp(-pow((height - 0.36) / 0.2, 2.0));
              if (hash(cell + 9.1) > crowd) continue;
              float radius = (0.2 + 0.26 * rnd.y) * (1.0 - 0.3 * fl) * mix(1.25, 1.0, focus);
              float d = length(vec2(float(i), float(j)) + 0.25 + 0.5 * hash2(cell + 3.3) - f) / radius;
              float soft = mix(0.6, 0.14, focus);
              float disc = smoothstep(1.0 + soft * 0.5, 1.0 - soft, d);
              disc *= 1.0 + 0.55 * focus * smoothstep(0.62, 0.98, d);   // the rim a lens draws
              float pick = hash(cell + 5.5);
              vec3 tone = pick < 0.34 ? vec3(1.0, 0.62, 0.24) : pick < 0.5 ? vec3(1.0, 0.2, 0.13)
                        : pick < 0.68 ? u_a : pick < 0.84 ? u_b : vec3(0.78, 0.88, 1.0);
              float flicker = 0.85 + 0.15 * sin(u_time * (0.3 + rnd.x) + rnd.y * 40.0);
              sum += tone * disc * (0.3 + 0.5 * rnd.x) * flicker * mix(0.8, 1.0, focus);
            }
          }
          return sum;
        }
        // Adds one lens to the running result: lookup position, sharpness, shading.
        void lens(vec2 p, vec2 centre, float radius, inout vec2 look, inout float sharp, inout float rim, inout float glint) {
          if (radius <= 0.0) return;
          vec2 d = p - centre;
          d.y *= d.y > 0.0 ? 0.72 : 1.0;   // a hanging drop is longer above than below
          float r = length(d) / radius;
          float inside = smoothstep(1.0, 0.86, r);
          look = mix(look, centre - d * LENS, inside);
          sharp = max(sharp, inside);
          rim = max(rim, inside * smoothstep(0.45, 1.0, r));
          glint = max(glint, inside * smoothstep(0.34, 0.0, length(d / radius - vec2(-0.38, 0.42))));
        }
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          float aspect = u_res.x / u_res.y;
          vec2 p = vec2(uv.x * aspect, uv.y);
          float rain = 0.3 + 0.7 * u_act;
          float clear = texture(u_state, uv).r;
          clear += (noise(p * 70.0) - 0.5) * 0.22 * smoothstep(0.0, 0.3, clear) * smoothstep(1.0, 0.5, clear);

          vec2 look = p;
          float wiped = smoothstep(0.3, 0.62, clear);
          float sharp = WIPED_FOCUS * wiped, rim = 0.0, glint = 0.0;
          // Beads resting on the glass. They are gone where the glass was just wiped and
          // swell again as the mist comes back.
          for (int layer = 0; layer < 2; layer++) {
            float fl = float(layer);
            vec2 g = p * BEAD_CELLS * (1.0 + 1.1 * fl) + fl * 9.7;
            vec2 id = floor(g);
            vec2 rnd = hash2(id + u_seed);
            float grown = smoothstep(0.75, 0.2, clear) * (0.5 + 0.5 * sin(u_time * 0.05 * (0.5 + rnd.x) + rnd.y * 30.0));
            float present = step(rnd.x, 0.3 + 0.5 * u_act - 0.1 * fl);
            vec2 centre = (id + 0.3 + 0.4 * hash2(id + 2.9)) / (BEAD_CELLS * (1.0 + 1.1 * fl));
            centre -= vec2(fl * 9.7) / (BEAD_CELLS * (1.0 + 1.1 * fl));
            lens(p, centre, present * grown * (0.004 + 0.011 * rnd.y * rnd.y) * (1.0 - 0.4 * fl), look, sharp, rim, glint);
          }
          vec3 a = runner(p, 5.0, u_time, rain);
          vec3 b = runner(p + SECOND_SHIFT, 8.0, u_time * 1.3, rain);
          lens(p, a.xy, a.z, look, sharp, rim, glint);
          lens(p, b.xy - SECOND_SHIFT, b.z * 0.8, look, sharp, rim, glint);

          float day = smoothstep(0.35, 0.65, lum(u_bg));
          // Night sky over the city glow, seen through whatever is on the glass at this point.
          float skyline = exp(-pow((look.y - 0.3) / 0.3, 2.0));
          vec3 ground = mix(u_bg * 0.75 + 0.012 + vec3(0.05, 0.028, 0.012) * skyline, u_bg * (0.86 + 0.1 * look.y), day);
          vec3 lights = city(look, sharp);
          vec3 col = mix(ground + lights * 0.85, ground * (1.0 - 0.7 * (max(lights.r, max(lights.g, lights.b)) - 0.75 * lights)), day);
          // Mist is a veil of droplets too small to see singly: it lifts the blacks and has grain.
          float veil = (1.0 - max(wiped, sharp)) * (0.75 + 0.5 * hash(gl_FragCoord.xy));
          col = mix(col, mix(u_bg * 1.7 + 0.055 + lights * 0.3, u_bg * 1.03, day), 0.5 * veil);
          col *= 1.0 - 0.72 * rim;
          col += mix(vec3(0.85, 0.93, 1.0) * 0.5, vec3(0.5), day) * glint;
          col *= 0.62 + 0.38 * smoothstep(1.3, 0.3, length(uv - 0.5) * 1.5);
          outColor = vec4(col, 1.0);
        }`,
    }),
  });
})();
