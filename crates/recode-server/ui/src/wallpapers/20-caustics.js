"use strict";

// Caustics: looking down into a shallow tiled pool at night.
// Technique: the water surface is a sum of travelling waves (wind) plus a real 2D wave-equation
// simulation (the cursor's touch and the turn-end drop). From the surface slope the tile floor
// is looked up through the refracted ray, so the grout lines bend. From the surface curvature
// (the Hessian) the focusing of light on the floor is computed exactly: brightness is one over
// the area a bundle of rays is squeezed into, |det(I + depth * H)|. It is evaluated at three
// depths for red, green and blue, which gives the faint colour fringes real caustics have.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "caustics",
    name: "Caustics",
    note: "Night pool, light on tiles",
    family: "optics",
    scale: 0.62,
    warmup: 20,
    create: kit.feedback({
      size: 320,
      steps: 2,
      wrap: "clamp",
      sim: `
        const float WAVE_SPEED = 1.5;    // below 2.0 keeps the explicit scheme stable
        const float VELOCITY_KEEP = 0.994;
        const float HEIGHT_KEEP = 0.9985;
        const float TOUCH_RADIUS = 0.065;
        const float SMOOTHING = 0.03;     // short ripples die first, as they do in water
        void main() {
          vec2 uv = gl_FragCoord.xy / u_sres;
          vec4 c = texture(u_prev, uv);
          float around = texture(u_prev, uv + vec2(u_px.x, 0.0)).r + texture(u_prev, uv - vec2(u_px.x, 0.0)).r
                       + texture(u_prev, uv + vec2(0.0, u_px.y)).r + texture(u_prev, uv - vec2(0.0, u_px.y)).r;
          float velocity = (c.g + (around * 0.25 - c.r) * WAVE_SPEED) * VELOCITY_KEEP;
          float height = mix(c.r, around * 0.25, SMOOTHING) * HEIGHT_KEEP + velocity;
          vec2 aspect = vec2(u_sres.x / u_sres.y, 1.0);
          // A finger: the surface is pressed down where the cursor moves through it.
          float finger = smoothstep(TOUCH_RADIUS, 0.0, length((uv - u_mouse) * aspect));
          height -= finger * min(length(u_mvel), 1.2) * 0.065;
          // Turn end: one drop falls somewhere in the pool.
          vec2 drop = vec2(hash(vec2(floor(u_time * 0.7), u_seed)), hash(vec2(u_seed, floor(u_time * 0.7))));
          height -= smoothstep(0.05, 0.0, length((uv - (0.15 + 0.7 * drop)) * aspect)) * smoothstep(0.7, 1.0, u_pulse) * 0.3;
          outColor = vec4(clamp(height, -2.0, 2.0), clamp(velocity, -2.0, 2.0), 0.0, 1.0);
        }`,
      display: `
        const float TILES = 25.0;          // tiles across the height of the view
        const float GRID_TURN = 0.31;      // the pool is seen a little off its axis (radians)
        const float REFRACTION = 0.16;     // how far a sloped surface shifts the floor under it
        const float FOCUS = 0.9;          // how strongly curvature gathers light, per unit depth
        const float RIPPLE_SLOPE = 0.018;  // simulated ripple height to surface slope
        const float RIPPLE_FOCUS = 0.7;    // ripples bend the view more than they gather light
        const float LANE_COLUMN = 9.0;     // which tile column carries the dark lane line
        const int WIND_WAVES = 6;
        const int SOLVE_STEPS = 2;
        float lum(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }
        float ripple(vec2 uv) { return texture(u_state, uv).r; }
        float gather(float depth, vec3 hess) {
          float det = (1.0 + depth * hess.x) * (1.0 + depth * hess.y) - depth * depth * hess.z * hess.z;
          return 1.0 / (abs(det) + 0.16);
        }
        // Slope and curvature (xx, yy, xy) of the wind-driven surface: a sum of travelling waves.
        void windWaves(vec2 w, float t, float wind, out vec2 grad, out vec3 hess) {
          grad = vec2(0.0);
          hess = vec3(0.0);
          float k = 10.0;
          for (int i = 0; i < WIND_WAVES; i++) {
            float fi = float(i);
            float angle = fi * 2.399 + u_seed;
            vec2 dir = vec2(cos(angle), sin(angle));
            float slope = 0.05 * wind / pow(k / 10.0, 0.35 - 0.2 * u_act);
            float phase = dot(dir, w) * k + t * sqrt(k) * 0.75 + fi * 1.7;
            float s = sin(phase), c = cos(phase);
            grad += slope * dir * c;
            hess -= slope * k * s * vec3(dir.x * dir.x, dir.y * dir.y, dir.x * dir.y);
            k *= 1.31;
          }
        }
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          vec2 p = vec2(uv.x * u_res.x / u_res.y, uv.y);
          float t = u_time;
          float wind = 0.5 + 1.0 * u_act;
          // The floor slopes away: shallow at the lower left, the deep end at the upper right.
          float depth = 0.5 + 0.75 * smoothstep(0.0, 1.0, 0.4 * uv.x + 0.6 * uv.y);

          // Wind waves. The floor point under this pixel is lit by the surface point whose
          // refracted ray lands here, found by a few fixed-point steps of s = x - depth * grad(s).
          vec2 w = p + 0.16 * vec2(fbm(p * 1.3 + vec2(t * 0.05, 3.0)), fbm(p * 1.3 + vec2(7.0, -t * 0.04)));
          float focus = FOCUS * depth;
          vec2 grad;
          vec3 hess;
          vec2 source = w;
          for (int i = 0; i < SOLVE_STEPS; i++) {
            windWaves(source, t, wind, grad, hess);
            source = w - focus * grad;
          }
          windWaves(source, t, wind, grad, hess);
          // The simulated ripples from the finger and the drop.
          vec2 e = u_px;
          float h0 = ripple(uv);
          float hx1 = ripple(uv + vec2(e.x, 0.0)), hx0 = ripple(uv - vec2(e.x, 0.0));
          float hy1 = ripple(uv + vec2(0.0, e.y)), hy0 = ripple(uv - vec2(0.0, e.y));
          grad += RIPPLE_SLOPE * vec2(hx1 - hx0, hy1 - hy0) / (2.0 * e.y);
          float curve = RIPPLE_FOCUS * RIPPLE_SLOPE * (hx1 + hx0 + hy1 + hy0 - 4.0 * h0) / (e.y * e.y);
          hess.xy += 0.5 * curve;

          // Light gathered on the floor, at slightly different depths per colour.
          vec3 gathered = vec3(gather(focus * 0.93, hess), gather(focus, hess), gather(focus * 1.07, hess));
          vec3 caustic = gathered * gathered * 0.7;
          caustic = caustic / (1.0 + 0.16 * caustic);

          // The tiled floor, seen through the bent surface.
          float cs = cos(GRID_TURN), sn = sin(GRID_TURN);
          vec2 q = mat2(cs, -sn, sn, cs) * (p + depth * REFRACTION * grad) * TILES + 0.37;
          vec2 id = floor(q), f = fract(q);
          float edge = min(min(f.x, 1.0 - f.x), min(f.y, 1.0 - f.y));
          float tile = smoothstep(0.035, 0.09, edge);
          float day = smoothstep(0.35, 0.65, lum(u_bg));
          vec3 tint = mix(u_a, u_b, 0.5);
          float glazeShade = 0.8 + 0.4 * hash(id);
          vec3 ceramic = mix(u_bg * 1.4 + 0.035 + tint * 0.13, u_bg * 0.86 + tint * 0.10, day) * glazeShade;
          float lane = step(abs(id.x - LANE_COLUMN), 1.0);
          float odd = step(0.955, hash(id + 3.7));
          ceramic = mix(ceramic, mix(u_bg * 0.35 + u_b * 0.05, u_b * 0.55, day), lane);
          ceramic = mix(ceramic, ceramic * 0.5 + u_a * mix(0.16, 0.45, day), odd * (1.0 - lane));
          vec3 grout = ceramic * mix(0.3, 0.62, day);
          vec3 ground = mix(grout, ceramic * (0.86 + 0.28 * smoothstep(0.0, 0.5, edge)), tile);

          // Light: a dim ambient plus the caustic network; then water in between swallows it.
          vec3 lightColour = mix(vec3(0.72, 0.93, 1.0), u_a, 0.3);
          float ambient = mix(0.46, 0.82, day);
          vec3 col = ground * (ambient + lightColour * caustic * mix(1.25, 0.38, day));
          float fog = 1.0 - exp(-1.5 * (depth - 0.42));
          vec3 deep = mix(u_bg * 0.6 + tint * 0.06, mix(u_bg, tint, 0.38) * 0.9, day);
          col = mix(col, deep + lightColour * caustic * mix(0.035, 0.05, day), fog * 0.78);
          // The surface itself: a glint where it tilts towards the lamp, and a dark dimple shadow.
          float glint = pow(max(0.0, 1.0 - 2.2 * length(grad - vec2(0.16, 0.22))), 6.0);
          col += lightColour * glint * mix(0.22, 0.3, day);
          col *= 0.5 + 0.5 * smoothstep(1.3, 0.25, length(uv - vec2(0.42, 0.45)) * 1.45);
          outColor = vec4(col, 1.0);
        }`,
    }),
  });
})();
