"use strict";

// Turing coral: a living surface that grows spots, stripes and mazes.
// Technique: Gray-Scott reaction-diffusion run as a feedback simulation. Feed and kill rates
// vary slowly across the surface and over time, so regions drift between coral, maze and
// dividing spots and the pattern never settles. Shown as a wet, embossed material. The cursor
// seeds new growth.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "turing",
    name: "Turing coral",
    note: "Reaction-diffusion growth",
    family: "living",
    scale: 0.7,
    warmup: 90,
    create: kit.feedback({
      size: 320,
      steps: 10,
      init: `
        void main() {
          vec2 uv = gl_FragCoord.xy / u_sres;
          float spot = smoothstep(0.72, 0.78, noise(uv * 26.0 + u_seed));
          outColor = vec4(1.0, spot * 0.6, 0.0, 1.0);
        }`,
      sim: `
        void main() {
          vec2 uv = gl_FragCoord.xy / u_sres;
          vec2 c = texture(u_prev, uv).rg;
          vec2 lap = -c;
          lap += 0.2 * (texture(u_prev, uv + vec2(u_px.x, 0.0)).rg + texture(u_prev, uv - vec2(u_px.x, 0.0)).rg
                      + texture(u_prev, uv + vec2(0.0, u_px.y)).rg + texture(u_prev, uv - vec2(0.0, u_px.y)).rg);
          lap += 0.05 * (texture(u_prev, uv + u_px).rg + texture(u_prev, uv - u_px).rg
                       + texture(u_prev, uv + vec2(u_px.x, -u_px.y)).rg + texture(u_prev, uv + vec2(-u_px.x, u_px.y)).rg);
          // Regimes drift: coral, maze and mitosis live side by side and trade places.
          float zone = fbm(uv * 2.2 + vec2(u_time * 0.006, -u_time * 0.004));
          // The ranges stay inside the band where structure survives: lower kill fills solid.
          float feed = mix(0.030, 0.046, zone);
          float kill = mix(0.0595, 0.0640, smoothstep(0.2, 0.8, fbm(uv * 1.7 + 7.0 - u_time * 0.005)));
          float reaction = c.r * c.g * c.g;
          float a = c.r + (1.0 * lap.r - reaction + feed * (1.0 - c.r));
          float b = c.g + (0.5 * lap.g + reaction - (kill + feed) * c.g);
          // The cursor seeds growth; so does a faint random rain, so nothing ever dies out.
          vec2 aspect = vec2(u_sres.x / u_sres.y, 1.0);
          float touch = smoothstep(0.035, 0.0, length((uv - u_mouse) * aspect)) * step(0.02, length(u_mvel));
          float rain = step(0.99992, hash(gl_FragCoord.xy + u_frame * 1.37));
          b = max(b, 0.5 * touch + 0.55 * rain);
          outColor = vec4(clamp(a, 0.0, 1.0), clamp(b, 0.0, 1.0), 0.0, 1.0);
        }`,
      display: `
        float height(vec2 uv) { return texture(u_state, uv).g; }
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          float h = height(uv);
          vec2 e = u_px * 1.5;
          vec3 normal = normalize(vec3(height(uv - vec2(e.x, 0.0)) - height(uv + vec2(e.x, 0.0)),
                                       height(uv - vec2(0.0, e.y)) - height(uv + vec2(0.0, e.y)), 0.16));
          vec2 lamp = u_mouse - uv;
          vec3 light = normalize(vec3(lamp * 1.4 + vec2(0.2, 0.35), 0.75));
          float diffuse = max(dot(normal, light), 0.0);
          float spec = pow(max(dot(normal, normalize(light + vec3(0.0, 0.0, 1.0))), 0.0), 36.0);
          float body = smoothstep(0.08, 0.34, h);
          vec3 flesh = mix(u_a * 0.55, u_b * 0.62, smoothstep(0.2, 0.42, h));
          vec3 col = mix(u_bg * 0.55, flesh * (0.28 + 0.62 * diffuse), body);
          // A thin glowing rim where the colony meets open water.
          float rim = smoothstep(0.05, 0.14, h) * (1.0 - smoothstep(0.14, 0.26, h));
          col += u_a * rim * (0.16 + 0.3 * u_pulse + 0.12 * u_act);
          col += vec3(0.9, 0.97, 1.0) * spec * body * 0.22;
          col *= 0.6 + 0.4 * smoothstep(1.2, 0.3, length(uv - 0.5) * 1.5);
          outColor = vec4(col, 1.0);
        }`,
    }),
  });
})();
