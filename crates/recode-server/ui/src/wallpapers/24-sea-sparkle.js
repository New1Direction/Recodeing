"use strict";

// Sea sparkle: a dark beach at night, seen from low above the waterline.
// Technique: swell is a train of crests laid out in perspective, arriving in sets; each crest
// breaks as it nears the sand and then runs up the beach as swash. Bioluminescent plankton
// flash when the water around them is sheared, so a feedback texture keeps a "glow" per point:
// it is charged where a crest is breaking, along the advancing swash edge and where the cursor
// drags through the water, and it fades over a couple of seconds. A second, slower channel
// leaves single sparks twinkling after the wave has gone.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  // Shared by the simulation (where the water is disturbed) and the picture.
  const SEA = `
    const float HORIZON = 0.64;        // screen height of the horizon
    const float SHORE = 0.23;          // resting screen height of the waterline
    const float CRESTS = 8.0;          // crests per unit of distance out to sea
    const float SWELL_SPEED = 0.04;    // distance a crest travels per second
    const float RUN_UP = 0.15;         // how far the biggest swash climbs the sand (screen heights)
    const float TAU = 6.2831853;
    float lum(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }
    float distanceAt(float y) { return 0.11 / max(HORIZON - y, 0.003); }
    // Waves come in sets: a few big ones, then a lull. Activity makes every set bigger.
    float setSize(float id) {
      float s = noise(vec2(id * 0.23, u_seed));
      return (0.28 + 0.72 * smoothstep(0.3, 0.72, s)) * (0.62 + 0.7 * u_act);
    }
    // Phase of the swell at a screen point: crest where fract() is 0.5; floor() names the wave.
    float swell(vec2 uv, float aspect, float y) {
      float z = distanceAt(y);
      float along = (uv.x - 0.5) * aspect * (0.6 + z);
      float moving = z + u_time * SWELL_SPEED;
      return CRESTS * moving + 1.1 * noise(vec2(along * 0.9, moving * 1.4)) + 0.3 * noise(vec2(along * 3.6 + 7.0, moving * 3.0)) + 0.5;
    }
    float restingShore(vec2 uv) { return SHORE + 0.06 * (uv.x - 0.5) + 0.012 * sin(uv.x * 5.0 + u_seed); }
    // Where the water's edge is now (x) and how far through its run this swash is (y, 0..1).
    vec2 waterline(vec2 uv, float aspect) {
      float rest = restingShore(uv);
      float arrive = swell(uv, aspect, rest) - 0.5;
      float run = fract(arrive);
      float reach = smoothstep(0.0, 0.2, run) * pow(1.0 - run, 1.5) * 1.9;
      float lobes = 0.65 + 0.7 * noise(vec2(uv.x * aspect * 3.0 + floor(arrive) * 9.1, 0.5));
      return vec2(rest - RUN_UP * setSize(floor(arrive)) * reach * lobes, run);
    }
  `;

  register({
    id: "sea-sparkle",
    name: "Sea sparkle",
    note: "Glowing surf on a night beach",
    family: "optics",
    scale: 0.6,
    warmup: 90,
    create: kit.feedback({
      size: 384,
      wrap: "clamp",
      sim: `${SEA}
        const float GLOW_FADE_PER_SECOND = 0.7;
        const float SPARK_FADE_PER_SECOND = 0.22;
        const float CHARGE_PER_SECOND = 7.0;
        void main() {
          vec2 uv = gl_FragCoord.xy / u_sres;
          float aspect = u_sres.x / u_sres.y;
          vec2 last = 0.6 * texture(u_prev, uv).rg + 0.2 * (texture(u_prev, uv + vec2(u_px.x, 0.0)).rg + texture(u_prev, uv - vec2(u_px.x, 0.0)).rg);
          float rest = restingShore(uv);
          vec2 edge = waterline(uv, aspect);
          float charge = 0.0;
          if (uv.y > rest && uv.y < HORIZON) {
            float phase = swell(uv, aspect, uv.y);
            float id = floor(phase), f = fract(phase);
            float crest = exp(-pow((f - 0.5) / 0.05, 2.0));
            float along = (uv.x - 0.5) * aspect * (0.6 + distanceAt(uv.y));
            float breaking = smoothstep(rest + 0.24, rest + 0.04, uv.y);
            // A wave does not break all at once: the break peels along the crest, ragged at its ends.
            float patches = smoothstep(0.42, 0.62, noise(vec2(along * 2.4 - u_time * 0.22, id * 3.1)) + 0.35 * (noise(vec2(along * 17.0, id * 7.7 + u_time * 0.4)) - 0.5));
            float whitecap = smoothstep(0.7, 0.9, noise(vec2(along * 2.5 + id * 5.0, id + u_time * 0.05)));
            float far = smoothstep(0.02, 0.2, HORIZON - uv.y);
            charge += crest * setSize(id) * (1.25 * breaking * patches + 0.3 * whitecap * far);
          }
          // The leading edge of the swash, while it is still climbing.
          float climbing = smoothstep(0.0, 0.04, edge.y) * smoothstep(0.42, 0.16, edge.y);
          charge += exp(-pow((uv.y - edge.x) / 0.009, 2.0)) * climbing * (0.5 + 0.8 * noise(vec2(uv.x * aspect * 40.0, u_time)));
          // A hand dragged through the water. Nearer water is bigger on screen.
          if (uv.y > edge.x && uv.y < HORIZON) {
            float reach = 0.03 + 0.16 * (HORIZON - u_mouse.y);
            vec2 d = (uv - u_mouse) * vec2(aspect, 2.4) / max(reach, 0.01);
            charge += smoothstep(1.0, 0.0, length(d)) * min(length(u_mvel) * 5.0, 2.0) * (0.5 + 0.5 * noise(uv * 90.0 + u_time * 3.0));
          }
          float glow = min(1.6, last.r * exp(-GLOW_FADE_PER_SECOND * u_dt) + charge * CHARGE_PER_SECOND * u_dt);
          float sparks = max(last.g * exp(-SPARK_FADE_PER_SECOND * u_dt), min(1.0, glow));
          outColor = vec4(glow, sparks, 0.0, 1.0);
        }`,
      display: `${SEA}
        const vec3 PLANKTON = vec3(0.10, 0.56, 1.0);
        const vec3 NIGHT_AIR = vec3(0.034, 0.062, 0.115);   // starlight scattered low over the sea
        vec3 nightSky(vec2 uv, float aspect, float day) {
          float up = (uv.y - HORIZON) / (1.0 - HORIZON);
          vec3 col = mix(u_bg * 0.95 + NIGHT_AIR, u_bg * 0.5 + NIGHT_AIR * 0.25, pow(up, 0.55));
          vec2 g = vec2(uv.x * aspect, uv.y) * 60.0;
          vec2 id = floor(g);
          float h = hash(id + u_seed);
          vec2 at = fract(g) - 0.5 - 0.7 * (vec2(hash(id + 1.7), hash(id + 3.1)) - 0.5);
          float star = step(0.84, h) * smoothstep(0.13, 0.0, length(at)) * (0.2 + 1.3 * pow(hash(id + 5.3), 3.0));
          star *= 0.7 + 0.3 * sin(u_time * (1.0 + 3.0 * hash(id + 8.8)) + h * 50.0);
          col += star * smoothstep(0.0, 0.25, up) * mix(vec3(0.85, 0.92, 1.0), vec3(1.0, 0.9, 0.78), hash(id + 2.2)) * (1.0 - day);
          return mix(col, u_bg * (0.9 + 0.1 * up), day);
        }
        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          float aspect = u_res.x / u_res.y;
          float day = smoothstep(0.35, 0.65, lum(u_bg));
          vec2 state = texture(u_state, uv).rg;
          vec3 glowColour = mix(PLANKTON, u_a, 0.18);
          vec3 horizonLight = mix(u_bg * 0.95 + NIGHT_AIR, u_bg * 0.82, day);
          vec3 col;
          float rest = restingShore(uv);
          vec2 edge = waterline(uv, aspect);
          // A low headland closes the horizon on the right.
          float land = HORIZON + 0.05 * smoothstep(0.52, 1.0, uv.x) * (0.55 + 0.6 * noise(vec2(uv.x * 9.0, 2.0)));
          if (uv.y >= HORIZON) {
            col = nightSky(uv, aspect, day);
            col = mix(col, mix(u_bg * 0.3, u_bg * 0.6, day), smoothstep(land + 0.002, land - 0.002, uv.y));
          } else if (uv.y > edge.x) {
            // Water: dark, lifting towards the sky's colour at the horizon; crests catch a little light.
            float phase = swell(uv, aspect, max(uv.y, rest));
            float id = floor(phase), f = fract(phase);
            float far = smoothstep(0.0, 0.16, HORIZON - uv.y);
            float size = setSize(id) * far;
            float graze = pow(clamp((uv.y - SHORE) / (HORIZON - SHORE), 0.0, 1.0), 2.5);
            vec3 deep = mix(u_bg * 0.5 + vec3(0.0, 0.01, 0.022), u_bg * 0.7 + PLANKTON * 0.06, day);
            col = mix(deep, horizonLight * 0.9, graze);
            float back = pow(0.5 + 0.5 * cos(TAU * (f - 0.56)), 5.0);
            float face = smoothstep(0.3, 0.47, f) * smoothstep(0.52, 0.47, f);
            col += horizonLight * mix(1.1, 0.22, day) * back * size;
            col *= 1.0 - 0.45 * face * size;
            float breaking = smoothstep(rest + 0.24, rest + 0.04, uv.y);
            float foam = exp(-pow((f - 0.5) / 0.06, 2.0)) * breaking * size * (0.4 + 0.6 * noise(vec2(uv.x * aspect * 50.0, id)));
            col += mix(vec3(0.07, 0.085, 0.1), vec3(0.2), day) * foam;
            // The thin sheet of swash over the sand lets the sand show through.
            float sheet = smoothstep(rest + 0.02, rest - 0.03, uv.y);
            col = mix(col, mix(u_bg * 0.62 + 0.012, u_bg * 0.8, day), 0.55 * sheet);
          } else {
            // Sand: dry and grainy near the eye, dark and mirror-wet where the swash has been.
            float below = edge.x - uv.y;
            float wet = smoothstep(rest - RUN_UP * 1.25, rest - 0.01, uv.y);
            float grain = noise(gl_FragCoord.xy * 0.9) * 0.6 + noise(gl_FragCoord.xy * 0.33) * 0.4;
            vec3 dry = mix(u_bg * 0.95 + vec3(0.075, 0.064, 0.05), u_bg * 0.93, day) * (0.82 + 0.36 * grain);
            vec3 mirror = mix(u_bg * 0.5 + horizonLight * 0.28, u_bg * 0.74, day);
            col = mix(dry, mirror, wet * 0.85);
            // The glow in the water reflects in the wet sand just below the edge.
            float reflected = texture(u_state, vec2(uv.x, edge.x + below * 1.6)).r;
            col += glowColour * reflected * 0.3 * wet * exp(-below * 14.0) * (1.0 - day);
            col += mix(vec3(0.05, 0.06, 0.07), vec3(0.12), day) * exp(-below * 260.0);
          }
          // Plankton light: a soft body of glow, and single sparks that outlast it.
          float spot = hash(floor(gl_FragCoord.xy));
          float twinkle = step(0.9, spot) * (0.5 + 0.5 * sin(u_time * (2.0 + 6.0 * hash(floor(gl_FragCoord.xy) + 4.0)) + spot * 60.0));
          float light = state.r * (0.55 + 0.25 * spot) + 1.5 * twinkle * state.g * state.g;
          vec3 night = col + glowColour * light + vec3(0.6, 0.85, 1.0) * max(0.0, state.r - 0.9) * 0.5;
          vec3 pale = col * (1.0 - min(1.0, light * 0.8) * (1.0 - glowColour * 0.9));
          col = mix(night, pale, day);
          col *= mix(0.62 + 0.38 * smoothstep(1.3, 0.3, length(uv - vec2(0.5, 0.42)) * 1.45), 1.0, 0.7 * day);
          outColor = vec4(col, 1.0);
        }`,
    }),
  });
})();
