"use strict";

// Ukiyo waves: a woodblock-print sea, cut in flat colour blocks under a dark key block.
// Technique: six stacked wave bands, drawn front to back. Each band is a cusped swell whose
// crest height is sheared forward so the peaks lean and hook. Where a crest is high it carries
// foam: bare paper bounded above by a fractal fringe of pointed fingers and below by scallops.
// The key block (outlines) is drawn at the true edge; each colour block is slipped a little
// against it, as hand registration does. Ink is thinned by paper grain and the horizon is wiped
// into a gradation (bokashi). The cursor leans the swell.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "ukiyo-waves",
    name: "Ukiyo waves",
    note: "A woodblock-print sea",
    family: "craft",
    scale: 0.8,
    create: kit.shader(`
      const int LAYERS = 6;
      const float HORIZON = 0.66;      // height of the horizon, 0 bottom to 1 top
      const float KEY_WIDTH = 0.0022;  // half width of an outline, in screen heights
      const float SLIP = 0.006;       // largest registration slip of a colour block
      const float SLOPE_STEP = 0.0015; // step used to measure the slope of a crest

      float tri(float x) { return abs(fract(x) - 0.5) * 2.0; }

      // One band at horizontal position x. Returns (top edge with foam fringe, lower edge of
      // the foam, how much foam this crest carries), heights measured from the band's base.
      vec3 swell(float x, float depth, float fi, float t) {
        float freq = mix(2.0, 8.5, depth);
        float amp = mix(0.16, 0.02, depth) * (0.82 + 0.4 * u_act + 0.3 * u_pulse);
        float u = (x + t * mix(0.05, 0.012, depth)) * freq + fi * 2.37 + u_seed;
        float group = 0.35 + 1.0 * noise(vec2(u * 0.21, fi * 5.1 + t * 0.012));
        // A rounded hump whose leading face is steeper than its back.
        float peak = 1.0 - pow(abs(sin(u + 0.3 * sin(2.0 * u))), 1.6);
        float body = amp * (peak * group + 0.16 * sin(u * 2.7 + 1.3 + t * 0.04));
        float foam = smoothstep(0.3 - 0.15 * u_act, 0.7, pow(peak, 1.5) * group);
        float fingers = 0.5 * pow(tri(u * 2.3), 1.6) + 0.32 * pow(tri(u * 6.1 + 0.4), 2.0) + 0.18 * pow(tri(u * 15.7 + 0.1), 2.0);
        float scallop = 0.6 * abs(sin(u * 4.0)) + 0.4 * abs(sin(u * 9.7 + 1.0));
        return vec3(body + amp * foam * 0.95 * fingers, body - amp * foam * (0.2 + 0.45 * scallop), foam);
      }

      void main() {
        vec2 uv = gl_FragCoord.xy / u_res;
        vec2 p = vec2(uv.x * u_res.x / u_res.y, uv.y);
        float px = 1.2 / u_res.y;
        float t = u_time;

        // Paper, and how much ink it takes: fine tooth plus the long grain of the block.
        float tooth = noise(gl_FragCoord.xy * 0.55) * 0.6 + noise(gl_FragCoord.xy * 0.19 + 7.0) * 0.4;
        float grain = noise(vec2(p.x * 3.0, p.y * 140.0));
        float thin = 0.16 * tooth + 0.12 * grain;

        float day = smoothstep(0.3, 0.6, dot(u_bg, vec3(0.2126, 0.7152, 0.0722)));
        vec3 blue = mix(vec3(0.10, 0.25, 0.52), u_b, 0.27);
        vec3 paper = mix(u_bg * 1.5 + 0.03, u_bg, day) * (0.96 + 0.08 * tooth);
        vec3 foamCol = mix(mix(u_bg, vec3(0.86, 0.83, 0.74), 0.46), paper, day);
        vec3 deep = mix(mix(u_bg * 0.8, blue, 0.16), blue * 0.5, day);
        vec3 mid = mix(mix(u_bg, blue, 0.42), mix(paper, blue, 0.78), day);
        vec3 pale = mix(mix(u_bg, blue, 0.72), mix(paper, blue, 0.4), day);
        vec3 key = mix(u_bg * 0.3, blue * 0.2, day);
        vec3 sunCol = mix(vec3(0.80, 0.22, 0.13), u_a, 0.2) * mix(0.62, 1.0, day);

        // Sky: bare paper with a dark wiped band at the top and a warm one on the horizon.
        vec3 sky = mix(paper, mix(u_bg * 0.45, mid, day), pow(smoothstep(0.7, 1.0, uv.y), 1.3) * (1.0 - thin));
        sky = mix(sky, mix(sunCol, paper, 0.45), 0.5 * exp(-(uv.y - HORIZON) * 11.0) * (1.0 - thin * 2.0));
        vec2 sun = vec2(0.235 * u_res.x / u_res.y, HORIZON + 0.105);
        float disc = smoothstep(px, -px, length(p - sun - vec2(SLIP * 0.6, -SLIP * 0.4)) - 0.085);
        sky = mix(sky, sunCol, disc * (1.0 - thin * 1.6));
        // A far mountain on the horizon, snow left as bare paper.
        float dx = abs(p.x - 0.80 * u_res.x / u_res.y);
        float hill = HORIZON + 0.15 * pow(max(0.0, 1.0 - dx / 0.34), 1.7) - p.y;
        float snow = p.y - HORIZON - 0.098 + 0.022 * tri(p.x * 23.0) + 0.012 * tri(p.x * 61.0);
        vec3 hillCol = mix(mix(mid, deep, 0.5), foamCol, smoothstep(-px, px, snow));
        hillCol = mix(hillCol, mid, step(p.y, HORIZON)); // below the horizon: the far, flat sea
        sky = mix(sky, hillCol, smoothstep(-px, px, hill - SLIP * 0.5) * (1.0 - thin));
        sky = mix(sky, key, 1.0 - smoothstep(KEY_WIDTH * 0.7 - px, KEY_WIDTH * 0.7 + px, abs(hill)));

        float lean = 0.55 + 1.1 * (u_mouse.x - 0.5);
        vec3 col = vec3(0.0);
        float open = 1.0; // how much of this pixel is still unprinted
        for (int i = 0; i < LAYERS; i++) {
          if (open < 0.01) continue;
          float fi = float(i);
          float depth = fi / float(LAYERS - 1);
          float base = mix(0.11, HORIZON - 0.035, pow(depth, 0.8));
          float tilt = lean * (1.0 - 0.6 * depth);
          float x = p.x + tilt * (p.y - base);
          vec3 w = swell(x, depth, fi, t);
          float slope = (swell(x + SLOPE_STEP, depth, fi, t).x - w.x) / SLOPE_STEP;
          float steep = sqrt(slope * slope + (slope * tilt - 1.0) * (slope * tilt - 1.0));
          float edge = (base + w.x - p.y) / steep;         // distance inside the band's top edge
          float under = (base + w.y - p.y) / max(1.0, 0.6 * steep); // distance below the foam
          float slip = SLIP * (hash(vec2(fi, floor(u_seed))) - 0.35);

          float fill = smoothstep(-px, px, edge - slip);
          float foam = (1.0 - smoothstep(-px, px, under)) * step(0.02, w.z);
          // Body colour: wiped from pale under the crest to deep in the trough.
          // Body: one flat colour per band, wiped darker only toward the trough, and a second
          // flat block of deep blue cut to follow the back of the wave.
          float below = base + w.y - p.y;
          float rib = below / mix(0.015, 0.006, depth);
          vec3 body = mix(pale, mid, mod(fi, 2.0));
          body = mix(body, deep, 0.55 * smoothstep(0.02, mix(0.2, 0.05, depth), below) * (1.0 - thin * 2.0));
          float ribs = (1.0 - smoothstep(0.14, 0.14 + px / 0.01, abs(fract(rib) - 0.5))) * step(rib, 4.0) * step(1.0, rib);
          body = mix(body, deep, max(ribs, smoothstep(-px, px, below - mix(0.085, 0.03, depth) + slip)) * 0.85);
          body = mix(body, paper, thin);
          vec3 block = mix(body, foamCol, foam);

          // Spray: dots of bare paper thrown ahead of the big crests.
          vec2 cell = vec2((x + t * mix(0.05, 0.012, depth)) * 70.0, p.y * 70.0);
          float dot1 = step(0.82, hash(floor(cell) + fi)) * smoothstep(0.42, 0.42 - 70.0 * px, length(fract(cell) - 0.5) + 0.15 * hash(floor(cell)));
          float spray = dot1 * smoothstep(-0.075, -0.02, base + w.x - p.y) * step(edge, -KEY_WIDTH) * smoothstep(0.35, 0.8, w.z) * (1.0 - depth);
          float lineTop = 1.0 - smoothstep(KEY_WIDTH - px, KEY_WIDTH + px, abs(edge));
          float lineFoam = (1.0 - smoothstep(KEY_WIDTH * 0.7 - px, KEY_WIDTH * 0.7 + px, abs(under))) * step(0.02, w.z) * step(0.0, edge);
          float line = max(lineTop, lineFoam) * (1.0 - 0.5 * thin);
          float alpha = max(max(fill, line), spray);
          col += open * alpha * mix(mix(foamCol, block, fill), key, line);
          open *= 1.0 - alpha;
        }
        col += open * sky;
        col *= mix(0.78, 0.95, day) + mix(0.22, 0.05, day) * smoothstep(1.3, 0.3, length(uv - 0.5) * 1.5);
        gl_FragColor = vec4(col, 1.0);
      }
    `),
  });
})();
