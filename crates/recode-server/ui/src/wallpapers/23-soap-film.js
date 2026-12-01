"use strict";

// Soap film: a vertical film of soapy water draining under its own weight, lit by one soft lamp.
// Technique: the picture is a map of film thickness in nanometres: thin at the top, thick at
// the bottom, stirred by a slow turbulent flow. Colour is computed, not painted. Light reflected
// from the front and back of the film interferes; for a film of index 1.33 the reflected
// intensity at wavelength L is sin^2(2 pi n d cos(theta) / L). Each colour channel is that term
// averaged over the channel's band of wavelengths, which has a closed form: the fringes fade
// with thickness as the band loses coherence, so thick film goes pastel as real film does.
// Below about a quarter wavelength nothing reflects: the black film at the top.
// A feedback texture holds a displacement of the flow; the cursor's breath pushes it and it
// relaxes slowly.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "soap-film",
    name: "Soap film",
    note: "Interference colours, slowly draining",
    family: "optics",
    scale: 0.55,
    create: kit.feedback({
      size: 192,
      wrap: "clamp",
      sim: `
        const float RELAX_PER_SECOND = 0.16;
        const float BREATH_RADIUS = 0.11;
        const float MAX_PUSH = 0.15;
        void main() {
          vec2 uv = gl_FragCoord.xy / u_sres;
          vec2 here = texture(u_prev, uv).rg;
          // The push is carried along by itself a little and spreads to its neighbours.
          vec2 from = uv - here * u_dt * 0.35;
          vec2 push = 0.4 * texture(u_prev, from).rg
                    + 0.15 * (texture(u_prev, from + vec2(u_px.x, 0.0)).rg + texture(u_prev, from - vec2(u_px.x, 0.0)).rg
                            + texture(u_prev, from + vec2(0.0, u_px.y)).rg + texture(u_prev, from - vec2(0.0, u_px.y)).rg);
          push *= exp(-RELAX_PER_SECOND * u_dt);
          vec2 away = (uv - u_mouse) * vec2(u_sres.x / u_sres.y, 1.0);
          float breath = exp(-dot(away, away) / (BREATH_RADIUS * BREATH_RADIUS));
          float speed = length(u_mvel);
          push += breath * u_dt * (1.5 * u_mvel + 0.5 * min(speed, 1.0) * away / (length(away) + 0.03));
          float size = length(push);
          outColor = vec4(push * min(1.0, MAX_PUSH / max(size, 1e-5)), 0.0, 1.0);
        }`,
      display: `
        const float FILM_INDEX = 1.33;
        const float THICK_NM = 1050.0;       // thickness at the bottom edge
        const float BLACK_FILM_NM = 12.0;    // the stable black film
        const float BLACK_EDGE_NM = 70.0;    // thinner than this, the film snaps to black film
        const vec3 BAND_CENTRE_NM = vec3(612.0, 548.0, 462.0);
        const vec3 BAND_WIDTH_NM = vec3(30.0, 26.0, 20.0);
        const int EDDIES = 3;
        const float TAU = 6.2831853;
        float lum(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }

        // Reflected colour of a film d nanometres thick, seen at an angle whose cosine inside
        // the film is cosine.
        vec3 interference(float d, float cosine) {
          float path = 2.0 * FILM_INDEX * d * cosine;            // optical path difference
          vec3 phase = TAU * path / BAND_CENTRE_NM;
          vec3 spread = TAU * path * BAND_WIDTH_NM / (BAND_CENTRE_NM * BAND_CENTRE_NM);
          return 0.5 * (1.0 - cos(phase) * exp(-0.5 * spread * spread));
        }

        vec2 fbm2(vec2 p) { return vec2(fbm(p), fbm(p + vec2(5.2, 1.3))); }
        // Slow eddies: each one twists the film round its own drifting centre.
        vec2 eddy(vec2 p, float t) {
          for (int i = 0; i < EDDIES; i++) {
            float fi = float(i);
            vec2 centre = vec2(0.9 + 0.75 * sin(t * 0.021 + fi * 2.4 + u_seed), 0.52 + 0.3 * sin(t * 0.017 + fi * 4.1));
            centre.x += 0.45 * (fi - 1.0);
            vec2 d = p - centre;
            float turn = (1.6 + 0.9 * sin(t * 0.03 + fi * 1.9)) * (mod(fi, 2.0) * 2.0 - 1.0) * exp(-dot(d, d) / 0.07);
            float cs = cos(turn), sn = sin(turn);
            p = centre + mat2(cs, -sn, sn, cs) * d;
          }
          return p;
        }
        float thickness(vec2 p, float t) {
          float stir = 0.7 + 0.8 * u_act;
          p = eddy(p, t);
          vec2 q = p * 1.5;
          vec2 w1 = fbm2(q + vec2(t * 0.012, t * 0.026));
          vec2 w2 = fbm2(q * 1.6 + stir * 3.2 * w1 + vec2(-t * 0.02, 1.7));
          vec2 w3 = fbm2(q * 3.4 + stir * 3.6 * w2 + vec2(8.3, t * 0.015));
          // Height in the film after the flow has moved things about: 0 at the bottom, 1 at the top.
          float height = p.y + stir * (0.46 * (w2.y - 0.5) + 0.12 * (w3.x - 0.5)) + 0.12 * (w1.x - 0.5);
          // Thin plumes rise from the bottom edge, as lighter film always does.
          float plume = smoothstep(0.5, 0.95, noise(vec2(p.x * 5.0 + 3.0 * w2.x, p.y * 1.3 - t * 0.07)));
          height += 0.12 * plume * smoothstep(0.6, 0.0, p.y);
          float d = THICK_NM * pow(clamp(1.02 - height, 0.0, 1.5), 1.6);
          d *= 1.0 + 0.05 * u_pulse * sin(p.y * 40.0 - t * 9.0);   // a shiver when a turn ends
          return mix(BLACK_FILM_NM, d, smoothstep(BLACK_EDGE_NM * 0.8, BLACK_EDGE_NM * 1.15, d));
        }

        void main() {
          vec2 uv = gl_FragCoord.xy / u_res;
          float aspect = u_res.x / u_res.y;
          vec2 push = texture(u_state, uv).rg;
          vec2 p = vec2((uv.x - push.x) * aspect, uv.y - push.y);
          float d = thickness(p, u_time);
          // The eye is close: the film is seen more obliquely towards the corners.
          vec2 off = (uv - vec2(0.5, 0.42)) * vec2(aspect, 1.0);
          float sine = length(off) / sqrt(dot(off, off) + 1.6);
          float cosine = sqrt(1.0 - sine * sine / (FILM_INDEX * FILM_INDEX));
          vec3 film = interference(d, cosine);
          film = mix(vec3(lum(film)), film, 1.35);   // the eye's bands are narrower than these

          // One soft lamp reflected in the film, brightest in a slanted bar.
          float bar = smoothstep(0.75, 0.0, abs(dot(uv - vec2(0.42, 0.5), vec2(0.5, -0.86))));
          float lamp = 0.32 + 0.68 * bar * (0.85 + 0.15 * noise(uv * 3.0 + u_time * 0.02));
          vec3 lampColour = mix(vec3(1.0, 0.98, 0.95), u_a, 0.12);

          float day = smoothstep(0.35, 0.65, lum(u_bg));
          vec3 night = u_bg * 0.6 + max(film, 0.0) * lampColour * lamp * 0.46;
          // On a light theme the film is seen against the light: the transmitted, complementary colours.
          vec3 paper = u_bg * (1.0 - 0.46 * clamp(film, 0.0, 1.0) * (0.55 + 0.45 * lamp));
          vec3 col = mix(night, paper, day);
          col *= mix(0.6 + 0.4 * smoothstep(1.25, 0.3, length(uv - 0.5) * 1.5), 1.0, day * 0.6);
          outColor = vec4(col, 1.0);
        }`,
    }),
  });
})();
