"use strict";

// Dither dusk: a lake at sundown drawn the way a 1-bit screen would draw it.
// Technique: the picture is composed in whole pixels on a 200-row grid and every pixel is
// either paper or ink. Each material gets its own hand-chosen pattern: the sky is an ordered
// (Bayer) gradient, haze uses a blue-noise-like threshold, far hills a sparse dot lattice, rock
// a diagonal hatch on the faces turned to the sun, water broken horizontal dashes that drift,
// and trees are flat silhouettes with a one-pixel rim. Only the sun and the core of its path on
// the water take the accent colour.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "dither-dusk",
    name: "Dither dusk",
    note: "One-bit lake at sundown",
    family: "retro",
    fixedHeight: 200,
    pixelated: true,
    fps: 20,
    create: kit.shader(`
      const float HORIZON = 78.0;      // row where the lake meets the far shore
      const float SUN_RADIUS = 19.0;
      const float SUN_ROW = 103.0;
      const float SUN_SIDE = -0.26;    // sun position, in screen widths from the centre
      const float BIRDS = 4.0;

      float bayer2(vec2 a) { a = floor(a); return fract(a.x * 0.5 + a.y * a.y * 0.75); }
      float bayer4(vec2 a) { return bayer2(0.5 * a) * 0.25 + bayer2(a); }
      // Interleaved gradient noise: an even, grain-free threshold, close to blue noise.
      float grain(vec2 p) { return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715)))); }
      float ridge(float x, float lane) {
        float peaks = 1.0 - abs(2.0 * noise(vec2(x * 0.013, lane)) - 1.0);
        float spurs = 1.0 - abs(2.0 * noise(vec2(x * 0.041, lane + 5.0)) - 1.0);
        return 0.68 * peaks * sqrt(peaks) + 0.24 * spurs + 0.08 * noise(vec2(x * 0.19, lane + 9.0));
      }
      float farHills(float x) { return HORIZON + 4.0 + floor(32.0 * ridge(x + u_time * 0.12 + 300.0, u_seed)); }
      float nearHills(float x, float w) {
        float lift = smoothstep(-0.22, 0.1, x / w) * smoothstep(0.42, 0.24, x / w);   // a headland in the middle distance
        return HORIZON + floor((2.0 + 30.0 * lift) * ridge(x * 1.5 + u_time * 0.3, u_seed + 31.0));
      }
      // How much light the sky holds at a point, 0..1.
      float skyLight(vec2 p, vec2 sun) {
        float band = 0.8 * exp(-(p.y - HORIZON) / 30.0);
        float halo = (0.5 + 0.9 * u_pulse) * exp(-max(length(p - sun) - SUN_RADIUS, 0.0) / (22.0 + 30.0 * u_pulse));
        return min(band + halo, 0.94);
      }
      // Long flat cloud bars; the wind slides them and tears their ends.
      float cloud(vec2 p, float wind) {
        float bar = 0.0;
        for (int i = 0; i < 3; i++) {
          float fi = float(i);
          float row = 112.0 + 17.0 * fi + 3.0 * sin(fi * 2.3 + u_seed);
          float drift = u_time * (0.5 + 0.22 * fi) * wind;
          float body = noise(vec2((p.x + drift) * (0.012 - 0.002 * fi), fi * 7.0 + u_seed));
          float thick = (6.0 - 1.3 * fi) * smoothstep(0.4, 0.72, body);
          float torn = 1.5 * noise(vec2((p.x + drift * 1.6) * 0.11, p.y * 0.4 + fi));
          bar = max(bar, step(abs(p.y - row) + torn, thick) * step(1.6, thick));
        }
        return bar;
      }
      // Pines on the near bank: flat tiered silhouettes, read against the mist behind them.
      float pines(vec2 p, float w) {
        float inside = 0.0;
        for (int i = 0; i < 4; i++) {
          float fi = float(i);
          float base = 20.0 + 5.0 * fi + 3.0 * hash(vec2(fi, u_seed));
          float height = 62.0 + 44.0 * hash(vec2(fi + 3.0, u_seed)) - 9.0 * fi;
          float cx = floor(w * 0.5 - 13.0 - 21.0 * fi - 7.0 * hash(vec2(fi + 8.0, u_seed)));
          float v = p.y - base;
          float tier = fract((height - v) / 11.0);
          float reach = floor((1.0 - v / height) * (4.0 + height * 0.17) * (0.4 + 0.6 * tier) + 0.5);
          if (v >= 0.0 && v < height) {
            if (abs(p.x - cx) <= reach) inside = 1.0;
          }
        }
        return inside;
      }

      void main() {
        vec2 P = floor(gl_FragCoord.xy);
        float w = u_res.x;
        vec2 p = vec2(P.x - floor(w * 0.5), P.y);
        float wind = 0.5 + 1.8 * u_act;
        vec2 sun = floor(vec2(w * SUN_SIDE + (u_mouse.x - 0.5) * 16.0, SUN_ROW + (u_mouse.y - 0.5) * 10.0));
        float lit = 0.0, accent = 0.0;

        if (p.y >= HORIZON) {
          // Sky: an ordered gradient, a few stars high up, the sun, cloud bars across it.
          float light = skyLight(p, sun);
          lit = step(bayer4(P) + 0.04, light);
          float star = hash(P + u_seed);
          if (p.y > 146.0 && star > 0.994) lit = step(-0.35, sin(u_time * (0.6 + 2.0 * fract(star * 77.0)) + star * 400.0));
          float disc = length(p - sun);
          if (disc < SUN_RADIUS) { lit = 1.0; accent = 1.0; }
          if (cloud(p, wind) > 0.5) {
            // Dark body, a lit underside facing the low sun, and a broken second row.
            lit = (1.0 - cloud(p - vec2(0.0, 1.0), wind)) * step(disc, 150.0);
            if (cloud(p - vec2(0.0, 2.0), wind) < 0.5 && mod(P.x, 2.0) < 1.0) lit = max(lit, step(disc, 90.0));
            accent = 0.0;
          }
          // Birds: five-pixel marks crossing the dark part of the sky as one loose flock.
          vec2 flock = vec2(mod(u_time * 5.0, w + 120.0) - 0.5 * w - 60.0, 152.0 + 6.0 * sin(u_time * 0.21));
          for (float i = 0.0; i < BIRDS; i++) {
            vec2 d = p - floor(flock + vec2(i * 9.0 - 3.0 * mod(i, 2.0), 5.0 * mod(i * 1.7, 2.3) + sin(u_time * 0.5 + i)));
            float flap = step(0.5, fract(u_time * 1.3 + i * 0.37));
            float wing = flap > 0.5 ? floor((abs(d.x) + 1.0) * 0.5) : -floor(abs(d.x) * 0.5);
            if (abs(d.x) <= 3.0 && abs(d.y) <= 2.0) lit = step(abs(d.x), 2.0) * step(abs(d.y - wing), 0.1);   // cleared sky round each bird
          }
          float far = farHills(p.x), near = nearHills(p.x, w);
          if (p.y < far) {
            // Far hills: flat ink, a dot lattice for air, haze gathering at their feet.
            lit = step(grain(P), 0.5 * exp(-(p.y - HORIZON) / 7.0)) * step(mod(P.x + P.y, 2.0), 0.5);
            accent = 0.0;
          }
          if (p.y < near) {
            // Near range: rock. Faces turned to the sun carry a hatch that thins with depth.
            float depth = near - p.y;
            float facing = step(0.5, (nearHills(p.x + 2.0, w) - nearHills(p.x - 2.0, w)) * sign(p.x - sun.x));
            float hatch = step(mod(P.x + P.y, depth < 5.0 ? 2.0 : 4.0), 0.5) * step(depth, 13.0);
            lit = max(facing * hatch, step(depth, 1.5));
            accent = 0.0;
          }
        } else {
          // Lake: the sky's light mirrored and broken into dashes; hills mirror as calm ink.
          float depth = HORIZON - p.y;
          float chop = (0.6 + 2.2 * u_act) * smoothstep(0.0, 50.0, depth);
          float sway = floor(chop * sin(p.y * 0.9 + u_time * 1.7) + 0.5);
          vec2 mirror = vec2(p.x + sway, HORIZON + depth * 2.2);
          float light = 0.72 * skyLight(mirror, sun) + 0.07;
          if (mirror.y < max(farHills(mirror.x), nearHills(mirror.x, w))) light = 0.05;
          float reach = 5.0 + depth * 0.3;
          float path = smoothstep(reach, reach * 0.25, abs(mirror.x - sun.x));
          light = max(light, 0.92 * path);
          // Dashes grow longer toward the viewer and slide sideways, each row at its own pace.
          float dash = 2.0 + floor(depth / 13.0);
          float slide = floor(u_time * wind * (1.0 + 3.0 * hash(vec2(P.y, 1.0))) * (mod(P.y, 2.0) < 1.0 ? 1.0 : -1.0));
          float threshold = hash(vec2(floor((P.x + slide) / dash), P.y));
          lit = step(threshold * 0.92 + 0.06, light * (mod(P.y, 2.0) < 1.0 || depth < 14.0 ? 1.0 : 0.55));
          accent = lit * step(0.8, path) * step(threshold, 0.6);
          if (depth < 1.0) lit = 0.0;   // a hairline of ink under the far shore
        }

        // Evening mist rising off the water behind the pines: a soft, grain-free stipple.
        float mist = 0.72 * smoothstep(0.16, 0.44, p.x / w) * exp(-pow((p.y - 62.0 - 5.0 * sin(u_time * 0.05)) / 38.0, 2.0));
        mist *= 0.75 + 0.5 * noise(vec2(p.x * 0.03 - u_time * 0.04 * wind, p.y * 0.08));
        if (grain(P) < mist) { lit = 1.0; accent = 0.0; }

        // Near bank and its pines, framing the right-hand side.
        float bank = 14.0 + floor(34.0 * smoothstep(0.02, 0.5, p.x / w) + 5.0 * noise(vec2(P.x * 0.07, u_seed)));
        if (p.y < bank) { lit = max(step(bank - p.y, 1.5), step(bank - p.y, 5.5) * step(grain(P), 0.22)); accent = 0.0; }
        float tree = pines(p, w);
        if (tree > 0.5) { lit = 0.0; accent = 0.0; }

        // Two tones from the theme, whichever way round it is, plus one accent.
        float paper = step(0.5, dot(u_bg, vec3(0.2126, 0.7152, 0.0722)));
        vec3 ink = mix(u_bg, mix(u_bg, u_a, 0.46), paper);
        vec3 glow = mix(mix(u_bg, u_a, 0.52), u_bg, paper);
        vec3 spot = mix(mix(u_bg, u_b, 0.8), mix(u_bg, u_b, 0.45), paper);
        gl_FragColor = vec4(mix(mix(ink, glow, lit), spot, accent), 1.0);
      }
    `),
  });
})();
