"use strict";

// Voxel isle: a tiny island diorama at night, cut out of the sea as a square block.
// Technique: every pixel sends one parallel (isometric) ray through a 40 x 16 x 40 voxel grid
// with a 3D DDA walk. The world is a function, not stored data: a seeded height map gives
// seabed, beach, grass and rock; trees, houses and a lighthouse are placed on coarse lattices
// so each lookup only tests one candidate. A second short walk toward the moon gives the long
// shadows, four neighbour lookups give contact shading, and the lighthouse beam is a line in
// space whose distance to the view ray is solved directly. Drawn on a low fixed grid so the
// voxels stay crisp.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "voxel-isle",
    name: "Voxel isle",
    note: "Island diorama, lighthouse turning",
    family: "world",
    fixedHeight: 250,
    pixelated: true,
    create: kit.shader(`
      const float N = 40.0;            // island block is N x N voxels
      const float TOP = 16.0;          // tallest thing in the grid
      const float SEA = 4.0;           // water surface height
      const int STEPS = 100;           // longest walk through the grid
      const float SHADOW_STEPS = 28.0;
      const float VIEW = 40.0;         // world units across the screen height
      const float BEAM_REACH = 30.0;   // length of the lighthouse beam, in voxels
      const vec3 WARM = vec3(1.0, 0.72, 0.36);   // lamp and window light
      const vec3 MOON_DIR = vec3(-0.53, 0.42, 0.74);

      float g_h;       // terrain height of the column last looked up by map()
      vec2 g_tower;    // column the lighthouse stands on

      float terrain(vec2 c) {
        vec2 q = (c + 0.5 - 0.5 * N) / (0.56 * N);
        float coast = length(q * vec2(1.0, 1.12)) + 0.55 * (noise(c * 0.1 + u_seed * 7.3) - 0.5);
        float land = smoothstep(1.0, 0.1, coast);
        float h = 1.5 + 2.2 * land + 12.0 * land * land * (0.4 + 0.9 * noise(c * 0.21 + u_seed * 3.1 + 40.0));
        vec2 d = c - g_tower;
        if (dot(d, d) < 7.0) h = SEA + 2.0;   // a flat rock for the lighthouse
        return floor(h);
      }
      // Houses sit one per 10 x 10 lot at most; returns wall 5, roof 6, window 7.
      vec2 houseCorner(vec2 lot) { return lot * 10.0 + 3.0 + floor(3.0 * vec2(hash(lot + 3.3 + u_seed), hash(lot + 8.1 + u_seed))); }
      bool hasHouse(vec2 lot) {
        vec2 mid = houseCorner(lot) + 1.0 - g_tower;
        return hash(lot + u_seed * 1.7) > 0.45 && dot(mid, mid) > 30.0;
      }
      float house(vec3 c) {
        vec2 lot = floor(c.xz / 10.0);
        if (!hasHouse(lot)) return 0.0;
        vec2 corner = houseCorner(lot);
        vec2 d = c.xz - corner;
        if (d.x < 0.0 || d.y < 0.0 || d.x > 2.0 || d.y > 2.0) return 0.0;
        float ground = terrain(corner + 1.0);
        if (ground <= SEA + 1.0 || ground > 11.0) return 0.0;
        float y = c.y - ground;
        if (y < 0.0) return 5.0;
        if (y < 2.0) return y < 1.0 && ((d.x == 1.0) ^^ (d.y == 1.0)) ? 7.0 : 5.0;
        if (y < 3.0 || (y < 4.0 && d.y == 1.0)) return 6.0;
        return 0.0;
      }
      // Trees: at most one per 5 x 5 plot; trunk 3, leaves 4.
      float tree(vec3 c) {
        vec2 plot = floor(c.xz / 5.0);
        if (hash(plot + u_seed * 2.3) < 0.22) return 0.0;
        vec2 base = plot * 5.0 + 1.0 + floor(3.0 * vec2(hash(plot + 1.7 + u_seed), hash(plot + 5.9 + u_seed)));
        vec2 d = abs(c.xz - base);
        if (d.x > 1.0 || d.y > 1.0) return 0.0;
        vec2 lot = floor(base / 10.0), fromHouse = abs(base - houseCorner(lot) - 1.0), fromTower = base - g_tower;
        if ((hasHouse(lot) && max(fromHouse.x, fromHouse.y) < 3.5) || dot(fromTower, fromTower) < 14.0) return 0.0;
        float ground = terrain(base);
        if (ground <= SEA + 1.0 || ground > 11.0) return 0.0;
        float y = c.y - ground, tall = floor(hash(plot + 9.9) * 2.0);
        if (y < 0.0) return 0.0;
        if (y < 2.0 + tall) return d.x + d.y < 0.5 ? 3.0 : 0.0;
        if (y < 5.0 + tall) return d.x + d.y <= 4.0 + tall - y ? 4.0 : 0.0;
        return 0.0;
      }
      // Lighthouse: tower 8, lamp 9, with a gallery ring under the lamp and a roof cap.
      float tower(vec3 c) {
        vec2 d = abs(c.xz - g_tower);
        float y = c.y - SEA - 2.0;
        if (y < 0.0 || max(d.x, d.y) > 1.0) return 0.0;
        if (d.x + d.y < 0.5) return y < 7.0 ? 8.0 : (y < 8.0 ? 9.0 : (y < 9.0 ? 6.0 : 0.0));
        return y >= 6.0 && y < 7.0 ? 8.0 : 0.0;
      }
      /** What fills voxel c: 0 air, 1 ground, 2 water, 3..9 things. */
      float map(vec3 c) {
        if (c.x < 0.0 || c.z < 0.0 || c.y < 0.0 || c.x >= N || c.z >= N || c.y >= TOP) return 0.0;
        g_h = terrain(c.xz);
        if (c.y < g_h) return 1.0;
        if (c.y < SEA) return 2.0;
        float m = tower(c);
        if (m > 0.0) return m;
        m = house(c);
        return m > 0.0 ? m : tree(c);
      }
      // 3D DDA: walk the grid one voxel boundary at a time until something solid is met.
      float trace(vec3 ro, vec3 rd, float limit, out vec3 cell, out vec3 normal, out float t) {
        vec3 inv = 1.0 / rd;
        vec3 a = -ro * inv, b = (vec3(N, TOP, N) - ro) * inv;
        vec3 near = min(a, b), far = max(a, b);
        float enter = max(max(near.x, near.y), near.z), leave = min(min(far.x, far.y), far.z);
        t = max(enter, 0.0) + 0.001;
        cell = floor(ro + rd * t);
        normal = vec3(0.0, 1.0, 0.0);
        if (leave <= t) return 0.0;
        vec3 stride = sign(rd), delta = abs(inv);
        vec3 side = (cell + max(stride, 0.0) - ro) * inv;
        normal = -stride * step(near.yzx, near.xyz) * step(near.zxy, near.xyz);
        for (int i = 0; i < STEPS; i++) {
          if (float(i) >= limit) break;
          float m = map(cell);
          if (m > 0.0) return m;
          vec3 mask = step(side.xyz, side.yzx) * step(side.xyz, side.zxy);
          t = min(min(side.x, side.y), side.z);
          if (t > leave) break;
          side += mask * delta;
          cell += mask * stride;
          normal = -mask * stride;
        }
        return 0.0;
      }

      void main() {
        float bearing = u_seed * 2.39;
        g_tower = floor(vec2(0.5 * N) + 0.38 * N * vec2(cos(bearing), sin(bearing)));
        // Parallel camera circling the block very slowly; the cursor leans it a few degrees.
        float az = 0.7 + u_time * 0.012 + (u_mouse.x - 0.5) * 0.16;
        float el = 0.58 + (u_mouse.y - 0.5) * 0.1;
        vec3 fwd = -vec3(cos(el) * cos(az), sin(el), cos(el) * sin(az));
        vec3 right = normalize(cross(fwd, vec3(0.0, 1.0, 0.0))), up = cross(right, fwd);
        vec2 s = (gl_FragCoord.xy - 0.5 * u_res) / u_res.y * VIEW;
        vec3 centre = vec3(0.5 * N, 5.0, 0.5 * N);
        vec3 rd = fwd + 1e-5;
        vec3 ro = centre + right * s.x + up * (s.y - 1.0) - fwd * 80.0;
        vec3 moon = normalize(MOON_DIR);
        float paper = step(0.5, dot(u_bg, vec3(0.2126, 0.7152, 0.0722)));

        vec3 lamp = vec3(g_tower.x + 0.5, SEA + 9.5, g_tower.y + 0.5);
        float sweep = u_time * 0.5;
        vec3 beam = normalize(vec3(cos(sweep), -0.13, sin(sweep)));

        vec3 cell, n;
        float t;
        float m = trace(ro, rd, float(STEPS), cell, n, t);
        vec3 col = u_bg * (0.82 + 0.18 * smoothstep(0.9, 0.2, length(s) / VIEW));
        float reach = 1e5;
        if (m > 0.0) {
          reach = t;
          float h = g_h;
          vec3 p = ro + rd * t, f = p - cell;
          float jitter = hash(cell.xz + cell.y * 17.0);
          vec3 albedo, glow = vec3(0.0);
          vec3 sand = mix(u_bg, vec3(0.86, 0.78, 0.6), 0.55), rock = mix(u_bg, vec3(0.62, 0.64, 0.72), 0.42);
          vec3 grass = mix(u_bg, mix(u_a, vec3(0.3, 0.55, 0.3), 0.35), 0.58);
          // Contact shading from the four voxels beside the face that was hit.
          vec3 tu = abs(n.yzx), tv = abs(n.zxy), over = cell + n;
          float fu = dot(f, tu), fv = dot(f, tv);
          vec4 beside = sign(vec4(map(over + tu), map(over - tu), map(over + tv), map(over - tv)));
          float shade = 1.0 - 0.42 * max(max(beside.x * smoothstep(0.35, 1.0, fu), beside.y * smoothstep(0.65, 0.0, fu)),
                                         max(beside.z * smoothstep(0.35, 1.0, fv), beside.w * smoothstep(0.65, 0.0, fv)));
          if (m < 1.5) {
            bool top = cell.y > h - 1.5;
            if (top && h <= SEA + 1.0) albedo = sand;
            else if (h >= 12.0 || !top) albedo = rock * (0.8 + 0.25 * step(0.5, fract(cell.y * 0.5)));
            else albedo = n.y > 0.5 || f.y > 0.72 ? grass : rock * 0.85;
          } else if (m < 2.5) {
            // Water: paler over the shallows, a moving line of foam along the shore, moon glints.
            float depth = SEA - h;
            albedo = mix(mix(u_bg * 1.25, u_b, 0.2), mix(sand, u_a, 0.3), 0.6 * exp(-depth * 0.8));
            if (n.y > 0.5) {
              float wash = 0.62 + 0.16 * sin(u_time * 1.3 + jitter * 6.0);
              float foam = max(max(beside.x * smoothstep(wash, 1.0, fu), beside.y * smoothstep(1.0 - wash, 0.0, fu)),
                               max(beside.z * smoothstep(wash, 1.0, fv), beside.w * smoothstep(1.0 - wash, 0.0, fv)));
              albedo = mix(albedo, vec3(0.8, 0.9, 0.95), 0.5 * foam);
              shade = 1.0;
              float glint = step(0.985 - 0.02 * u_act, hash(cell.xz + floor(u_time * 1.5 + jitter * 8.0)));
              glow += mix(u_b, vec3(1.0), 0.5) * glint * 0.35 * step(abs(f.z - 0.5), 0.12);
            } else albedo *= 0.7 + 0.3 * f.y;
          } else if (m < 3.5) albedo = mix(u_bg, vec3(0.5, 0.36, 0.25), 0.5);
          else if (m < 4.5) albedo = mix(u_bg, mix(u_a, vec3(0.2, 0.5, 0.3), 0.4), 0.62) * (0.8 + 0.4 * jitter);
          else if (m < 5.5) albedo = mix(u_bg, vec3(0.9, 0.86, 0.8), 0.55);
          else if (m < 6.5) albedo = mix(u_bg, mix(u_b, vec3(0.75, 0.35, 0.3), 0.5), 0.6);
          else if (m < 7.5) {
            // A window: lit or dark by its own slow clock; a turn ending lights them all at once.
            albedo = mix(u_bg, vec3(0.9, 0.86, 0.8), 0.55);
            vec2 w = abs(vec2(n.x != 0.0 ? f.z : f.x, f.y) - vec2(0.5, 0.55));
            float pane = step(w.x, 0.28) * step(w.y, 0.3) * step(abs(n.y), 0.5);
            float id = hash(cell.xz * 1.37 + 0.5);
            float on = step(0.62 - 0.4 * u_act, fract(id * 7.0 + floor(u_time * 0.05 + id * 5.0) * 0.37));
            on = max(on * (0.85 + 0.15 * sin(u_time * 9.0 + id * 40.0)), u_pulse * (0.7 + 0.3 * sin(u_time * 40.0 + id * 90.0)));
            glow += WARM * pane * (0.12 + on * (1.1 + 0.6 * u_pulse));
            albedo *= 1.0 - 0.6 * pane;
          } else if (m < 8.5) albedo = mix(u_bg, vec3(0.92, 0.9, 0.86), mix(0.62, 0.3, step(0.5, fract(cell.y / 3.0 + 0.2))));
          else { albedo = WARM; glow += WARM * 1.2; }
          albedo *= 0.92 + 0.16 * jitter;

          vec3 c2, n2;
          float t2;
          float lit = trace(p + n * 0.02, moon, SHADOW_STEPS, c2, n2, t2) > 0.0 ? 0.0 : 1.0;
          float sun = max(dot(n, moon), 0.0) * lit;
          vec3 moonlight = mix(u_b, vec3(0.8, 0.86, 1.0), 0.55);
          vec3 night = albedo * (0.3 + 0.12 * n.y) * shade + albedo * moonlight * sun * 1.15;
          vec3 day = albedo * (0.72 + 0.1 * n.y) * shade * (0.8 + 0.3 * sun);
          col = mix(night, day, paper);
          // The beam falls on whatever faces the lamp inside its cone.
          vec3 v = p - lamp;
          float along = dot(v, beam), off = length(v - beam * along);
          float spot = step(0.0, along) * smoothstep(1.2 + 0.2 * along, 0.3 + 0.05 * along, off) / (1.0 + 0.004 * along * along);
          col += albedo * WARM * spot * (0.25 + 0.75 * max(dot(n, -normalize(v)), 0.0)) * (1.0 - 0.6 * paper);
          col += glow * (1.0 - 0.45 * paper);
          // The far side sinks into the night.
          col = mix(col, u_bg, 0.85 * smoothstep(70.0, 108.0, t));
        }
        // Lighthouse beam in the air: closest approach between the view ray and the beam line.
        vec3 w0 = ro - lamp;
        float bd = dot(rd, beam), d0 = dot(rd, w0), e0 = dot(beam, w0);
        float sb = clamp((e0 - bd * d0) / max(1.0 - bd * bd, 1e-3), 0.0, BEAM_REACH);
        float tb = dot(lamp + beam * sb - ro, rd);
        float gap = length(ro + rd * tb - lamp - beam * sb);
        float width = 0.3 + 0.05 * sb;
        float fade = max(1.0 - sb / BEAM_REACH, 0.0);
        float shaft = exp(-gap * gap / (width * width)) * fade * sqrt(fade) * step(tb, reach + 0.5);
        vec2 lampOnScreen = vec2(dot(lamp - centre, right), dot(lamp - centre, up) + 1.0);
        float halo = exp(-dot(s - lampOnScreen, s - lampOnScreen) * 0.12);
        vec3 air = WARM * (0.5 * shaft + 0.3 * halo * (1.0 + u_pulse));
        col = mix(col + air, col * (1.0 - 0.35 * (shaft + halo)) + air * 0.4, paper);
        gl_FragColor = vec4(col, 1.0);
      }
    `),
  });
})();
