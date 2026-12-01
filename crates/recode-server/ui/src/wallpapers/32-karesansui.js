"use strict";

// Karesansui: a dry garden from above. Raked gravel, a few mossy stones, low sun.
// Technique: the whole garden is one height field. Gravel height is a groove profile (sharp
// ridge, round furrow) of a phase that runs straight across the garden and switches to the
// distance from a stone inside that stone's rings; grains ride on top. Stones are domes with
// facets, set in mounds of moss. The surface normal is taken from that height field and lit by
// a low sun, so every furrow has a lit lip and a shadowed side, and stones throw long shadows
// found by stepping toward the sun. The cursor steers the sun.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "karesansui",
    name: "Karesansui",
    note: "Raked gravel under low sun",
    family: "craft",
    scale: 0.75,
    create: kit.shader(`
      const float SPACING = 0.021;      // distance between rake furrows, in screen heights
      const float FURROW = 0.0052;      // depth of a furrow
      const float RAKE_TEETH = 5.0;     // furrows drawn by one pass of the rake
      const float SUN_HEIGHT = 0.36;    // low sun: smaller is lower
      const float MOSS = 0.03;         // width of the moss collar round a stone
      const float STONE_HEIGHT = 0.06;
      const int SHADOW_STEPS = 5;
      const float NEAR = 0.06;          // moss and stone lie within this distance of a stone
      const float SHADOW_REACH = 0.19;  // furthest a stone's shadow is looked for

      vec2 turn(vec2 p, float a) { float c = cos(a), s = sin(a); return vec2(c * p.x - s * p.y, s * p.x + c * p.y); }

      // Signed distance, roughly, to an irregular stone.
      float stone(vec2 p, vec2 c, float r, float angle, float squash, float k) {
        vec2 q = turn(p - c, angle);
        q.y /= squash;
        float a = atan(q.y, q.x);
        float d = length(q) - r;
        // The outline's lumps die away with distance, so the rings round off as a rake's would.
        float lumps = (0.15 * sin(a * 3.0 + k) + 0.08 * sin(a * 5.0 + k * 2.3) + 0.04 * sin(a * 9.0 + k * 4.1)) / (1.0 + 45.0 * max(d, 0.0)) * smoothstep(0.1, 0.8, length(q) / r);
        return (d - r * lumps) * min(1.0, squash);
      }
      // x: big stone on the left, y: the pair on the right, z: the small one in front, w: nearest.
      vec4 stones(vec2 p) {
        float a = stone(p, vec2(-0.56, -0.10), 0.105, 0.5, 0.72, 1.3 + u_seed);
        float b1 = stone(p, vec2(0.52, 0.21), 0.075, -0.4, 0.8, 4.1 + u_seed);
        float b2 = stone(p, vec2(0.655, 0.115), 0.042, 1.1, 0.7, 7.7 + u_seed);
        float c = stone(p, vec2(0.16, -0.37), 0.04, 0.2, 0.75, 2.9 + u_seed);
        float h = clamp(0.5 + 0.5 * (b2 - b1) / 0.05, 0.0, 1.0);
        float b = mix(b2, b1, h) - 0.05 * h * (1.0 - h);
        return vec4(a, b, c, min(a, min(min(b1, b2), c)));
      }
      // A stone's profile: steep sides, a broad top.
      float dome(float d) { float x = 1.0 - clamp(-d / 0.024, 0.0, 1.0); return 1.0 - x * x; }
      float furrow(float phase) { return 1.0 - pow(abs(sin(3.14159 * phase)), 0.75); }

      // Height of the stones and their moss only (used for cast shadows).
      float rocks(vec2 p) {
        float d = stones(p).w;
        return STONE_HEIGHT * dome(d) + 0.010 * smoothstep(MOSS, 0.0, d);
      }
      float height(vec2 p, float grainScale) {
        vec4 s = stones(p);
        // Straight raking, one rake-width at a time, each pass wandering a little.
        float lin = dot(p, vec2(0.07, 0.9975)) / SPACING;
        float pass = floor(lin / RAKE_TEETH);
        lin += 0.16 * (noise(vec2(p.x * 1.4 + pass * 3.7, pass)) - 0.5);
        float h = furrow(lin);
        // Rings round each stone group replace the straight furrows.
        vec3 reach = vec3(7.0, 6.0, 4.0) * SPACING + MOSS;
        float ripple = (1.0 - u_pulse) * 0.55;
        float fresh = exp(-pow((s.x - ripple) / 0.05, 2.0)) * u_pulse * (1.0 - u_pulse) * 4.0;
        float depth = 1.0 + 1.2 * fresh;
        if (s.x < reach.x + 0.3 * fresh) h = furrow((s.x - MOSS) / SPACING);
        else if (s.y < reach.y) h = furrow((s.y - MOSS) / SPACING);
        else if (s.z < reach.z) h = furrow((s.z - MOSS) / SPACING);
        float grain = noise(p * grainScale) + 0.6 * noise(p * grainScale * 2.3 + 5.0);
        float ground = FURROW * depth * h + 0.0007 * grain;
        // Moss mound, then the stone itself with a few broad facets.
        if (s.w < NEAR) {
          float mound = smoothstep(MOSS, 0.0, s.w + 0.03 * (noise(p * 19.0) - 0.5));
          ground = mix(ground, 0.010 + 0.0016 * noise(p * grainScale * 1.3), mound);
        }
        if (s.w < 0.0) {
          // Broad facets: folded noise gives ridges and flat faces rather than a smooth lump.
          float facets = abs(noise(p * 13.0 + 3.0) - 0.5) + 0.5 * abs(noise(p * 29.0 + 8.0) - 0.5);
          float top = dome(s.w);
          ground = 0.010 + STONE_HEIGHT * top * (0.62 + 0.9 * facets) + 0.0012 * noise(p * grainScale);
        }
        return ground;
      }

      void main() {
        vec2 uv = gl_FragCoord.xy / u_res;
        vec2 p = (gl_FragCoord.xy - 0.5 * u_res) / u_res.y;
        float t = u_time;
        float grainScale = u_res.y * 0.42;
        float e = 1.0 / u_res.y;

        // The sun wanders very slowly; the cursor pulls it round and, near the middle, overhead.
        float azimuth = 2.3 + 0.9 * sin(t * 0.011) + 0.4 * sin(t * 0.0047 + 1.0);
        vec2 dir = vec2(cos(azimuth), sin(azimuth)) + (u_mouse - 0.5) * 2.4;
        vec3 sun = normalize(vec3(dir, SUN_HEIGHT));
        vec2 toward = normalize(dir + 1e-4);

        float h = height(p, grainScale);
        vec3 normal = normalize(vec3(h - height(p + vec2(e, 0.0), grainScale), h - height(p + vec2(0.0, e), grainScale), e));
        float lit = clamp(dot(normal, sun) / sun.z, 0.0, 2.6);

        // Long shadows of the stones: is anything between here and the sun tall enough?
        float shade = 0.0;
        float rise = sun.z / max(1e-3, length(sun.xy));
        vec4 s = stones(p);
        if (s.w < SHADOW_REACH) { // only near a stone can a stone's shadow fall
          for (int i = 1; i <= SHADOW_STEPS; i++) {
            float reach = 0.034 * (float(i) - 0.5 * hash(gl_FragCoord.xy)); // jittered, so steps do not band
            shade = max(shade, smoothstep(0.0, 0.03, rocks(p + toward * reach) - h - reach * rise));
          }
        }
        // Leaves somewhere overhead, top right, moving with the air.
        vec2 sway = 0.02 * (0.5 + 2.0 * u_act) * vec2(sin(t * 0.37), cos(t * 0.29));
        vec2 lp = p * 3.2 + sway + vec2(0.0, t * 0.004);
        float leaves = smoothstep(0.4, 0.56, 0.6 * noise(lp) + 0.3 * noise(lp * 2.3 + 11.3) + 0.1 * noise(lp * 5.1));
        leaves *= smoothstep(1.0, 0.25, length(p - vec2(0.95, 0.55)));
        float sunlight = (1.0 - 0.85 * shade) * (1.0 - 0.7 * leaves);

        // Materials.
        float day = smoothstep(0.3, 0.6, dot(u_bg, vec3(0.2126, 0.7152, 0.0722)));
        float speck = hash(floor(gl_FragCoord.xy / 2.0));
        float pebble = noise(p * grainScale * 0.9);
        vec3 gravel = mix(u_bg * 1.7 + vec3(0.20, 0.195, 0.18), u_bg * vec3(0.90, 0.88, 0.84), day);
        gravel *= 0.82 + 0.3 * pebble + 0.12 * (speck - 0.5);
        gravel *= 1.0 - 0.35 * step(0.975, speck); // the odd dark grain
        vec3 albedo = gravel;
        if (s.w < NEAR) { // moss and stone are only worked out where they can be
        vec3 mossCol = mix(vec3(0.20, 0.30, 0.10), u_a, 0.14) * mix(0.5, 0.8, day);
        mossCol = mix(mossCol, vec3(0.30, 0.26, 0.10) * mix(0.5, 0.8, day), smoothstep(0.45, 0.8, noise(p * 23.0 + 4.0)));
        mossCol *= 0.55 + 0.9 * noise(p * grainScale * 0.7) * noise(p * 55.0 + 9.0);
        vec3 rock = mix(u_bg * 0.9 + vec3(0.15, 0.145, 0.14), vec3(0.36, 0.35, 0.34), day) * (0.7 + 0.6 * fbm(p * 34.0));
        float lichen = smoothstep(0.6, 0.68, noise(p * 46.0 + 2.0)) * smoothstep(0.0, -0.02, s.w);
        rock = mix(rock, mix(rock * 2.1, vec3(0.5, 0.55, 0.45) * mix(0.4, 1.0, day), 0.5), lichen);
        float mossOnRock = smoothstep(0.52, 0.66, fbm(p * 17.0 + 6.0)) * smoothstep(-0.05, -0.005, s.w);
        rock = mix(rock, mossCol, mossOnRock);
        float mound = smoothstep(MOSS, MOSS * 0.4, s.w + 0.03 * (noise(p * 19.0) - 0.5));
        albedo = mix(gravel, mossCol, mound);
        albedo = mix(albedo, rock, smoothstep(0.004, -0.004, s.w));
        }

        vec3 sunCol = mix(vec3(1.0, 0.9, 0.76), vec3(1.0, 0.95, 0.86), day);
        vec3 skyCol = mix(u_b * 0.5 + 0.25, vec3(0.62, 0.68, 0.8), day);
        vec3 col = albedo * (skyCol * mix(0.3, 0.42, day) + sunCol * lit * sunlight * mix(0.8, 0.6, day));
        col *= 1.0 + 0.3 * dot(p, toward);
        col *= mix(0.7, 0.92, day) + mix(0.3, 0.08, day) * smoothstep(1.3, 0.3, length(uv - 0.5) * 1.5);
        gl_FragColor = vec4(col, 1.0);
      }
    `),
  });
})();
