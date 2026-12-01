"use strict";

// Kintsugi: a dark glazed bowl, broken and mended with gold.
// Technique: Voronoi shards with exact edge distance; each shard is tilted a little so the glaze
// catches the light differently; the seams are raised gold with a metallic highlight. The light
// follows the cursor. Gold flows along the seams as a slow, never-repeating tide.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "kintsugi",
    name: "Kintsugi",
    note: "Broken glaze mended with gold",
    family: "craft",
    scale: 0.75,
    create: kit.shader(`
      vec2 hash2(vec2 p) {
        return fract(sin(vec2(dot(p, vec2(127.1, 311.7)), dot(p, vec2(269.5, 183.3)))) * 43758.5453);
      }
      // Direction in which the distance to the nearest seam grows, set by shards().
      vec2 seamRise;
      // Returns (distance to nearest seam, id of the shard).
      vec3 shards(vec2 x) {
        vec2 n = floor(x), f = fract(x);
        vec2 mg, mr;
        float md = 8.0;
        for (int j = -1; j <= 1; j++) for (int i = -1; i <= 1; i++) {
          vec2 g = vec2(float(i), float(j));
          vec2 r = g + hash2(n + g) - f;
          float d = dot(r, r);
          if (d < md) { md = d; mr = r; mg = g; }
        }
        md = 8.0;
        for (int j = -2; j <= 2; j++) for (int i = -2; i <= 2; i++) {
          vec2 g = mg + vec2(float(i), float(j));
          vec2 r = g + hash2(n + g) - f;
          if (dot(mr - r, mr - r) > 0.00001) {
            vec2 across = normalize(r - mr);
            float d = dot(0.5 * (mr + r), across);
            if (d < md) { md = d; seamRise = -across; }
          }
        }
        return vec3(md, n + mg);
      }
      void main() {
        vec2 uv = gl_FragCoord.xy / u_res;
        vec2 p = (gl_FragCoord.xy - 0.5 * u_res) / u_res.y;
        float t = u_time * 0.03;
        // A slow drift across the surface, with the breaks bent by a low-frequency warp.
        vec2 q = p * 2.3 + vec2(t * 0.7, t * 0.35);
        q += 0.22 * vec2(fbm(q * 0.8 + 3.1), fbm(q * 0.8 + 9.7));
        vec3 cell = shards(q);
        float seam = cell.x;
        vec2 id = cell.yz;
        vec2 rise = seamRise;

        // Light: a soft lamp that follows the cursor.
        vec2 lamp = (u_mouse - 0.5) * vec2(u_res.x / u_res.y, 1.0);
        vec3 light = normalize(vec3(lamp - p, 0.55));
        vec3 view = vec3(0.0, 0.0, 1.0);
        vec3 halfway = normalize(light + view);

        // Glaze: every shard sits at its own slight angle, with pooled glaze and fine crazing.
        vec2 tilt = (hash2(id + 4.2) - 0.5) * 0.34;
        float pool = fbm(q * 3.0 + id);
        vec3 normal = normalize(vec3(tilt + 0.05 * vec2(pool - 0.5), 1.0));
        float glazeSpec = pow(max(dot(normal, halfway), 0.0), 48.0);
        float diffuse = 0.55 + 0.45 * max(dot(normal, light), 0.0);
        float craze = smoothstep(0.03, 0.0, shards(q * 6.0 + 17.0).x) * 0.10;
        vec3 body = mix(u_bg * 1.5 + 0.02, u_b * 0.16 + u_bg, pool * 0.6);
        vec3 col = body * diffuse * (0.75 + 0.5 * hash2(id).x * 0.4) - craze * 0.4;
        col += vec3(0.75, 0.85, 1.0) * glazeSpec * 0.16;

        // Gold: a raised bead along each seam. Its presence breathes along the breaks.
        float tide = fbm(q * 0.55 - vec2(t * 2.0, 0.0)) + 0.25 * sin(t * 3.0 + q.x);
        float width = 0.030 + 0.016 * smoothstep(0.35, 0.8, tide) + 0.02 * u_pulse;
        float bead = smoothstep(width, width * 0.25, seam);
        float profile = clamp(seam / width, 0.0, 1.0);
        // The bead is round: its normal leans away from the seam centre.
        vec2 lean = rise * profile * 0.9;
        vec3 goldNormal = normalize(vec3(lean, 1.0 - 0.6 * profile));
        float goldSpec = pow(max(dot(goldNormal, halfway), 0.0), 22.0);
        float grain = 0.82 + 0.18 * noise(gl_FragCoord.xy * 0.9);
        vec3 gold = vec3(1.0, 0.74, 0.30) * (0.26 + 0.5 * max(dot(goldNormal, light), 0.0)) * grain;
        gold += vec3(1.0, 0.93, 0.72) * goldSpec * (0.9 + 0.8 * u_act);
        col = mix(col, gold, bead);
        // A dark hairline where glaze meets gold keeps the seam crisp.
        col *= 1.0 - 0.35 * smoothstep(width * 1.6, width, seam) * (1.0 - bead);

        col *= 0.55 + 0.45 * smoothstep(1.25, 0.25, length(uv - 0.5) * 1.5);
        gl_FragColor = vec4(col, 1.0);
      }
    `),
  });
})();
