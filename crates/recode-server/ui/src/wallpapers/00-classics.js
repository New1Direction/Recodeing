"use strict";

// The four original wallpapers. Their shaders are unchanged; they only moved onto the shared
// scene runtime.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "aurora",
    name: "Aurora",
    note: "Slow curtains of light",
    family: "classic",
    create: kit.shader(`
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          vec2 p = vec2(uv.x * u_res.x / u_res.y, uv.y);
          float t = u_time * 0.12;
          vec3 col = u_bg * (0.55 + 0.25 * uv.y);
          for (int i = 0; i < 3; i++) {
            float fi = float(i);
            float wave = fbm(vec2(p.x * (1.1 + fi * 0.45) + t * (0.6 + fi * 0.25), fi * 3.7 + t * 0.4));
            float center = 0.42 + fi * 0.13 + (wave - 0.5) * (0.42 + u_act * 0.2);
            float band = smoothstep(0.34, 0.0, abs(uv.y - center));
            float streak = 0.55 + 0.45 * noise(vec2(p.x * 22.0 + fi * 9.0, t * 3.0));
            vec3 tint = mix(u_a, u_b, fi * 0.5 + 0.25 * sin(t + fi));
            col += tint * band * band * streak * (0.42 + 0.3 * u_act + 0.4 * u_pulse);
          }
          float stars = step(0.9985, hash(floor(gl_FragCoord.xy / 2.0)));
          col += stars * 0.22 * (0.5 + 0.5 * sin(u_time * 2.0 + uv.x * 40.0)) * uv.y;
          gl_FragColor = vec4(col, 1.0);
        }`),
  });

  register({
    id: "tide",
    name: "Tide",
    note: "Folding ink currents",
    family: "classic",
    create: kit.shader(`
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          vec2 p = (gl_FragCoord.xy - 0.5 * u_res) / u_res.y * 2.2;
          float t = u_time * 0.1;
          vec2 q = vec2(fbm(p + t), fbm(p + vec2(5.2, 1.3) - t));
          vec2 r = vec2(fbm(p + 3.5 * q + vec2(1.7, 9.2) + t * 0.7),
                        fbm(p + 3.5 * q + vec2(8.3, 2.8) - t * 0.5));
          float f = fbm(p + (3.0 + u_act * 1.5) * r);
          vec3 col = mix(u_bg * 0.6, u_a * 0.6, clamp(f * f * 2.4, 0.0, 1.0));
          col = mix(col, u_b * 0.7, clamp(length(q) * 0.55, 0.0, 1.0));
          col += u_a * pow(clamp(r.x, 0.0, 1.0), 4.0) * (0.25 + 0.45 * u_pulse);
          col *= 0.65 + 0.35 * smoothstep(1.3, 0.2, length(uv - 0.5));
          gl_FragColor = vec4(col, 1.0);
        }`),
  });

  register({
    id: "embers",
    name: "Embers",
    note: "Sparks rising from below",
    family: "classic",
    create: kit.shader(`
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          float aspect = u_res.x / u_res.y;
          vec3 col = u_bg * (0.5 + 0.3 * (1.0 - uv.y));
          float glow = fbm(vec2(uv.x * 3.0 * aspect, u_time * 0.15)) * (1.0 - uv.y);
          col += u_a * glow * glow * (0.5 + 0.5 * u_act);
          for (int layer = 0; layer < 3; layer++) {
            float fl = float(layer);
            float scale = 9.0 + fl * 7.0;
            vec2 g = vec2(uv.x * aspect, uv.y) * scale;
            g.y -= u_time * (0.25 + fl * 0.14) * (0.6 + u_act);
            vec2 cell = floor(g);
            vec2 local = fract(g) - 0.5;
            float seed = hash(cell + fl * 17.0);
            // Scatter each spark inside its cell so no grid shows through.
            local -= (vec2(hash(cell + 3.1), hash(cell + 7.7)) - 0.5) * 0.7;
            local.x += 0.18 * sin(u_time * (0.6 + seed) + seed * 6.28);
            float alive = step(0.78 - 0.2 * u_act, seed);
            float size = 0.05 + 0.06 * hash(cell + 1.9);
            float spark = alive * smoothstep(size, 0.0, length(local));
            float fade = smoothstep(1.0, 0.1, uv.y);
            col += mix(u_a, u_b, seed * 0.35) * spark * fade * (0.9 + 0.7 * u_pulse);
          }
          gl_FragColor = vec4(col, 1.0);
        }`),
  });

  register({
    id: "lattice",
    name: "Lattice",
    note: "A grid that breathes with the work",
    family: "classic",
    create: kit.shader(`
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          vec2 p = (gl_FragCoord.xy - 0.5 * u_res) / u_res.y;
          float t = u_time * 0.2;
          float depth = 1.0 / (abs(p.y + 0.18) + 0.12);
          vec2 plane = vec2(p.x * depth, depth + t * (1.0 + u_act * 2.0));
          vec2 grid = abs(fract(plane) - 0.5);
          float line = smoothstep(0.011 * depth, 0.0, min(grid.x, grid.y));
          float haze = smoothstep(6.0, 0.9, depth);
          vec3 col = u_bg * (0.5 + 0.2 * uv.y);
          col += mix(u_b, u_a, 0.5 + 0.5 * sin(plane.y * 0.6)) * line * haze * (0.7 + 0.4 * u_act);
          float ripple = sin(length(plane - vec2(0.0, t * 3.0)) * 1.4 - u_time * 2.0);
          col += u_a * line * haze * max(ripple, 0.0) * u_pulse;
          col += u_a * 0.12 * smoothstep(0.5, 0.0, abs(p.y + 0.18));
          gl_FragColor = vec4(col, 1.0);
        }`),
  });
})();
