"use strict";

// Shibori: indigo tie-dyed cotton, hanging and breathing.
// Technique: three resist patterns are computed as "how much dye reached here": itajime (cloth
// folded like a fan both ways, so the pattern is a mirror tiling, clamped between blocks), kumo
// (pinched cones bound with thread: uneven rings and radial pleats round scattered points) and
// arashi (cloth wrapped on a pole: slanted pleats crossed by thread lines). Before the patterns
// are read, the position is nudged along the warp and weft by thread-thin noise, so dye wicks
// along fibres into feathered edges. A plain weave (over-under threads, each with its own slub)
// shades the cloth, and slow drape folds move across it. The cursor presses a hollow.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "shibori",
    name: "Shibori",
    note: "Indigo tie-dyed cotton, breathing",
    family: "craft",
    scale: 0.85,
    create: kit.shader(`
      const float THREADS = 150.0;     // threads across the height of the cloth
      const float PATTERN = 2.1;       // pattern cells across the height
      const float WICK = 0.026;        // how far dye creeps along a thread, in pattern cells
      const float PRESS_R2 = 0.022;    // reach of the pressing hand, squared
      const vec3 INDIGO = vec3(0.055, 0.115, 0.30);

      float tri(float x) { return abs(fract(x) - 0.5) * 2.0; }
      vec2 hash2(vec2 p) {
        return fract(sin(vec2(dot(p, vec2(127.1, 311.7)), dot(p, vec2(269.5, 183.3)))) * 43758.5453);
      }

      // Each returns the resist: 1 where the cloth stayed white, 0 where dye took fully.
      float itajime(vec2 g) {
        vec2 f = abs(fract(g) - 0.5);        // fan folds both ways: a mirror tiling
        if (f.y > f.x) f = f.yx;             // and one diagonal fold
        float block = min(abs(f.x + f.y - 0.46) - 0.075, length(f) - 0.10); // the clamped shapes
        float crease = min(min(f.y, 0.5 - f.x), (f.x - f.y) * 0.707);        // fold lines take less dye
        return max(1.0 - smoothstep(-0.02, 0.07, block), 0.3 * (1.0 - smoothstep(0.0, 0.018, crease)));
      }
      float kumo(vec2 g) {
        vec2 n = floor(g), f = fract(g), rel = vec2(0.0), id = vec2(0.0);
        float best = 8.0;
        for (int j = -1; j <= 1; j++) for (int i = -1; i <= 1; i++) {
          vec2 o = vec2(float(i), float(j));
          vec2 c = o + 0.5 + 0.36 * (hash2(n + o) - 0.5) - f;
          float d = dot(c, c);
          if (d < best) { best = d; rel = -c; id = n + o; }
        }
        float size = 0.36 + 0.12 * hash(id);
        float r = sqrt(best) / size;
        float a = atan(rel.y, rel.x);
        float pleat = 0.5 + 0.5 * sin(a * (13.0 + floor(hash(id + 1.0) * 9.0)) + 6.0 * hash(id + 2.0));
        // Binding thread: one spiral, wound unevenly, pressed harder on the pleat ridges.
        float wind = tri(r * 4.5 + a / 6.2832 + 0.12 * sin(a * 3.0 + id.x));
        float thread = smoothstep(0.6 + 0.3 * pleat, 0.15, wind);
        float inside = 1.0 - smoothstep(0.86, 1.0, r);
        return inside * max(max(thread * (0.55 + 0.45 * pleat), 0.4 * pleat * (1.0 - r)), 1.0 - smoothstep(0.05, 0.13, r));
      }
      float arashi(vec2 g) {
        vec2 r = vec2(0.62 * g.x + 0.78 * g.y, -0.78 * g.x + 0.62 * g.y);
        float wander = 0.5 * noise(vec2(r.x * 2.2, r.y * 3.5)) + 0.16 * noise(vec2(r.x * 6.0, r.y * 13.0));
        float pleat = tri(r.x * 6.5 + wander);
        float white = (1.0 - smoothstep(0.08, 0.5, pleat)) * (0.55 + 0.45 * noise(vec2(r.x * 3.0, r.y * 2.5)));
        float thread = 1.0 - smoothstep(0.0, 0.16, tri(r.y * 15.0 + 0.4 * noise(vec2(r.x * 2.0, r.y * 2.0))));
        return max(white, 0.45 * thread * (1.0 - smoothstep(0.5, 0.9, pleat)));
      }

      void main() {
        vec2 uv = gl_FragCoord.xy / u_res;
        vec2 aspect = vec2(u_res.x / u_res.y, 1.0);
        vec2 p = (uv - 0.5) * aspect;
        float t = u_time;

        // The cloth hangs: broad folds drift across it and deepen when the air is busy.
        float foldA = p.x * 5.0 + 0.7 * sin(p.y * 1.3 + t * 0.11) + t * 0.06;
        float foldB = p.x * 11.3 + p.y * 0.8 - t * 0.045;
        float sag = 0.5 * sin(foldA) + 0.25 * sin(foldB);
        float slope = 0.5 * cos(foldA) + 0.28 * cos(foldB);
        vec2 c = p + vec2(0.007 * sag, 0.004 * sin(p.x * 2.1 + t * 0.09));

        // A hand pressing in: the cloth is drawn toward it and falls into shadow.
        vec2 hand = c - (u_mouse - 0.5) * aspect;
        float press = exp(-dot(hand, hand) / PRESS_R2) * (0.45 + 0.55 * clamp(length(u_mvel) * 2.0, 0.0, 1.0));
        c += hand * press * 0.28;
        float ringR = length(hand);
        float creases = sin(atan(hand.y, hand.x) * 9.0 + 4.0 * noise(hand * 9.0)) * exp(-pow((ringR - 0.15) / 0.07, 2.0));

        // Threads. Plain weave: warp over weft on one square, under on the next.
        vec2 w = c * THREADS;
        vec2 cellId = floor(w), cf = fract(w);
        float over = mod(cellId.x + cellId.y, 2.0);
        float bump = mix(pow(sin(3.14159 * cf.y), 0.6) * (0.78 + 0.22 * sin(3.14159 * cf.x)),
                         pow(sin(3.14159 * cf.x), 0.6) * (0.78 + 0.22 * sin(3.14159 * cf.y)), over);
        float slub = mix(noise(vec2(w.x * 0.035, cellId.y * 7.3 + 50.0)), noise(vec2(cellId.x * 7.3, w.y * 0.035)), over);

        // Dye wicks along the threads: shift the pattern along warp and weft, thread by thread.
        vec2 wick = vec2(noise(vec2(c.x * 7.0, w.y * 0.55)) - 0.5, noise(vec2(w.x * 0.55 + 7.0, c.y * 7.0)) - 0.5);
        wick += 0.3 * vec2(noise(vec2(c.x * 19.0 + 3.0, w.y * 1.1)) - 0.5, noise(vec2(w.x * 1.1, c.y * 19.0 + 3.0)) - 0.5);
        vec2 g = c * PATTERN + vec2(t * 0.004, t * 0.0026) + u_seed + WICK * wick;

        // Regions of each binding drift past, with fully dyed cloth between them.
        float zone = noise(g * 0.55 + 3.0);
        float wIta = 1.0 - smoothstep(0.36, 0.41, zone);
        float wKumo = smoothstep(0.43, 0.48, zone) * (1.0 - smoothstep(0.57, 0.62, zone));
        float wAra = smoothstep(0.64, 0.69, zone);
        float resist = 0.0;
        if (wIta > 0.001) resist += wIta * itajime(g * 2.2) * (0.62 + 0.5 * noise(g * 1.3 + 9.0)); // some clamps bit harder
        if (wKumo > 0.001) resist += wKumo * kumo(g * 1.25);
        if (wAra > 0.001) resist += wAra * arashi(g);
        // Soft, uneven take-up; the pulse is a surge of fresh dye creeping into the white.
        float blot = fbm(c * 26.0);
        float dye = 1.0 - smoothstep(0.22, 0.85, resist + 0.42 * (blot - 0.5) + 0.12 * (slub - 0.5) - 0.22 * u_pulse);
        float day = smoothstep(0.3, 0.6, dot(u_bg, vec3(0.2126, 0.7152, 0.0722)));
        // On a light theme the cloth is mostly bound: white ground, dye only where it got in.
        dye = mix(dye, 1.0 - dye, day);
        dye *= 0.86 + 0.14 * noise(c * 3.1 + 5.0); // some dips went deeper than others

        vec3 dyed = mix(mix(u_bg, INDIGO, 0.62) * 0.9, INDIGO, day);
        vec3 white = mix(mix(dyed, vec3(0.60, 0.67, 0.80), 0.4), u_bg, day);
        vec3 col = mix(white, dyed, dye * mix(1.0, 0.93, day));

        float shade = (0.74 + 0.26 * bump) * (0.92 + 0.16 * slub) + 0.10 * smoothstep(0.72, 0.9, slub);
        shade *= 1.0 + (0.18 + 0.22 * u_act) * slope;
        shade *= 1.0 - 0.42 * press + 0.07 * creases * (0.4 + press);
        col *= shade * mix(1.25, 1.0, day);
        col *= mix(0.72, 0.93, day) + mix(0.28, 0.07, day) * smoothstep(1.3, 0.3, length(uv - 0.5) * 1.5);
        gl_FragColor = vec4(col, 1.0);
      }
    `),
  });
})();
