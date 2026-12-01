"use strict";

// Glyph weather: a valley with weather passing over it, drawn only in character cells.
// Technique: the screen is a 30-row text grid. For each cell a small world model is sampled:
// two ridgelines, a drifting cloud-density field with a front that thickens and thins, rain
// released under thick cloud and carried on the wind, mist in the hollows, a sun and moon on a
// slow arc. One glyph is then chosen for the cell by what is there, how dense it is and which
// way it moves: slashes follow slope and wind, dots and colons are haze, shaded blocks are
// cloud mass (shaped per quarter cell at its edges). Glyphs are drawn as strokes in the shader,
// so no font is involved.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "glyph-weather",
    name: "Glyph weather",
    note: "A valley's weather in text",
    family: "world",
    scale: 0.58,
    fps: 20,
    create: kit.shader(`
      const float ROWS = 30.0;          // text rows on screen; cells are twice as tall as wide
      const float CLOUD_BASE = 17.0;    // row where the cloud deck begins
      const float LAND_ROWS = 11.0;     // the near ground and its pines never rise above this row
      const float RIDGE_ROWS = 17.0;    // nor the far ridge above this one
      const float STROKE = 0.62;        // glyph stroke half-width, in 1/16 of a cell height
      const float DOT = 1.0, COLON = 2.0, COMMA = 3.0, TICK = 4.0, TICKS = 5.0, DASH = 6.0, TILDE = 7.0, EQUALS = 8.0,
        UNDER = 9.0, SLASH = 10.0, BACK = 11.0, BAR = 12.0, CARET = 13.0, STAR = 14.0, PLUS = 15.0, RING = 16.0, MOON = 17.0,
        SHADE1 = 18.0, SHADE2 = 19.0, SHADE3 = 20.0;

      float seg(vec2 p, vec2 a, vec2 b) {
        vec2 pa = p - a, ba = b - a;
        return length(pa - ba * clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0));
      }
      // Coverage of glyph "id" at f (0..1 in the cell). The cell is 8 x 16 font units.
      float glyph(float id, vec2 f, float aa) {
        vec2 p = f * vec2(8.0, 16.0);
        if (id < 0.5) return 0.0;
        if (id > 17.5) {
          // Shaded blocks: 25%, 50% and 75% patterns of 2 x 2 unit squares.
          vec2 q = mod(floor(p * 0.5), 2.0);
          if (id < 18.5) return step(q.x + q.y, 0.5);
          if (id < 19.5) return step(abs(q.x - q.y), 0.5);
          return 1.0 - step(1.5, q.x + q.y);
        }
        float d = 99.0;
        if (id < 1.5) d = length(p - vec2(4.0, 3.0)) - 0.35;
        else if (id < 2.5) d = min(length(p - vec2(4.0, 4.0)), length(p - vec2(4.0, 10.0))) - 0.35;
        else if (id < 3.5) d = seg(p, vec2(4.6, 4.2), vec2(3.3, 1.4));
        else if (id < 4.5) d = seg(p, vec2(4.0, 13.2), vec2(4.0, 10.6));
        else if (id < 5.5) d = min(seg(p, vec2(2.7, 13.2), vec2(2.7, 10.6)), seg(p, vec2(5.3, 13.2), vec2(5.3, 10.6)));
        else if (id < 6.5) d = seg(p, vec2(1.5, 8.0), vec2(6.5, 8.0));
        else if (id < 7.5) d = abs(p.y - 8.0 - 1.3 * sin((p.x - 1.0) * 1.05)) * 0.6 + max(abs(p.x - 4.0) - 3.0, 0.0);
        else if (id < 8.5) d = min(seg(p, vec2(1.5, 6.2), vec2(6.5, 6.2)), seg(p, vec2(1.5, 9.8), vec2(6.5, 9.8)));
        else if (id < 9.5) d = seg(p, vec2(0.6, 2.0), vec2(7.4, 2.0));
        else if (id < 10.5) d = seg(p, vec2(6.7, 13.6), vec2(1.3, 2.4));
        else if (id < 11.5) d = seg(p, vec2(1.3, 13.6), vec2(6.7, 2.4));
        else if (id < 12.5) d = seg(p, vec2(4.0, 14.0), vec2(4.0, 2.0));
        else if (id < 13.5) d = min(seg(p, vec2(1.5, 8.0), vec2(4.0, 12.6)), seg(p, vec2(6.5, 8.0), vec2(4.0, 12.6)));
        else if (id < 14.5) d = min(seg(p, vec2(1.6, 8.0), vec2(6.4, 8.0)), min(seg(p, vec2(2.5, 5.2), vec2(5.5, 10.8)), seg(p, vec2(2.5, 10.8), vec2(5.5, 5.2))));
        else if (id < 15.5) d = min(seg(p, vec2(1.6, 8.0), vec2(6.4, 8.0)), seg(p, vec2(4.0, 5.0), vec2(4.0, 11.0)));
        else {
          d = abs(length((p - vec2(4.0, 8.0)) / vec2(2.5, 4.6)) - 1.0) * 2.5;
          if (id > 16.5) d = max(d, 4.6 - p.x);   // a crescent: only the right limb
        }
        return smoothstep(STROKE + aa, STROKE - aa, d);
      }

      float nearGround(float x) { return 3.0 + 4.2 * noise(vec2(x * 0.045, u_seed)) + 0.6 * noise(vec2(x * 0.17, u_seed + 3.0)); }
      // Which glyph draws a stepped skyline at row y, given this column's height and its neighbours'.
      float outline(float y, float h, float hl, float hr, float level) {
        if (y == h) return hl < h && hr < h ? CARET : (hr > h ? SLASH : (hl > h ? BACK : level));
        return hl < y ? SLASH : (hr < y ? BACK : 0.0);
      }
      float farRidge(float x) {
        float n = 1.0 - abs(2.0 * noise(vec2(x * 0.028, u_seed + 9.0)) - 1.0);
        return 8.0 + 7.5 * n * sqrt(n) + 0.5 * noise(vec2(x * 0.21, u_seed + 14.0));
      }
      // Cloud density at a point given in cells, 0..1. "storm" thickens the whole deck.
      float cloudAt(vec2 p, float storm) {
        vec2 q = vec2((p.x + u_time * 1.1) * 0.036, p.y * 0.085 + u_time * 0.008);
        float n = 0.62 * noise(q) + 0.38 * noise(q * 2.3 + 7.0);
        float front = 0.42 + 0.4 * noise(vec2((p.x + u_time * 0.7) * 0.011, 5.0 + u_time * 0.004)) + 0.3 * storm;
        return clamp((n - 0.72 + 0.42 * front) * 5.0, 0.0, 1.0) * smoothstep(CLOUD_BASE - 2.0, CLOUD_BASE + 3.0, p.y);
      }

      void main() {
        float cellH = u_res.y / ROWS, cellW = cellH * 0.5;
        vec2 grid = gl_FragCoord.xy / vec2(cellW, cellH);
        vec2 cell = floor(grid), f = fract(grid);
        float cols = u_res.x / cellW, aa = 0.75 * 16.0 / cellH;
        float sx = cell.x - floor(cols * 0.5), y = cell.y;
        float storm = smoothstep(0.15, 0.9, u_act);
        float phase = u_time * 0.012 + u_seed;
        float day = smoothstep(-0.2, 0.3, sin(phase)), night = 1.0 - day;

        // The cursor is a gust: it shoves the air (cloud, rain, mist) aside and bends what grows.
        vec2 dm = (cell + 0.5 - u_mouse * vec2(cols, ROWS)) * vec2(0.5, 1.0);
        float gust = exp(-dot(dm, dm) / 16.0);
        vec2 shove = gust * (2.4 * dm / (length(dm) + 0.6) + u_mvel * vec2(cols * 0.5, ROWS) * 0.1);
        vec2 air = vec2(sx, y) - shove * vec2(2.0, 1.0);
        float windy = step(0.45, max(u_act, gust * 0.9 + length(u_mvel) * gust));

        // Ground: the view travels slowly along the valley, a whole cell at a time.
        float X = sx + floor(u_time * 0.05), XF = sx + floor(u_time * 0.02) + 400.0;
        // Each band of rows only works out what can appear in it; most of the sky skips the land.
        float gh = -9.0, gl = -9.0, gr = -9.0, rh = -9.0;
        if (y < LAND_ROWS) { gh = floor(nearGround(X)); gl = floor(nearGround(X - 1.0)); gr = floor(nearGround(X + 1.0)); }
        if (y < RIDGE_ROWS) rh = floor(farRidge(XF));

        float id = 0.0, level = 0.0, sky = 0.0;   // glyph, brightness, 0 = land colour / 1 = sky colour
        float quarter = 1.0;                      // mask for quarter-cell cloud edges

        // Back to front. Stars, then sun and moon.
        float h = hash(cell + u_seed);
        if (h > 0.986 && y > rh + 1.0) { id = h > 0.996 ? STAR : (h > 0.991 ? PLUS : DOT); level = night * (0.4 + 0.3 * sin(u_time * 2.0 + h * 300.0)); sky = 1.0; }
        // Wind made visible: short runs of dashes and tildes sliding over the land in clear air.
        float streak = y < CLOUD_BASE + 1.0 ? noise(vec2((air.x + u_time * 3.0) * 0.15, air.y * 1.7 + 20.0)) : 0.0;
        if (streak > 0.8 - 0.1 * storm - 0.3 * gust && y > gh + 2.0 && y < CLOUD_BASE + 1.0) {
          id = fract(streak * 31.0) > 0.5 ? TILDE : DASH; level = 0.3 + 0.2 * storm + 0.4 * gust; sky = 1.0;
        }
        vec2 sun = floor(vec2(-cos(phase) * cols * 0.4, 12.0 + 15.0 * sin(phase)));
        vec2 ds = vec2(sx, y) - sun, dn = vec2(sx, y) + vec2(sun.x, sun.y - 24.0);
        if (abs(ds.x) <= 2.0 && abs(ds.y) <= 1.0) {
          float ray = abs(ds.y) < 0.5 ? (abs(ds.x) < 0.5 ? RING : (abs(ds.x) > 1.5 ? DASH : 0.0))
                                      : (abs(ds.x) < 0.5 ? BAR : (abs(ds.x) < 1.5 ? (ds.x * ds.y > 0.0 ? SLASH : BACK) : 0.0));
          if (ray > 0.0) { id = ray; level = abs(ds.x) + abs(ds.y) < 0.5 ? 1.0 : 0.55; sky = 0.0; }
        }
        if (dn == vec2(0.0)) { id = MOON; level = 0.9; sky = 1.0; }

        // Far ridge: an outline whose glyphs follow its slope.
        if (y <= rh) {
          float line = outline(y, rh, floor(farRidge(XF - 1.0)), floor(farRidge(XF + 1.0)), DASH);
          id = line > 0.0 ? line : (hash(vec2(XF, y)) > 0.93 ? DOT : 0.0);
          level = line > 0.0 ? 0.5 : 0.18; sky = 0.0;
        }
        // Mist pooling above the ground when the air is calm.
        float mist = y >= LAND_ROWS ? 0.0 : noise(vec2((air.x + u_time * 0.4) * 0.09, air.y * 0.6)) * exp(-max(y - gh - 1.0, 0.0) / 2.5) * (1.0 - 0.75 * storm) * (0.55 + 0.45 * night);
        if (mist > 0.4) { id = mist > 0.56 ? COLON : DOT; level = 0.34; sky = 1.0; }

        // Cloud: dots and colons for thin haze, shaded blocks for mass, cut per quarter cell.
        float c = 0.0, cq = 0.0;
        if (y > CLOUD_BASE - 3.0) { c = cloudAt(air + 0.5, storm); cq = cloudAt(air + 0.25 + 0.5 * floor(f * 2.0), storm); }
        // Rain falls from thick cloud along the wind; under a gust or a storm it slants.
        float lean = windy;
        float lane = floor(air.x - lean * air.y + 0.5);
        float above = y < CLOUD_BASE + 3.0 ? cloudAt(vec2(lane + lean * (CLOUD_BASE + 2.5), CLOUD_BASE + 2.5), storm) : 0.0;
        float rain = smoothstep(0.3, 0.75, above) * (0.3 + 0.7 * storm);
        float fall = (air.y + u_time * 8.0) / 7.0 + hash(vec2(lane, 1.0)) * 9.0;
        if (rain > 0.0 && y > gh && y < CLOUD_BASE + 3.0 && hash(vec2(lane, floor(fall))) < rain * 0.6 && fract(fall) < 0.42) {
          id = lean > 0.5 ? SLASH : BAR; level = 0.42 + 0.2 * storm; sky = 1.0;
        }
        if (c > 0.1) {
          sky = 1.0;
          float flash = u_pulse * exp(-abs(sx - floor((hash(vec2(floor(u_time * 0.7), u_seed)) - 0.5) * cols * 0.7)) / 18.0);
          if (c < 0.24) { id = mod(cell.x + cell.y, 2.0) < 1.0 ? DOT : 0.0; level = 0.4; }
          else if (c < 0.38) { id = COLON; level = 0.42; }
          else {
            // Billows: the deck is lighter where it heaps up and darker in the troughs between.
            float heap = noise(vec2((air.x + u_time * 1.1) * 0.11, air.y * 0.3 - u_time * 0.02));
            id = c < 0.55 || heap < 0.36 ? SHADE1 : (heap < 0.7 ? SHADE2 : SHADE3);
            level = 0.24 + 0.12 * day + 0.12 * heap;
            quarter = step(0.38, cq);
          }
          level += flash * 0.7;
        }
        // Lightning: one jagged stroke from the deck to the ground when a turn ends.
        if (u_pulse > 0.05 && y > gh && y < CLOUD_BASE + 2.0) {
          float strike = floor(u_time * 0.7);
          float bolt = floor((hash(vec2(strike, u_seed)) - 0.5) * cols * 0.7);
          float here = bolt + floor(5.0 * noise(vec2(y * 0.55, strike)) - 2.5), up = bolt + floor(5.0 * noise(vec2((y + 1.0) * 0.55, strike)) - 2.5);
          if (sx == here) { id = up > here ? SLASH : (up < here ? BACK : BAR); level = u_pulse * 1.2; sky = 0.0; quarter = 1.0; }
        }

        // Near ground, in front of everything: its surface line, soil, grass and pines.
        if (y <= gh + 3.0) {
          float pine = step(0.9, hash(vec2(X, u_seed + 7.0))), pineL = step(0.9, hash(vec2(X - 1.0, u_seed + 7.0))), pineR = step(0.9, hash(vec2(X + 1.0, u_seed + 7.0)));
          float land = 0.0;
          if (y < gh) {
            float s = hash(vec2(X, y)), wall = outline(y, gh, gl, gr, 0.0);
            land = wall > 0.0 ? wall : (s > 0.88 ? DOT : (s > 0.85 ? COLON : -1.0)); level = wall > 0.0 ? 0.85 : 0.3;
          }
          else if (y == gh) { land = outline(y, gh, gl, gr, UNDER); level = 0.85; }
          else if (pine > 0.5) { land = y == gh + 3.0 ? CARET : BAR; level = 0.6; }
          else if (pineR > 0.5 && y == gr + 2.0) { land = SLASH; level = 0.6; }
          else if (pineL > 0.5 && y == gl + 2.0) { land = BACK; level = 0.6; }
          else if (y == gh + 1.0) {
            float tuft = hash(vec2(X, 3.0));
            float bent = step(0.55, noise(vec2(X * 0.13 + u_time * 1.6, 2.0)) + 0.5 * storm + gust);
            float splash = step(hash(vec2(X, floor(u_time * 5.0))), rain * 0.35);
            if (splash > 0.5) { land = DOT; level = 0.5; }
            else if (tuft > 0.5) { land = bent > 0.5 ? COMMA : (tuft > 0.78 ? TICKS : TICK); level = 0.5; }
          }
          if (land != 0.0) { id = max(land, 0.0); sky = 0.0; quarter = 1.0; level *= 0.62 + 0.38 * day; }
        }

        float ink = glyph(id, f, aa) * quarter * clamp(level, 0.0, 1.0);
        vec3 tone = mix(u_a, u_b, sky);
        gl_FragColor = vec4(mix(u_bg, tone, ink), 1.0);
      }
    `),
  });
})();
