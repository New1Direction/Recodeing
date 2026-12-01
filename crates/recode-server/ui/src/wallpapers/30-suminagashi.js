"use strict";

// Suminagashi: ink floated on water in concentric rings, drawn out by slow currents, on paper.
// Technique: every ink drop pushes all earlier ink outward and keeps its area, so the picture
// is computed backwards: a pixel is carried back through the current (the curl of a noise
// potential, so the flow is incompressible) and then through each drop in turn, newest first.
// A point inside a drop takes that drop's ring; a point outside is pulled back to where it was
// before the drop landed. Rings hold equal areas of ink, so they thin outward into fine bands.
// A tiny state texture holds the drops made by pulses and a smoothed "breath" from the cursor.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  const SHARED = `
    const int DROPS = 6;             // pulse drops kept alive at once
    const float DROP_LIFE = 150.0;   // seconds before a pulse drop has thinned away
    const ivec2 META = ivec2(7, 0);  // x: last pulse value, y: next drop slot
    const ivec2 BREATH = ivec2(6, 0); // xy: smoothed cursor velocity, z: how recently it moved
  `;

  register({
    id: "suminagashi",
    name: "Suminagashi",
    note: "Ink rings drawn across water",
    family: "craft",
    scale: 0.75,
    create: kit.feedback({
      size: 8,
      linear: false,
      init: `${SHARED}
        void main() {
          ivec2 cell = ivec2(gl_FragCoord.xy);
          vec4 v = vec4(0.0);
          // One drop is already on the water so a first frame shows the whole idea.
          if (cell == ivec2(0, 0)) v = vec4(0.22 + 0.5 * hash(vec2(u_seed, 1.0)), 0.3 + 0.4 * hash(vec2(u_seed, 2.0)), 30.0, 1.0);
          if (cell == META) v = vec4(0.0, 1.0, 0.0, 1.0);
          outColor = v;
        }`,
      sim: `${SHARED}
        void main() {
          ivec2 cell = ivec2(gl_FragCoord.xy);
          vec4 meta = texelFetch(u_prev, META, 0);
          vec4 v = texelFetch(u_prev, cell, 0);
          bool fire = u_pulse > 0.5 && meta.x <= 0.5;
          if (cell == META) {
            v = vec4(u_pulse, fire ? mod(meta.y + 1.0, float(DROPS)) : meta.y, 0.0, 1.0);
          } else if (cell == BREATH) {
            v.xy = mix(v.xy, clamp(u_mvel, -2.0, 2.0), clamp(u_dt * 1.4, 0.0, 1.0));
            v.z = max(v.z - u_dt * 0.3, min(1.0, length(u_mvel) * 2.5));
          } else if (cell.y == 0 && cell.x < DROPS) {
            v.z += u_dt * v.w;
            if (v.z > DROP_LIFE) v = vec4(0.0);
            if (fire && cell.x == int(meta.y + 0.5)) {
              v = vec4(0.16 + 0.68 * hash(vec2(u_time, u_seed)), 0.2 + 0.6 * hash(vec2(u_seed, u_time * 1.7)), 0.0, 1.0);
            }
          } else {
            v = vec4(0.0);
          }
          outColor = v;
        }`,
      display: `${SHARED}
        const float BASE_RINGS = 46.0;   // rings in each standing drop
        const float PULSE_RINGS = 9.0;   // rings in a pulse drop
        const float PULSE_RADIUS = 0.2;  // final radius of a pulse drop, in screen heights
        const float BREATH_R2 = 0.05;    // reach of the cursor's breath, squared
        const float FEATHER = 0.035;     // how far ink bleeds past a line's edge, in ring widths
        const float WASH = 0.2;          // strength of the dilute ink between lines

        // Value noise with a quintic fade, so its curl has no creases.
        float smooth2(vec2 p) {
          vec2 i = floor(p), f = fract(p);
          vec2 u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
          return mix(mix(hash(i), hash(i + vec2(1.0, 0.0)), u.x),
                     mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), u.x), u.y);
        }
        // Velocity of an incompressible flow whose stream function is that noise: its gradient,
        // taken exactly from the four corner values, turned a quarter turn.
        vec2 current(vec2 p) {
          vec2 i = floor(p), f = fract(p);
          vec2 u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
          vec2 du = 30.0 * f * f * (f - 1.0) * (f - 1.0);
          float a = hash(i), b = hash(i + vec2(1.0, 0.0)), c = hash(i + vec2(0.0, 1.0)), e = hash(i + vec2(1.0, 1.0));
          float twist = a - b - c + e;
          return vec2(du.y * (c - a + twist * u.x), -du.x * (b - a + twist * u.y));
        }
        float fibres(vec2 p) {
          // Long thin streaks in three directions: the kozo fibres of handmade paper.
          float a = smooth2(vec2(dot(p, vec2(0.96, 0.28)) * 7.0, dot(p, vec2(-0.28, 0.96)) * 260.0));
          float b = smooth2(vec2(dot(p, vec2(0.45, -0.89)) * 9.0 + 9.0, dot(p, vec2(0.89, 0.45)) * 310.0));
          float c = smooth2(vec2(dot(p, vec2(0.71, 0.71)) * 11.0 + 4.0, dot(p, vec2(-0.71, 0.71)) * 230.0));
          return (a + b + c) / 3.0;
        }
        vec3 standing(int i, float t) {
          float fi = float(i);
          vec2 home = vec2(-0.55 + 0.52 * fi, 0.22 * sin(fi * 2.4 + u_seed));
          vec2 c = home + 0.14 * vec2(sin(t * 0.013 + fi * 1.9 + u_seed), cos(t * 0.011 + fi * 2.7));
          float radius = (0.30 + 0.07 * sin(fi * 3.1 + u_seed * 0.7)) * (1.0 + 0.16 * sin(t * 0.017 + fi * 2.2));
          return vec3(c, radius * radius);
        }
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          vec2 aspect = vec2(u_res.x / u_res.y, 1.0);
          vec2 p = (uv - 0.5) * aspect;
          float t = u_time;
          vec2 off = vec2(u_seed * 0.37, u_seed * 0.11);

          // The cursor's breath: a jet through the cursor with return flow on both sides.
          vec4 breath = texelFetch(u_state, BREATH, 0);
          vec2 d = p - (u_mouse - 0.5) * aspect;
          float reach = exp(-dot(d, d) / BREATH_R2);
          vec2 wind = breath.xy * aspect;
          float stream = wind.x * d.y - wind.y * d.x;
          vec2 x = p - 0.16 * reach * (wind + 2.0 * stream * vec2(-d.y, d.x) / BREATH_R2) - 0.3 * breath.z * reach * d;

          x += 0.04 * current(x * 1.4 + off + vec2(0.0, t * 0.012));

          float s = 0.0, id = 0.0, alpha = 1.0;
          bool hit = false;
          for (int i = 0; i < DROPS; i++) {
            vec4 drop = texelFetch(u_state, ivec2(i, 0), 0);
            if (hit || drop.w < 0.5) continue;
            float size = (1.0 - exp(-drop.z / 1.8)) * (1.0 - smoothstep(0.75 * DROP_LIFE, DROP_LIFE, drop.z));
            float r2 = PULSE_RADIUS * PULSE_RADIUS * size;
            vec2 dd = x - (drop.xy - 0.5) * aspect;
            float d2 = dot(dd, dd);
            if (d2 < r2) {
              hit = true;
              s = (r2 - d2) / (PULSE_RADIUS * PULSE_RADIUS / PULSE_RINGS);
              id = 20.0 + float(i);
              alpha = 1.0 - smoothstep(0.4 * DROP_LIFE, 0.7 * DROP_LIFE, drop.z);
            } else {
              x = (drop.xy - 0.5) * aspect + dd * sqrt(1.0 - r2 / d2);
            }
          }

          // The slow currents that draw rings out into bands; a fine shiver when the agent works.
          x += 0.30 * current(x * 0.75 + off + vec2(t * 0.006, 0.0));
          x += 0.10 * current(x * 2.1 - off - vec2(0.0, t * 0.009));
          x += 0.012 * u_act * current(x * 7.0 + vec2(t * 0.15, 0.0));

          for (int i = 3; i >= 1; i--) {
            if (hit) continue;
            vec3 drop = standing(i, t);
            vec2 dd = x - drop.xy;
            float d2 = dot(dd, dd);
            if (d2 < drop.z) {
              hit = true;
              s = (drop.z - d2) / (0.09 / BASE_RINGS);
              id = float(i);
            } else {
              x = drop.xy + dd * sqrt(1.0 - drop.z / d2);
            }
          }
          if (!hit) {
            vec2 dd = x - standing(0, t).xy;
            s = 84.0 * sqrt(dot(dd, dd) + 0.05);
          }

          // One ring: a line of ink with its own width, strength and colour. Rings come in groups.
          float w = fwidth(s);
          float k = floor(s);
          vec2 key = vec2(k, id * 13.7 + floor(u_seed));
          float bunch = smooth2(vec2(k * 0.47, id * 7.3 + u_seed));
          float group = smoothstep(0.22, 0.34, bunch);
          float thin = hash(key);
          float duty = mix(0.14, 0.66, thin * thin);
          float strength = group * mix(0.5, 1.0, hash(key + 7.7)) * alpha;
          float fibre = fibres(p);
          // Ink creeps a little way along the paper fibres, so no edge is a clean curve.
          float soft = w + FEATHER;
          float dist = abs(fract(s) - 0.5) + (fibre - 0.5) * 0.14;
          float cover = smoothstep(0.5 * duty + soft, 0.5 * duty - soft, dist);
          cover = mix(cover, duty, smoothstep(0.35, 0.9, w));
          // Dilute ink left between the lines of a bunch: the grey bands of agate.
          float wash = WASH * alpha * smoothstep(0.5, 0.75, bunch) * hash(key + 1.9);
          float uptake = (0.62 + 0.6 * smooth2(p * 2.3 + off)) * (0.8 + 0.4 * smooth2(p * 31.0));

          float day = smoothstep(0.3, 0.6, dot(u_bg, vec3(0.2126, 0.7152, 0.0722)));
          vec3 ground = mix(u_bg * 1.25 + 0.012, u_bg * 0.985, day);
          ground *= 1.0 + mix(0.36, 0.09, day) * (fibre - 0.5);
          ground += mix(0.03, -0.035, day) * smoothstep(0.66, 0.8, fibre); // single long strands
          ground *= 1.0 - 0.10 * step(0.992, hash(floor(gl_FragCoord.xy / 2.0)));
          vec3 sumi = mix(ground + vec3(0.46, 0.45, 0.42), vec3(0.09, 0.10, 0.13), day);
          vec3 tintA = mix(mix(ground, mix(u_a, sumi, 0.2), 0.75), mix(u_a, sumi, 0.42), day);
          vec3 tintB = mix(mix(ground, mix(u_b, sumi, 0.2), 0.75), mix(u_b, sumi, 0.42), day);
          float pick = hash(key + 3.3);
          vec3 ink = pick > 0.84 ? tintB : (pick > 0.64 ? tintA : sumi);
          vec3 col = mix(ground, sumi, wash * uptake);
          col = mix(col, ink, clamp(cover * strength * uptake, 0.0, 1.0));

          col *= mix(0.72, 0.92, day) + mix(0.28, 0.08, day) * smoothstep(1.25, 0.25, length(uv - 0.5) * 1.5);
          outColor = vec4(col, 1.0);
        }`,
    }),
  });
})();
