"use strict";

// Event horizon: a black hole and its thin accretion disk, seen from just above the disk plane.
// Technique: every pixel's light ray is traced backwards through curved space. For a
// non-rotating hole a photon moves as if pulled by an acceleration -1.5 h^2 x / |x|^5 (lengths in
// Schwarzschild radii, h the ray's angular momentum), so the path is integrated step by step.
// Wherever it crosses the disk plane the disk's glow is added: that alone makes the far side
// of the disk arc over the top and under the bottom, and draws the thin photon ring. The gas
// orbits at Kepler speed, so the side coming towards us is brightened and whitened (Doppler
// beaming). Rays that escape pick a star from the direction they finally leave in.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  register({
    id: "event-horizon",
    name: "Event horizon",
    note: "Light bent round a black hole",
    family: "optics",
    scale: 0.62,
    create: kit.shader(`
      const int STEPS = 64;
      const float STEP_FRACTION = 0.14;     // step length as a fraction of the distance to the hole
      const float CAMERA_DISTANCE = 24.0;   // in Schwarzschild radii
      const float DISK_INNER = 3.0;         // innermost stable orbit
      const float DISK_OUTER = 13.0;
      const float VIEW = 0.40;              // half the vertical field of view, as a tangent
      const float TILT = 0.075;             // resting height above the disk plane (radians)
      const float ROLL = -0.16;             // the horizon is not level
      const float SHEAR_PERIOD = 90.0;      // the disk's texture is re-laid before it winds up
      const vec2 CENTRE = vec2(0.78, 0.56); // where the hole sits on screen
      float lum(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }

      // Streaks in the gas, carried round at each radius's own orbital rate.
      float gas(vec2 c, float r, float age, float lot) {
        float turn = age * 2.6 * pow(r, -1.5);
        float cs = cos(turn), sn = sin(turn);
        vec2 q = mat2(cs, -sn, sn, cs) * c;
        float angle = atan(q.y, q.x);
        float streak = noise(vec2(r * 2.3 + lot, angle * 3.0)) * 0.6 + noise(vec2(r * 7.0 - lot, angle * 9.0 + 4.0)) * 0.4;
        // The seam where the angle wraps is hidden by a second copy turned half way.
        float angle2 = atan(-q.y, -q.x);
        float streak2 = noise(vec2(r * 2.3 + lot, angle2 * 3.0 + 31.0)) * 0.6 + noise(vec2(r * 7.0 - lot, angle2 * 9.0 + 17.0)) * 0.4;
        return mix(streak, streak2, smoothstep(0.25, 0.75, abs(angle) / 3.14159));
      }

      // Glow of the disk where a ray crosses it at point c (in the disk plane), travelling along v.
      vec3 disk(vec3 c, vec3 v) {
        float r = length(c.xz);
        float inside = smoothstep(DISK_INNER, DISK_INNER + 0.5, r) * smoothstep(DISK_OUTER, DISK_OUTER * 0.55, r);
        if (inside <= 0.0) return vec3(0.0);
        float t = u_time;
        float phase = t / SHEAR_PERIOD;
        float blend = abs(fract(phase) * 2.0 - 1.0);
        float layerA = gas(c.xz, r, fract(phase) * SHEAR_PERIOD, floor(phase) * 7.7 + u_seed);
        float layerB = gas(c.xz, r, fract(phase + 0.5) * SHEAR_PERIOD, floor(phase + 0.5) * 5.3 + 40.0);
        float streaks = mix(layerA, layerB, blend);
        float rings = 0.55 + 0.45 * noise(vec2(r * 5.0, u_seed));
        // Kepler orbit: speed as a fraction of light, and the Doppler factor towards the eye.
        float beta = sqrt(0.5 / max(r - 1.0, 0.5));
        vec3 orbit = vec3(-c.z, 0.0, c.x) / r;
        float doppler = sqrt(1.0 - beta * beta) / (1.0 - beta * dot(orbit, -v));
        doppler *= sqrt(1.0 - 1.0 / r);   // light also loses energy climbing out
        float heat = pow(DISK_INNER / r, 1.5);
        float glow = heat * (0.35 + (0.7 + 1.1 * u_act) * streaks * streaks) * rings * pow(doppler, 2.2) * inside * 3.0;
        // A hot spot orbits the inner disk; a turn end makes it flare.
        float spotTurn = t * 0.5;
        vec2 spot = 4.3 * vec2(cos(spotTurn), sin(spotTurn));
        glow += (0.25 + 5.0 * u_pulse) * exp(-dot(c.xz - spot, c.xz - spot) / 0.9) * pow(doppler, 2.0);
        glow *= 0.75 + 0.5 * u_act;
        vec3 hot = mix(vec3(1.0, 0.95, 0.86), u_a, 0.35);
        vec3 cool = mix(u_b, vec3(0.9, 0.35, 0.12), 0.35) * 0.8;
        return mix(cool, hot, clamp(0.25 + 0.9 * (doppler - 0.62) + 0.5 * heat, 0.0, 1.0)) * glow;
      }

      // The sky a ray escapes into: a few stars and a faint band of dust.
      vec3 sky(vec3 d) {
        vec2 a = vec2(atan(d.x, d.z), asin(clamp(d.y, -1.0, 1.0)));
        vec3 sum = vec3(0.0);
        for (int layer = 0; layer < 2; layer++) {
          float cells = 34.0 + 46.0 * float(layer);
          vec2 g = a * cells + float(layer) * 13.1;
          vec2 id = floor(g);
          float h = hash(id + u_seed);
          vec2 at = fract(g) - 0.5 - 0.6 * (vec2(hash(id + 1.3), hash(id + 2.9)) - 0.5);
          float star = step(0.82, h) * smoothstep(0.11, 0.0, length(at)) * (0.3 + 0.7 * hash(id + 5.1));
          sum += star * mix(vec3(0.8, 0.88, 1.0), vec3(1.0, 0.85, 0.7), hash(id + 7.7));
        }
        float band = fbm(vec2(a.x * 2.2 + 1.0, (a.y - 0.25 * sin(a.x * 1.3 + 0.6)) * 6.0));
        sum += mix(u_b, u_a, 0.3) * 0.1 * smoothstep(0.42, 0.85, band) * exp(-pow((a.y - 0.25 * sin(a.x * 1.3 + 0.6)) * 2.6, 2.0));
        return sum;
      }

      void main() {
        vec2 uv = gl_FragCoord.xy / u_res;
        vec2 screen = (uv - CENTRE) * vec2(u_res.x / u_res.y, 1.0) * 2.0;
        // The cursor leans the view: up and down over the disk, and a little roll.
        float tilt = TILT + 0.06 * (u_mouse.y - 0.5) + 0.012 * sin(u_time * 0.07);
        float roll = ROLL + 0.14 * (u_mouse.x - 0.5);
        vec3 eye = CAMERA_DISTANCE * vec3(0.0, sin(tilt), -cos(tilt));
        vec3 forward = normalize(-eye);
        vec3 right = normalize(cross(vec3(sin(roll), cos(roll), 0.0), forward));
        vec3 up = cross(forward, right);
        vec3 x = eye;
        vec3 v = normalize(forward + VIEW * (screen.x * right + screen.y * up));
        vec3 turnAxis = cross(x, v);
        float h2 = dot(turnAxis, turnAxis);

        vec3 light = vec3(0.0);
        float captured = 0.0;
        for (int i = 0; i < STEPS; i++) {
          float r2 = dot(x, x);
          if (r2 < 1.0) { captured = 1.0; break; }
          if (r2 > 900.0 && dot(x, v) > 0.0) break;
          // Drift half a step, turn the ray at the midpoint, drift the other half.
          float dt = STEP_FRACTION * sqrt(r2);
          vec3 mid = x + v * (0.5 * dt);
          float m2 = dot(mid, mid);
          v += -1.5 * h2 * mid / (m2 * m2 * sqrt(m2)) * dt;
          vec3 next = mid + v * (0.5 * dt);
          if (x.y * next.y < 0.0) {
            vec3 crossing = mix(x, next, x.y / (x.y - next.y));
            light += disk(crossing, normalize(v)) * (1.0 - 0.35 * lum(light));
          }
          x = next;
        }
        if (captured < 0.5) light += sky(normalize(v)) * clamp(1.0 - 1.5 * lum(light), 0.0, 1.0);
        light /= 1.0 + 0.45 * lum(light);

        float day = smoothstep(0.35, 0.65, lum(u_bg));
        float vignette = smoothstep(1.5, 0.2, length(uv - CENTRE) * 1.3);
        vec3 night = u_bg * (0.42 + 0.3 * vignette) * (1.0 - 0.65 * captured) + light * 0.85;
        // On a light theme the same picture is drawn in ink: glow becomes pigment on paper.
        vec3 ink = mix(vec3(0.07, 0.06, 0.09), u_b * 0.5, 0.4);
        float pigment = clamp(lum(light) * 1.5, 0.0, 1.0);
        vec3 paper = mix(u_bg * (0.9 + 0.1 * vignette), ink + light * 0.25, max(pigment, 0.1 * captured));
        gl_FragColor = vec4(mix(night, paper, day), 1.0);
      }
    `),
  });
})();
