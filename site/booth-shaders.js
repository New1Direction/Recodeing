// The shaders for the booth on the street. In Recodeing's source the sandbox is called the booth.
// One lamp lights everything. Each program is a pair: [vertex, fragment].
window.boothShaders = (() => {
  "use strict";

  const COMMON = `#version 300 es
precision highp float;
precision highp int;
precision highp sampler2D;       // the pictures hold more light than a screen can show
uniform mat4 uVP;
uniform vec3 uCam, uLampAt;
uniform vec4 uGap;               // how far the front, right, back and left walls are pulled out
uniform vec2 uRes;
uniform float uT, uRate, uNow, uLamp, uLift, uPixel;
uniform vec4 uRow[8];              // where each booth stands (x, z), how bright its lamp is, and how red
uniform int uRows;
uniform vec4 uMore[8];             // in each booth: how high the water stands, how far it lifts the roof, how much spills, and how much of the booth is there
const float A = 0.46;            // from the middle of the booth to a wall, in meters
const vec3 LAMP = vec3(0.86, 1.0, 0.94) * 5.2;
const vec3 MINT = vec3(0.115, 0.767, 0.357);
const vec3 STOP = vec3(1.0, 0.12, 0.045);
vec3 lampOf(int i) { return LAMP * uLamp * uRow[i].z * mix(vec3(1.), vec3(1.15, .17, .10), uRow[i].w); }
float hash(vec2 p) { p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
vec2 hash2(vec2 p) { float n = hash(p); return vec2(n, hash(p + n + 7.7)); }
float noise(vec2 p) {
  vec2 i = floor(p), f = fract(p); f = f * f * (3. - 2. * f);
  return mix(mix(hash(i), hash(i + vec2(1, 0)), f.x), mix(hash(i + vec2(0, 1)), hash(i + vec2(1, 1)), f.x), f.y);
}
float fbm(vec2 p) {
  float s = 0., a = .5;
  for (int i = 0; i < 4; i++) { s += a * noise(p); p = p * 2.03 + 17.1; a *= .5; }
  return s;
}
float band(float x, float a, float b, float w) { return smoothstep(a - w, a + w, x) * (1. - smoothstep(b - w, b + w, x)); }

// How much of the lamp reaches p. Four glazed walls and four posts stand in the way.
float through(vec3 p) {
  vec3 d = p - uLampAt; float lit = 1., flatLen = max(length(d.xz), 1e-4);
  vec4 side = vec4(d.z, d.x, -d.z, -d.x), at = (A + uGap) / max(side, 1e-4);
  for (int i = 0; i < 4; i++) {
    if (side[i] <= 0. || at[i] >= .985) continue;
    vec3 h = uLampAt + d * at[i]; float far = 1. - at[i];
    float u = (i == 0 || i == 2) ? h.x : h.z, y = h.y, w = .006 + .05 * far;
    float wall = band(u, -.46, .46, .02) * band(y, 0., 2.24, .02);
    float glass = band(u, -.395, .395, w) * band(y, .36, 2.03, w) * (1. - .92 * band(y, .735, .775, w));
    glass *= mix(.5, 1., smoothstep(.7, .78, y));
    lit *= mix(1., glass * .95, wall);
  }
  vec2 n = d.xz / flatLen;
  for (int i = 0; i < 4; i++) {
    vec2 c = vec2(i < 2 ? A : -A, (i & 1) == 0 ? A : -A); float along = dot(c, n);
    if (along > 0. && along < flatLen * .985)
      lit *= 1. - .95 * band(abs(c.x * n.y - c.y * n.x), -1., .024, .01 + .04 * (1. - along / flatLen));
  }
  return lit;
}

// Light that the wet air sends to the eye on its way from the lamp.
float airlight(vec3 ro, vec3 rd, float t, vec3 l) {
  vec3 q = ro - l; float b = dot(q, rd), s = inversesqrt(max(dot(q, q) - b * b, .004));
  return s * (atan((t + b) * s) - atan(b * s));
}
vec3 sky(vec3 d) { return vec3(.0014, .0019, .0022) + vec3(.0088, .0122, .0131) * exp(-abs(d.y) * 9.); }
vec3 HAZE() { return sky(vec3(0., 0., 1.)) * .92; }
vec3 glows(vec3 rd, float t) {
  vec3 sum = vec3(0.);
  for (int i = 0; i < uRows; i++) sum += lampOf(i) * airlight(uCam, rd, t, uLampAt + vec3(uRow[i].x, 0., uRow[i].y));
  return sum * .0030;
}
vec3 air(vec3 color, vec3 p) {
  vec3 d = p - uCam; float t = length(d); vec3 rd = d / t;
  return mix(HAZE(), color, exp(-t * .011)) + glows(rd, t);
}

float ggx(float nh, float a) { float a2 = a * a, k = nh * nh * (a2 - 1.) + 1.; return a2 / (3.1416 * k * k); }
vec3 shade(vec3 p, vec3 n, vec3 v, vec3 albedo, float rough, float metal, float lit, vec3 lamp) {
  vec3 l = uLampAt - p, r = reflect(-v, n); float d2 = dot(l, l) + .02;
  vec3 dir = l / sqrt(d2); float nl = max(dot(n, dir), 0.);
  vec3 t = vec3(.3, 0., 0.); float k = clamp(dot(r, l) * r.x - l.x, -1., 1.); vec3 lt = normalize(l + t * k);
  vec3 h = normalize(lt + v); float a = rough * rough, fr = pow(1. - max(dot(v, h), 0.), 5.);
  vec3 f0 = mix(vec3(.04), albedo, metal), f = f0 + (1. - f0) * fr;
  float spec = ggx(max(dot(n, h), 0.), max(a, .012)) * .25 / max(a + .06, .1);
  vec3 power = lamp * lit / d2;
  vec3 room = lamp * .055 * (.55 + .45 * n.y);
  bool inside = abs(p.x) < A + .02 && abs(p.z) < A + .02 && p.y < 2.2 + uLift;
  vec3 fill = inside ? room * mix(.35, 1., smoothstep(.55, 1.05, p.y - uLift)) : vec3(0.);
  vec3 rim = sky(r) * (f0 + (1. - f0) * pow(1. - max(dot(n, v), 0.), 5.)) * 2.4 + sky(n) * albedo;
  return albedo * (1. - metal) * (power * nl / 3.1416 + fill) + f * power * nl * spec * .35
    + (f0 + (1. - f0) * .5 * pow(1. - max(dot(n, v), 0.), 4.)) * fill * 1.3 + rim;
}
`;

  /* A booth that isn't quite there yet: some of its pixels are missing. */
  const GONE = `
bool isGone(int seat) { return uMore[seat].w < .996 && hash(gl_FragCoord.xy * .731 + 2.7) > uMore[seat].w; }`;

  // ---- everything that is built from boxes and tubes ----
  const solidVertex = `${COMMON}
layout(location=0) in vec3 aPos; layout(location=1) in vec3 aNormal; layout(location=2) in vec2 aUV;
layout(location=3) in vec2 aKind;
uniform mat4 uPart[16]; uniform float uFlip; uniform vec4 uKey;
out vec3 vPos, vNormal; out vec2 vUV; flat out int vKind; flat out int vSeat; out vec3 vWorld;
void main() {
  mat4 m = uPart[int(aKind.y)]; vec4 w = m * vec4(aPos, 1.);
  if (int(aKind.y) == 6 && gl_InstanceID == 0 && all(lessThan(abs(w.xy - uKey.xy), vec2(.0205, .0155)))) w.z -= .0065 * uKey.z; // a pressed key
  vPos = w.xyz; vNormal = mat3(m) * aNormal; vUV = aUV; vKind = int(aKind.x); vSeat = gl_InstanceID;
  vec4 row = uRow[gl_InstanceID];
  vec3 q = w.xyz + vec3(row.x, int(aKind.y) == 5 ? uMore[gl_InstanceID].y : 0., row.y); vWorld = q;
  gl_Position = uVP * vec4(q.x, q.y * uFlip, q.z, 1.);
}`;
  const solidFragment = `${COMMON}${GONE}
in vec3 vPos, vNormal; in vec2 vUV; flat in int vKind; flat in int vSeat; in vec3 vWorld;
uniform vec4 uTone[16], uFeel[16], uFeet[8], uKey; uniform sampler2D uDecals, uScreen; uniform float uHeat; uniform vec4 uSigns; uniform vec3 uScreenLight;
out vec4 frag;
const float SHELF = .911;
// The shelf keeps the lamp off what lies under it.
float shelved(vec3 p) {
  if (p.y > SHELF - .015 || max(abs(p.x), abs(p.z)) > .47) return 1.;
  vec3 h = p + (uLampAt - p) * (SHELF - p.y) / (uLampAt.y - p.y); float soft = .006 + .05 * (SHELF - p.y);
  return 1. - .93 * band(h.x, -.43, .43, soft) * band(h.z, -.44, -.10, soft);
}
// The phone stands on the shelf: it is darker close to it, and between the two.
float tucked(vec3 p, vec3 n) {
  if (max(abs(p.x), abs(p.z)) > .45) return 1.;
  vec2 q = abs(p.xz - vec2(.165, -.275)) - vec2(.1425, .08); float far = length(max(q, 0.));
  float top = n.y > .9 && abs(p.y - SHELF) < .004 ? .62 * exp(-far * 42.) : 0.;
  return 1. - top;
}
void main() {
  if (isGone(vSeat)) discard;
  vec4 row = uRow[vSeat]; vec3 cam = uCam - vec3(row.x, 0., row.y), v = normalize(cam - vPos), n = normalize(vNormal);
  vec4 tone = uTone[vKind], feel = uFeel[vKind]; vec3 albedo = tone.rgb; vec3 glow = vec3(0.);
  float power = row.z; vec3 lamp = lampOf(vSeat);
  if (vKind == 5) glow = lamp * 1.5;
  if (vKind == 6) {
    vec4 d = texture(uDecals, vUV + vec2(0., vSeat == 0 ? uSigns.x : vSeat == 1 ? uSigns.y : 0.));
    glow = d.rgb * uLamp * 1.35 * power * (vSeat == 0 ? uSigns.z : vSeat == 1 ? uSigns.w : 1.); albedo = vec3(.02);
  }
  if (vKind == 7) { vec3 s = texture(uScreen, vec2(vUV.x, (vUV.y + float(vSeat)) / 3.)).rgb; glow = s * s * 1.5 * power; albedo = vec3(.01); }
  if (vKind == 8) { vec4 d = texture(uDecals, vUV); if (d.a < .3) discard; albedo = d.rgb * d.rgb * (dot(n, v) < 0. ? .06 : 1.); if (vPos.y < SHELF - .03) glow = albedo * .085 * power; }
  if (vKind == 9) albedo *= .7 + .5 * fbm(vPos.xz * 9. + vPos.y * 5.);
  if (vKind == 1) albedo *= .92 + .12 * noise(vec2(vPos.y * 3., (vPos.x + vPos.z) * 400.));
  if (vKind == 11 && vSeat == 0 && all(lessThan(abs(vPos.xy - uKey.xy), vec2(.0205, .0155)))) glow = MINT * uKey.w;
  if (vKind == 14) glow = mix(MINT, STOP, step(.5, max(uHeat, row.w))) * 2.2 * max(power, .3);
  vec3 c = shade(vPos, n, v, albedo, tone.a, feel.x, through(vPos) * shelved(vPos), lamp) * tucked(vPos, n);
  if (vKind == 12 && uRes.x > uRes.y) c *= mix(.22, 1., smoothstep(.44, .68, gl_FragCoord.x / uRes.x));
  if (max(abs(vPos.x), abs(vPos.z)) < .5) { // the phone's screen shines on what is near it
    vec3 s = vec3(.217, 1.178, -.14) - vPos; float near = dot(s, s) + .03;
    glow += albedo * uScreenLight * power * max(dot(n, s) / sqrt(near), 0.) / near * .012;
  }
  vec4 feet = uFeet[vSeat]; float up = feet.z - vPos.y; // the soft shadow under her boots
  if (feet.w > 0. && n.y > .9 && up > -.01) {
    float far = length((vPos.xz - feet.xy) / feet.w * vec2(1., 1.15));
    c *= 1. - .82 * exp(-far * far * 11.) * exp(-max(up, 0.) * 16.);
  }
  frag = vec4(air(c + glow, vWorld), 1.);
}`;

  // ---- the wet road ----
  const roadVertex = `${COMMON}
layout(location=0) in vec2 aPos; out vec3 vPos;
void main() { vPos = vec3(aPos.x, 0., aPos.y); gl_Position = uVP * vec4(vPos, 1.); }`;
  const roadFragment = `${COMMON}
in vec3 vPos; uniform sampler2D uMirror; uniform float uWet; uniform vec2 uRing; out vec4 frag;
vec3 rings(vec2 p, float size, float salt) {
  vec2 g = p / size, id = floor(g); vec3 sum = vec3(0.);
  for (int y = -1; y <= 1; y++) for (int x = -1; x <= 1; x++) {
    vec2 c = id + vec2(x, y); vec2 r = hash2(c + salt); float t = fract(uT * 1.15 + r.x * 7.3 + salt);
    vec2 d = g - c - .25 - .5 * hash2(c + salt + floor(uT * 1.15 + r.x * 7.3 + salt)); float l = length(d);
    float ring = sin((l - t * .75) * 34.) * smoothstep(.16, 0., abs(l - t * .75)) * (1. - t) * (1. - t);
    sum += vec3(d / max(l, .01) * ring, smoothstep(.05, .0, l) * smoothstep(.09, .0, t));
  }
  return sum;
}
// Past the rail there is a harbour. The town stands on its head in it.
vec3 harbour(vec2 p, vec3 v, float dist) {
  vec2 uv = gl_FragCoord.xy / uRes; float seed = hash(gl_FragCoord.xy + fract(uNow) * 91.), t = uT * .55;
  float swell = noise(vec2(p.x * .35 + t * .3, p.y * 1.1 - t)) + .5 * noise(vec2(p.x * 1.1 - t * .4, p.y * 3.4 + t * 1.7)),
    chop = noise(vec2(p.x * 2.6 + t, p.y * 7. - t * 2.));
  vec3 sum = vec3(0.); float all = 0.;
  for (int i = 0; i < 10; i++) {
    float k = (float(i) + seed) / 10. - .28, w = exp(-k * k * 7.);
    vec2 o = vec2((swell - .75) * .012 + (chop - .5) * .010 * k, k * .13 + (swell - .75) * .035);
    sum += textureLod(uMirror, clamp(uv + o, .001, .999), .8).rgb * w; all += w;
  }
  float fr = .02 + .98 * pow(1. - clamp(v.y + (chop - .5) * .05, 0., 1.), 4.);
  vec3 c = sum / all; return (c + max(c - .012, 0.) * 2.2) * fr * (.55 + .7 * chop) + vec3(.0006, .0009, .0010);
}
void main() {
  vec3 d = uCam - vPos; float dist = length(d); vec3 v = d / dist; vec2 p = vPos.xz;
  if (p.y < -2.3) { frag = vec4(air(harbour(p, v, dist), vPos), 1.); return; }
  float grit = noise(p * 210.) * .6 + noise(p * 90.) * .4, patchy = fbm(p * .55 + 3.7);
  float pool = smoothstep(.40, .56, patchy + .10 * noise(p * 6.)) * uWet,
    crack = smoothstep(.02, .0, abs(fbm(p * 1.3 + 9.) - .5)) * .5;
  float near = 1. / (1. + dist * dist * .015);
  vec3 r1 = rings(p, .17, 1.), r2 = rings(p, .26, 5.); vec2 ripple = (r1.xy + r2.xy) * near;
  vec2 rough = vec2(noise(p * 60.) - .5, noise(p * 60. + 40.) - .5) * (1. - pool);
  vec3 n = normalize(vec3(ripple.x * .10 * pool + rough.x * .20, 1., ripple.y * .10 * pool + rough.y * .20));
  float lit = 0.; vec3 lamps = vec3(0.);
  for (int i = 0; i < uRows; i++) {
    vec3 q = vPos - vec3(uRow[i].x, 0., uRow[i].y), l = uLampAt - q; float d2 = dot(l, l);
    if (d2 > 160.) continue;
    lamps += lampOf(i) * through(q) * max(dot(n, l / sqrt(d2)), 0.) / d2;
  }
  float worn = smoothstep(.34, .58, fbm(p * vec2(9., 14.)) * .62 + .42 * noise(p * 120.) + .16)
      * (.72 + .28 * smoothstep(.2, .5, fbm(p * 2.1 + 5.))),
    bars = band(fract((p.y - 1.62) / 1.04), .02, .44, .006) * step(1.62, p.y) * step(p.y, 24.) * band(p.x, -1.75, 1.75, .01),
    paint = bars * worn * (1. - pool * .55);
  float base = mix(mix(.11, .030, pool) * (.45 + .9 * grit) * (1. - crack * .6), .62 * (.8 + .3 * grit), paint);
  vec3 c = vec3(base * .95, base, base * 1.02) * lamps * 1.15 + sky(vec3(0., .1, 1.)) * base;
  vec2 uv = gl_FragCoord.xy / uRes; float fr = .02 + .98 * pow(1. - max(dot(v, n), 0.), 5.);
  float seed = hash(gl_FragCoord.xy + fract(uNow) * 91.), blur = mix(.85, .10, pool); vec3 refl = vec3(0.);
  float sum = 0.;
  for (int i = 0; i < 9; i++) {
    float k = (float(i) + seed) / 9., s = k * k * blur * .20, w = 1. - k * .8;
    vec2 o = vec2((hash(vec2(seed, float(i))) - .5) * blur * .018, i % 2 == 0 ? s : -s * .55) + n.xz * vec2(.05, .12);
    refl += textureLod(uMirror, clamp(uv + o, .001, .999), mix(1., 3.2, blur) * (.4 + k)).rgb * w; sum += w;
  }
  c += refl / sum * mix(fr * .95 + .05, fr * 1.25 + .06, pool) * (1. - .35 * grit * (1. - pool));
  c += LAMP * uLamp * (r1.z + r2.z) * near * lamps * .05;
  float far = length(p) - uRing.x; // light that runs over the ground while time runs back
  c += MINT * uRing.y * (exp(-far * far * 60.) + .26 * exp(-far * far * 5.)) * (.11 + .36 * pool + .32 * paint) * (.6 + .4 * grit);
  frag = vec4(air(c, vPos), 1.);
}`;

  // ---- the panes, with rain running down them ----
  const paneVertex = `${COMMON}
layout(location=0) in vec3 aPos; layout(location=1) in vec3 aNormal; layout(location=2) in vec2 aUV;
layout(location=3) in vec2 aKind;
uniform mat4 uPart[16]; uniform float uFlip; out vec3 vPos, vNormal, vWorld; out vec2 vUV; flat out int vWall, vSeat;
void main() {
  mat4 m = uPart[int(aKind.y)]; vec4 w = m * vec4(aPos, 1.); vPos = w.xyz; vNormal = mat3(m) * aNormal; vUV = aUV;
  vWall = int(aKind.x);
  vec4 row = uRow[gl_InstanceID]; vSeat = gl_InstanceID; vWorld = w.xyz + vec3(row.x, 0., row.y);
  gl_Position = uVP * vec4(vWorld.x, vWorld.y * uFlip, vWorld.z, 1.);
}`;
  const paneFragment = `${COMMON}${GONE}
in vec3 vPos, vNormal, vWorld; in vec2 vUV; flat in int vWall, vSeat;
uniform sampler2D uBehind, uWords; uniform vec4 uHot, uMist; uniform vec3 uTouch; uniform float uSimple, uNote;
out vec4 frag;
// Water on the glass. A drop answers with the spot inside its circle (xy, from -1 to 1) and how much of the pixel
// it covers (z). And fine is how large a pixel is on the glass, so that nothing smaller than one can flicker.
vec3 drop(vec2 q, float r, float fine) {
  float d = length(q) / max(r, 1e-5);
  return vec3(q / max(r, 1e-5), smoothstep(1., 1. - min(1.6 * fine / max(r, 1e-5), 1.), d) * smoothstep(.95, 2.1, r / fine));
}
// Two even random numbers for a cell. hash2 shows lines where thousands of cells stand side by side.
vec2 even(vec2 p) {
  vec3 q = fract(vec3(p.xyx) * vec3(.1031, .1030, .0973)); q += dot(q, q.yzx + 33.33); return fract((q.xx + q.yz) * q.zy);
}
// Drops that sit: they come in patches, and hardly two are alike.
vec3 sitting(vec2 p, float size, float many, float fine) {
  vec2 g = p * size, id = floor(g), r = even(id + size), s = even(id * 1.7 + size + 40.); float patch_ = smoothstep(.34, .78, noise(p * 4.3 + size * .31));
  float big = (.09 + .30 * r.y * r.y * r.y) * step(1. - many * patch_, s.x);
  vec2 q = fract(g) - .5 - (r - .5) * (1. - 2.4 * big); q *= vec2(1. + .35 * (r.x - .5), .86);
  return big > 0. ? drop(q / size, big / size, fine) : vec3(0.);
}
// Drops that run, and the small ones they leave behind on the way. w is where the glass has been wiped.
vec4 running(vec2 p, float t, float fine) {
  float lane = floor(p.x * 11.), h = hash(vec2(lane, 3.)), fall = t * (.055 + .10 * h) + h * 3.;
  float cell = floor((p.y + fall) * 2.1), y = fract((p.y + fall) * 2.1) / 2.1; vec2 r = hash2(vec2(lane, cell));
  if (r.y < .66) return vec4(0.);
  float mid = (lane + .5 + (r.x - .5) * .5) / 11. + sin(p.y * 21. + r.x * 6.) * .0035 + sin(p.y * 57. + r.y * 9.) * .0012,
    big = mix(.0034, .0056, r.x), at = .05, x = p.x - mid;
  vec3 head = drop(vec2(x, (y - at) * mix(.62, .95, step(y, at))), big, fine);
  float after = y - at, wiped = smoothstep(big * 1.2, big * .5, abs(x)) * step(0., after) * smoothstep(.40, .12, after);
  float step_ = floor(p.y * 84.), k = even(vec2(step_, lane)).x; // what stays behind stays where it is
  vec3 left = drop(vec2(x - (k - .5) * .0022, (fract(p.y * 84.) - .5) / 84.), big * .6 * k * k * smoothstep(.34, .03, after), fine)
    * step(big, after) * step(.5, k);
  return vec4(head.z > .01 ? head : left, wiped);
}
vec4 beads(vec2 p, float t, float fine) {
  vec4 run = running(p, t, fine); if (run.z > .01) return run;
  vec3 b = sitting(p, 47., .30, fine); if (b.z < .01) b = sitting(p + 3.7, 104., .55, fine);
  if (b.z < .01) b = sitting(p + 9.1, 215., .42, fine) * vec3(1., 1., .75);
  return vec4(b.xy, b.z * (1. - run.w), run.w);
}
void main() {
  if (isGone(vSeat)) discard;
  vec3 v = normalize(uCam - vWorld), n = normalize(vNormal); if (dot(n, v) < 0.) n = -n;
  vec2 uv = gl_FragCoord.xy / uRes; float fr = .03 + .97 * pow(1. - max(dot(n, v), 0.), 5.); float hot = uHot[vWall];
  float fine = length(fwidth(vUV)) * .7;
  vec4 w = uSimple > .5 ? vec4(0.) : beads(vUV + float(vWall) * 3.1, uT, fine);
  w.z *= mix(.3, 1., smoothstep(.70, .80, vPos.y));
  float lower = 1. - smoothstep(.745, .765, vPos.y);
  if (vWall == 0 && uNote > .01) lower *= 1. - uNote * texture(uWords, vec2(vUV.x / 1.58 + .25, (vUV.y - .36) / .385 * .2)).r;
  float edge = min(min(vUV.x + .395, .395 - vUV.x), min(vUV.y - .36, 2.03 - vUV.y));
  float mist = clamp(.42 * smoothstep(.26, .0, edge) * fbm(vUV * 7.) + .05 * smoothstep(1.4, .4, vUV.y), 0., 1.);
  vec2 written = clamp(vec2(vUV.x / .79 + .5, (vUV.y - .86) / 1.1), .006, .994); // booth-mist.js draws it
  vec4 words = texture(uWords, (written + vec2(vWall % 2, vWall / 2)) * vec2(.5, .4) + vec2(0., .2));
  float damp = uMist[vWall]; mist = max(mist, words.g * damp * (.80 + .34 * fbm(vUV * 6. + 3.))) * (1. - max(w.z, w.w * .8));
  mist *= 1. - words.r * damp;
  float milk = max(mist * .75, lower * (.62 + .22 * smoothstep(.36, .74, vUV.y)));
  vec3 lamp = lampOf(vSeat); if (uSimple > .5) { frag = vec4(lamp * (.02 * milk + .006), .04 + milk * .3); return; }
  vec3 back = mix(texture(uBehind, uv).rgb, textureLod(uBehind, uv, mix(3.2, 4.6, lower)).rgb * mix(.70, 1., lower), milk);
  vec3 l = uLampAt - vPos, glow = lamp / (dot(l, l) + .25);
  vec3 c = back * (1. - fr) * mix(vec3(1.), vec3(.93, .985, .965), .8) + sky(reflect(-v, n)) * fr;
  c += glow * milk * mix(.088, .058, lower);
  if (w.z > .003) { // a drop is a small lens: the booth hangs in it upside down, dark around the rim
    float r = length(w.xy), rim = smoothstep(.55, 1., r);
    vec2 to = uv - w.xy * (.35 + .65 * r) * vec2(uRes.y / uRes.x, 1.) * .19;
    vec3 seen = textureLod(uBehind, clamp(to, .004, .996), 3.4).rgb * 1.25;
    seen = seen * (1. - .72 * rim * smoothstep(-.7, .5, w.y)) + glow * .30 * smoothstep(.55, .1, length(w.xy - vec2(.08, -.62)));
    seen += glow * .55 * smoothstep(.24, .02, length(w.xy - vec2(-.22, .46)));
    c = mix(c, seen, w.z * .94);
  }
  c += uTouch * hot * (.9 * smoothstep(.012, .0, edge) + .10 * smoothstep(.20, .0, edge) + .008);
  frag = vec4(c, 1.);
}`;

  // ---- water in the booth: what has been spent ----
  const waterVertex = `${COMMON}
layout(location=0) in vec3 aPos; layout(location=1) in vec3 aNormal; uniform float uFlip;
out vec3 vPos, vNormal, vWorld; out vec2 vSlope; flat out int vSeat;
void main() {
  vec4 row = uRow[gl_InstanceID], more = uMore[gl_InstanceID]; float top = step(.5, aNormal.y); vec2 q = aPos.xz * aPos.xz;
  vPos = vec3(aPos.x * .444, .07 + aPos.y * max(more.x, 0.), aPos.z * .444); vNormal = aNormal; vSeat = gl_InstanceID;
  float swell = more.y * more.z * top; vPos.y += swell * (1. - q.x) * (1. - q.y); // water that no longer fits heaves up under the roof
  vSlope = 4.5 * swell * aPos.xz * (1. - q.yx);
  vWorld = vPos + vec3(row.x, 0., row.y);
  gl_Position = more.x > .004 ? uVP * vec4(vWorld.x, vWorld.y * uFlip, vWorld.z, 1.) : vec4(2., 2., 2., 1.);
}`;
  const waterFragment = `${COMMON}
in vec3 vPos, vNormal, vWorld; in vec2 vSlope; flat in int vSeat; out vec4 frag;
void main() {
  float spilt = uMore[vSeat].z;
  vec3 v = normalize(uCam - vWorld), n = normalize(vNormal),
    lamp = mix(lampOf(vSeat), LAMP * uLamp * uRow[vSeat].z, .42 * (1. - .85 * spilt)), l = uLampAt - vPos;
  float top = step(.5, n.y), deep = uMore[vSeat].x + .07 - vPos.y;
  if (top > .5) {
    vec2 p = vPos.xz * 9.; float t = uNow * .9;
    n = normalize(vec3(noise(p + t) - .5, 6., noise(p * 1.1 - t + 9.) - .5) + vec3(vSlope.x, 0., vSlope.y) * 6.);
  }
  float fr = .03 + .97 * pow(1. - max(dot(n, v), 0.), 5.), d2 = dot(l, l) + .12,
    rays = .75 + .5 * noise(vec2((vPos.x + vPos.z) * 14. + vPos.y * 2., uNow * .7 + deep * 1.5));
  vec3 tint = mix(mix(vec3(.10, .62, .36), vec3(.012, .16, .10), 1. - exp(-deep * 1.5)), vec3(.62, .30, .24), spilt),
    c = tint * lamp * (.030 + .05 / d2) * rays;
  vec3 h = normalize(normalize(l) + v);
  c += lamp * top * (fr * .16 + pow(max(dot(n, h), 0.), 220.) * 1.6)
    + lamp * mix(vec3(.5, 1., .75), vec3(1., .6, .5), spilt) * smoothstep(.022, .0, deep) * .14;
  float a = mix(.52, .86, 1. - exp(-deep * 1.1)); a = mix(a, .62 + .3 * fr, top);
  frag = vec4(air(c, vWorld) * a, a);
}`;

  // ---- rain. uT is rain time, which the page moves with the scroll: stop, and it hangs in the air ----
  const rainVertex = `${COMMON}
layout(location=0) in vec2 aQuad; layout(location=1) in vec4 aSeed;
uniform vec3 uBox, uBoxAt;
out vec2 vQuad; out vec3 vLight; out float vRadius, vHalf, vPixels, vFade; out vec2 vAt, vToLamp;
const vec3 FALL = vec3(-.5, -7.6, .28);
void main() {
  vec3 at = aSeed.xyz * uBox + FALL * uT * (.86 + .28 * aSeed.w); at = mod(at - uBoxAt, uBox) + uBoxAt;
  float size = mix(.0026, .0100, pow(aSeed.w, 3.)), rate = abs(uRate), len = 7.6 * rate * .02;
  vec3 toCam = uCam - at; float dist = length(toCam), px = dist * uPixel;
  vRadius = max(size * mix(1., .42, min(rate, 1.)), px * .6); vPixels = vRadius / px;
  // Even when it hangs still, it is rain and not snow: far away a dash, and up close a bead.
  vHalf = max(len * .5, vRadius * mix(mix(4.5, .5, smoothstep(1.4, 4.5, vPixels)), .05, smoothstep(4.5, 9., vPixels)));
  vec3 dir = normalize(FALL), side = normalize(cross(dir, toCam)), up = cross(side, toCam / dist);
  up *= sign(dot(up, dir));
  up = normalize(mix(up, dir, clamp(vHalf / vRadius, 0., 1.)));
  vec3 light = vec3(0.); float hidden = 0.; vec3 nearest = uLampAt;
  for (int i = 0; i < uRows; i++) {
    vec3 q = at - vec3(uRow[i].x, 0., uRow[i].y);
    if (max(abs(q.x), abs(q.z)) < A + .09 && q.y < 2.42 + uLift) hidden = 1.;
    vec3 d = q - uLampAt; float d2 = dot(d, d); if (d2 > 90.) continue;
    float mu = dot(d / sqrt(d2), toCam / dist),
      phase = .22 + 2.6 * pow(max(mu, 0.), 5.) + .25 * pow(max(-mu, 0.), 3.);
    light += lampOf(i) * (i == 0 ? through(q) : .7) * phase / (d2 + .5);
  }
  vLight = light * 1.9 + sky(vec3(0.)) * .8;
  vFade = smoothstep(.22, .6, dist) * min(1., size / vRadius) * (1. - hidden) * smoothstep(17., 9., dist);
  vQuad = aQuad; vec3 p = at + side * aQuad.x * vRadius + up * aQuad.y * (vRadius + vHalf);
  vec4 c = uVP * vec4(at, 1.), l = uVP * vec4(uLampAt, 1.); vAt = c.xy / c.w * .5 + .5;
  vToLamp = normalize((l.xy / l.w - c.xy / c.w) * vec2(uRes.x / uRes.y, 1.) + 1e-4);
  gl_Position = hidden > .5 || dist < .2 ? vec4(2., 2., 2., 1.) : uVP * vec4(p, 1.);
}`;
  const rainFragment = `${COMMON}
in vec2 vQuad; in vec3 vLight; in float vRadius, vHalf, vPixels, vFade; in vec2 vAt, vToLamp;
uniform sampler2D uBehind; out vec4 frag;
void main() {
  float y = vQuad.y * (vRadius + vHalf), past = max(abs(y) - vHalf, 0.) * sign(y);
  float still = 1. - clamp(vHalf / vRadius * .4, 0., 1.);
  vec2 q = vec2(vQuad.x, mix(past / vRadius, vQuad.y, still * smoothstep(3., 7., vPixels)));
  float r = length(q); if (r > 1.) discard;
  float close = smoothstep(1.8, 6., vPixels); // a drop right before the camera smears into something wide and faint
  float streak = (1. - r * r) * (1. - abs(vQuad.y) * .55) * mix(1., .26 * smoothstep(1., .3, abs(vQuad.y)), close);
  vec3 c = vLight * .34 * streak; float a = .10 * streak;
  if (vPixels > 1.6 && still > .02) {
    // A bead is a lens as well: the street stands in it upside down, small and sharp, and the lamp glints on it once.
    float big = smoothstep(2.4, 7., vPixels), wide = mix(.08, .30, big), rim = smoothstep(.5, 1., r);
    vec2 to = vAt - q * (.35 + .65 * r) * wide * vec2(uRes.y / uRes.x, 1.);
    vec3 back = textureLod(uBehind, clamp(to, .002, .998), max(log2(wide * uRes.y / vPixels), 1.2)).rgb;
    float shine = smoothstep(mix(.85, .26, big), .0, length(q - vToLamp * .5 * big)), far = smoothstep(.35, .95, dot(q, -vToLamp)) * rim * big;
    vec3 bead = back * (1.25 - .85 * rim) + vLight * (3.4 * shine * shine + .5 * far + .12 * smoothstep(.8, 1., r));
    float edge = smoothstep(1., 1. - 1.5 / vPixels, r);
    c = mix(c, bead * edge, still); a = mix(a, .82 * edge, still);
  }
  frag = vec4(c * vFade, a * vFade);
}`;

  // ---- Recodeing-chan, in the light of the booth. booth-chan-looks.js knows what she is made of. ----
  const { skin, paint } = window.boothChanLooks || { skin: "", paint: "" };
  const chanVertex = `${COMMON}${skin}
uniform vec4 uAt; uniform vec2 uStreet; uniform float uFlip; // her place in the booth and her height, and where the booth is
out vec3 vSheet, vPos, vWorld, vNormal; out vec2 vMark; flat out int vKind;
void main() {
  vec3 p, n; boned(p, n); vNormal = n; vSheet = sheet(); vKind = int(aMark.x); vMark = vec2(aMark.y, openness(p, n));
  vPos = uAt.xyz + p * uAt.w; vWorld = vPos + vec3(uStreet.x, 0., uStreet.y);
  gl_Position = uVP * vec4(vWorld.x, vWorld.y * uFlip, vWorld.z, 1.);
}`;
  const chanFragment = `${COMMON}${GONE}${paint}
in vec3 vSheet, vPos, vWorld, vNormal; in vec2 vMark; flat in int vKind;
uniform vec4 uLook, uMood; uniform vec3 uScreenLight; uniform int uSeat; out vec4 frag;
void main() {
  if (isGone(uSeat)) discard;
  Stuff m = stuff(vKind, vSheet, vMark.x, max(length(fwidth(vSheet)) * .8, .35), uLook, uMood);
  vec3 v = normalize(uCam - vWorld), n = normalize(vNormal); if (dot(n, v) < 0.) n = -n;
  vec3 l = uLampAt - vPos, lamp = lampOf(uSeat); float d2 = dot(l, l) + .05, open = vMark.y; vec3 dir = l / sqrt(d2);
  vec3 lit = lamp * through(vPos) / d2; float soak = .38 + .34 * m.warm, key = max((dot(n, dir) + soak) / (1. + soak), 0.);
  // the panes and the shelf send some of it back, most of it from where we stand
  float front = .5 + .5 * dot(n, normalize(vec3(v.x, .25, v.z))), hazy = pow(1. - max(dot(n, v), 0.), 2.6);
  vec3 c = m.colour * (lit * key * key * .36 * mix(.3, 1., open) + lamp * (.016 + .05 * front * front) * (.25 + .75 * open));
  vec3 s = vec3(.217, 1.178, -.15) - vPos; float near = dot(s, s) + .03; // the phone's own screen
  c += m.colour * uScreenLight * uRow[uSeat].z * max(dot(n, s) / sqrt(near), 0.) / near * .011 * open;
  c *= mix(vec3(1.), vec3(1.06, .93, .87), m.warm * (1. - key));
  float gloss = pow(max(dot(n, normalize(dir + v)), 0.), mix(70., 6., m.rough)) * mix(.12, .010, m.rough);
  c += lit * open * (gloss + m.fuzz * hazy * .055 * (m.colour + .1)) + m.colour * sky(n) * 2.;
  frag = vec4(air(c, vWorld), 1.);
}`;

  // ---- the sky, and the outline of a town in the haze ----
  const skyVertex = `${COMMON}
layout(location=0) in vec2 aPos; uniform vec3 uRight, uUp, uForward; uniform vec4 uLens; uniform float uFlip;
out vec3 vRay; out vec2 vSpot;
void main() {
  vRay = uForward + uRight * (aPos.x - uLens.z) / uLens.x + uUp * (aPos.y - uLens.w) / uLens.y;
  vRay.y *= uFlip; vSpot = aPos; gl_Position = vec4(aPos, 0., 1.);
}`;
  const skyFragment = `${COMMON}
in vec3 vRay; in vec2 vSpot; uniform vec4 uTower[2]; uniform vec2 uGround; uniform uvec4 uLit; uniform float uFlip;
out vec4 frag;
// A tower is [left, right, roof, light] on the screen. It rises from the horizon at uGround.x, and a floor is uGround.y tall.
vec4 tower(int i, vec2 p) {
  vec4 t = uTower[i]; if (t.y <= t.x || p.x < t.x || p.x > t.y || p.y > t.z || p.y < uGround.x) return vec4(0.);
  vec2 g = vec2((p.x - t.x) / (t.y - t.x) * 9. - .5, (t.z - p.y) / uGround.y - .7), cell = floor(g), f = fract(g);
  int n = int(cell.y) * 8 + int(cell.x);
  float low = smoothstep(.45, .0, (p.y - uGround.x) / max(t.z - uGround.x, .01));
  vec3 wall = mix(vec3(.0068, .0092, .0098) * (.86 + .28 * step(.16, f.y) * step(f.y, .84)), HAZE() * 1.05, low * .8)
    + vec3(.010, .015, .016) * (smoothstep(.10, .0, (p.x - t.x) / (t.y - t.x)) + .6 * smoothstep(.012, .0, t.z - p.y));
  if (cell.x < 0. || cell.x > 7. || cell.y < 0. || cell.y > 7.) return vec4(wall, 1.);
  uint bits = n < 32 ? (i == 0 ? uLit.x : uLit.z) : (i == 0 ? uLit.y : uLit.w);
  float on = float((bits >> uint(n & 31)) & 1u), pane = band(f.x, .13, .87, .03) * band(f.y, .15, .85, .035);
  // Somebody's room: a lamp on the ceiling, a blind that is partly down, and a desk or a shelf against the light.
  float a = hash(cell + float(i) * 5. + .3), b = hash(cell * 1.7 + float(i) * 3. + 8.1), soft = fwidth(f.x) * 1.2 + .01;
  float lamp = .62 + .55 * exp(-pow((f.x - .3 - .4 * a) * 3.2, 2.)) * exp(-(f.y - .15) * 3.4) - .20 * f.y;
  float slats = step(.62, b) * step(f.y, .22 + .5 * a), wide = .16 + .22 * b, high = .80 - .20 * a * a;
  float desk = smoothstep(wide + soft, wide - soft, abs(f.x - .22 - .56 * a)) * smoothstep(high - soft, high + soft, f.y);
  lamp *= (1. - slats * (.34 + .16 * step(.5, fract(f.y * 13.)))) * (1. - .62 * desk);
  vec3 light = mix(vec3(.94, 1., .96), vec3(.30, 1., .62), i == 0 ? 1. : 0.) * (.38 + .34 * a) * lamp * 1.25;
  vec3 glass = vec3(.0125, .0180, .0190) * (1.45 - .9 * f.y) + HAZE() * .30;
  return vec4(mix(wall, mix(glass, light * t.w, on), pane), 1.);
}
void main() {
  vec3 d = normalize(vRay); float turn = atan(d.x, -d.z), up = d.y; vec3 c = sky(d);
  for (int k = 0; k < 3; k++) {
    float wide = 34. + float(k) * 21., x = turn * wide + float(k) * 11., id = floor(x),
      h = hash(vec2(id, float(k) + 2.)),
      tall = (.022 + .105 * h * h) * (1.15 - .28 * float(k)) * (.55 + .45 * noise(vec2(turn * 3., float(k)))),
      f = fract(x);
    float block = smoothstep(tall + .0045, tall - .0045, up) * smoothstep(.0, .014, min(f, 1. - f) + .006),
      mist = exp(-max(up, 0.) * 34.);
    vec3 wall = mix(vec3(.0012, .0017, .0020), HAZE(), clamp(mist * .95 + .12 - .06 * float(k), 0., 1.));
    vec2 w = vec2(f * (3. + floor(h * 4.)), up * 210.), cell = floor(w), in_ = fract(w);
    float on = step(.87, hash(cell + id * 3.1 + float(k) * 17.)) * smoothstep(.42, .05, length((in_ - .5) * vec2(1., .9)))
      * step(.05, f) * step(f, .95) * step(up, tall - .008) * smoothstep(.004, .02, up);
    vec3 pane = mix(vec3(.9, .96, .95),
      hash(cell + id) > .86 ? vec3(.2, 1., .55) : vec3(1., .86, .66), step(.62, hash(cell * 1.7 + id)));
    c = mix(c, wall + pane * on * (.05 + .22 * pow(hash(cell + 9.), 2.)), block * (.62 + .16 * float(k)));
  }
  // The town's light hangs in the wet air behind the towers.
  c += vec3(.0105, .0165, .0155) * uTower[0].w * exp(-abs(up) * 4.2) * (.55 + .9 * noise(vec2(turn * 5. + uNow * .01, up * 6.)));
  vec2 spot = vec2(vSpot.x, uFlip > 0. ? vSpot.y : 2. * uGround.x - vSpot.y);
  for (int i = 0; i < 2; i++) { vec4 t = tower(i, spot); c = mix(c, t.rgb, t.a); }
  frag = vec4(c + glows(d, 90.), 1.);
}`;

  // ---- lights of a town, far off and out of focus ----
  const cityVertex = `${COMMON}
layout(location=0) in vec2 aQuad; layout(location=1) in vec4 aSeed; layout(location=2) in vec4 aGlow;
uniform float uFlip; out vec2 vQuad; out vec3 vGlow;
void main() {
  vec3 at = aSeed.xyz; vec4 c = uVP * vec4(at.x, at.y * uFlip, at.z, 1.);
  float blink = aGlow.w > .5 ? .35 + .65 * smoothstep(-.2, .6, sin(uNow * 1.6 + aSeed.x))
    : .88 + .12 * sin(uNow * (.6 + fract(at.x)) + at.x * 3.);
  vGlow = aGlow.rgb * blink; vQuad = aQuad; c.xy += aQuad * aSeed.w * c.w * vec2(uRes.y / uRes.x, 1.);
  gl_Position = c;
}`;
  const cityFragment = `${COMMON}
in vec2 vQuad; in vec3 vGlow; out vec4 frag;
void main() { float r = length(vQuad); float a = smoothstep(1., .86, r) * (.62 + .38 * smoothstep(.55, .95, r)); frag = vec4(vGlow * a, 0.); }`;

  // ---- glow, tone and grain ----
  const flatVertex = `#version 300 es
layout(location=0) in vec2 aPos; out vec2 vUV;
void main() { vUV = aPos * .5 + .5; gl_Position = vec4(aPos, 0., 1.); }`;
  const flat_ = `#version 300 es
precision highp float; precision highp sampler2D; in vec2 vUV; out vec4 frag; uniform sampler2D uFrom, uGlow; uniform vec2 uStep;
uniform float uAmount, uNow, uDim; uniform vec4 uTint;
`;
  const down = `${flat_} void main() {
  vec3 c = texture(uFrom, vUV).rgb * 4.;
  for (int i = 0; i < 4; i++) c += texture(uFrom, vUV + uStep * (vec2(i & 1, i >> 1) * 2. - 1.)).rgb; c /= 8.;
  frag = vec4(uAmount > 0. ? c * smoothstep(uAmount * .4, uAmount * 2., max(c.r, max(c.g, c.b))) : c, 1.); }`;
  const up = `${flat_} void main() {
  vec3 c = vec3(0.);
  for (int y = -1; y <= 1; y++) for (int x = -1; x <= 1; x++)
    c += texture(uFrom, vUV + uStep * vec2(x, y)).rgb * float((2 - abs(x)) * (2 - abs(y)));
  frag = vec4(c / 16. * uAmount, 1.); }`;
  const last = `${flat_}
float hash(vec2 p) { p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
void main() {
  vec3 c = texture(uFrom, vUV).rgb + texture(uGlow, vUV).rgb * uAmount; c *= uDim;
  c = c * (2.51 * c + .03) / (c * (2.43 * c + .59) + .14); c = pow(clamp(c, 0., 1.), vec3(1. / 2.2));
  float g = dot(c, vec3(.3, .59, .11)); c = mix(vec3(g), c, 1.12); c = mix(c, c * c * (3. - 2. * c), .28);
  vec2 q = vUV - .5; c *= 1. - .55 * dot(q, q) * uTint.w;
  c += (hash(gl_FragCoord.xy + fract(uNow) * 71.) - .5) * .020; frag = vec4(c, 1.);
}`;

  return {
    COMMON,
    solid: [solidVertex, solidFragment],
    road: [roadVertex, roadFragment],
    pane: [paneVertex, paneFragment],
    water: [waterVertex, waterFragment],
    rain: [rainVertex, rainFragment],
    chan: [chanVertex, chanFragment],
    city: [cityVertex, cityFragment],
    sky: [skyVertex, skyFragment],
    down: [flatVertex, down],
    up: [flatVertex, up],
    last: [flatVertex, last],
  };
})();
