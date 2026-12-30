// More shaders for the booth: a command in flight, the drops it breaks into, the next request before it is sent, and
// water that no longer fits. Each one is a pair: [vertex, fragment].
(function () {
  "use strict";
  const { boothShaders: shaders } = window;
  if (!shaders) return;
  const { COMMON } = shaders;

  /* Where a letter is. It leaves the phone's screen and flies to its place on a wall. */
  const PATH = `
uniform vec4 uFly;  // seconds since it set off, how it ends (0: the wall stops it, 1: it gets out, 2: it comes back), letters, lines
uniform vec3 uTo;   // which way the wall faces, how high the middle of the text is, letters in a line
uniform vec3 uTone;
const vec2 CELL = vec2(.047, .073);
const float FLIGHT = .74, NEXT = .014, ROUND = 1.9;
vec2 spot(int i) { return vec2(float(i % 16), float(i / 16)); }
vec3 facing(vec3 p, float a) { float c = cos(a), s = sin(a); return vec3(p.x * c + p.z * s, p.y, p.z * c - p.x * s); }
vec3 onScreen(vec2 at) { return vec3(.217 + (at.x - 7.5) * .0076, 1.196 - at.y * .0125, -.178); }
vec3 onWall(vec2 at) {
  return facing(vec3((at.x - (uTo.z - 1.) * .5) * CELL.x, uTo.y + ((uFly.w - 1.) * .5 - at.y) * CELL.y, A - .016), uTo.x);
}
vec3 curve(vec3 a, vec3 b, vec3 c, vec3 d, float t) {
  float k = 1. - t; return a * k * k * k + b * 3. * k * k * t + c * 3. * k * t * t + d * t * t * t;
}`;

  const flightVertex = `${COMMON}${PATH}
layout(location=0) in vec2 aQuad; uniform float uFlip; out vec2 vUV; out vec3 vLight; out vec3 vWorld;
void main() {
  int i = gl_InstanceID; vec2 at = spot(i); float t = uFly.x - float(i) * NEXT, r = hash(at + 3.);
  vec3 from = onScreen(at), to = onWall(at), out_ = facing(vec3(0., 0., 1.), uTo.x), p; float size = 1., turn = uTo.x, light = 1.;
  vec2 stretch = vec2(1.); vec3 tone = MINT * 1.25 + .10;
  if (uFly.y > 1.5) { // once around the booth and home again
    float u = clamp(t / ROUND, 0., 1.), k = u * u * (3. - 2. * u), a = .9 + 6.2832 * k, away = smoothstep(0., .22, u) * (1. - smoothstep(.78, 1., u));
    p = mix(from, vec3(sin(a) * .30, 1.47 + .10 * sin(3.1416 * u), cos(a) * .30), away);
    size = mix(.19, .92, away); turn = mix(u > .5 ? 6.2832 : 0., a, away); light = smoothstep(0., .06, u) * (1. - smoothstep(.95, 1., u));
  } else {
    float u = clamp(t / FLIGHT, 0., 1.), k = u * u * (1.6 - .6 * u), after = max(t - FLIGHT, 0.);
    p = curve(from, from + vec3(0., .07, .36), to - out_ * .34 + vec3(0., .10, 0.), to, k);
    size = mix(.19, 1., smoothstep(0., .8, k)); turn = uTo.x * smoothstep(.1, .85, k);
    light = smoothstep(0., .08, u); tone = mix(tone, uTone * 1.5 + .06, smoothstep(.72, 1., k));
    if (uFly.y < .5) { stretch = vec2(1. + after * 5., 1. - after * 3.); light *= 1. - smoothstep(.0, .13, after); }
    else {
      p += out_ * 1.5 * (1. - exp(-after * 1.5)) + vec3((r - .5) * .5, .12 - after * 1.5 * (.6 + r), 0.) * after;
      turn += (r - .5) * 3. * after; light *= 1. - smoothstep(.55, 1.35, after + r * .3);
    }
  }
  vec2 q = aQuad * CELL * .5 * size * stretch; p += facing(vec3(q, 0.), turn);
  vUV = (at + vec2(aQuad.x, -aQuad.y) * .5 + .5) / vec2(16., 3.); vLight = tone * light * step(0., t) * 1.7; vWorld = p;
  gl_Position = light < .004 || t < 0. ? vec4(2., 2., 2., 1.) : uVP * vec4(p.x, p.y * uFlip, p.z, 1.);
}`;
  const flightFragment = `${COMMON}
in vec2 vUV; in vec3 vLight, vWorld; uniform sampler2D uText; out vec4 frag;
void main() { float a = texture(uText, vUV).r; frag = vec4(vLight * a, a * .5 * max(vLight.g, vLight.r)); }`;

  const sprayVertex = `${COMMON}${PATH}
layout(location=0) in vec2 aQuad; uniform float uFlip; out vec2 vQuad; out vec3 vLight;
void main() {
  float id = float(gl_InstanceID); vec2 a = hash2(vec2(id, 1.3)), b = hash2(vec2(id, 7.9)), c = hash2(vec2(id, 21.7));
  float line = a.x * uFly.w; int i = int(line) * 16 + int(fract(line) * uTo.z); vec2 at = spot(i); float t = uFly.x - float(i) * NEXT - FLIGHT, life = .45 + .95 * c.x;
  vec3 out_ = facing(vec3(0., 0., 1.), uTo.x), side = facing(vec3(1., 0., 0.), uTo.x);
  float back = uFly.y < .5 ? -1. : 1.;
  vec3 v = out_ * back * (.05 + 1.0 * b.x * b.x) + side * (b.y - .5) * 1.7 + vec3(0., (c.y - .22) * 1.5, 0.);
  vec3 p = onWall(at) + side * (a.y - .5) * CELL.x * .8 + vec3(0., (c.x - .5) * CELL.y * .7, 0.) + v * t * exp(-t * 1.1) - vec3(0., 2.6 * t * t, 0.);
  vec3 toCam = uCam - p; float px = length(toCam) * uPixel, r = max(.0016 + .0034 * b.x * c.x, px * .75);
  vec3 right = normalize(cross(vec3(0., 1., 0.), toCam)); vec3 up = vec3(0., 1., 0.);
  float fade = 1. - smoothstep(life * .5, life, t); vQuad = aQuad; vLight = mix(uTone, vec3(1.), .35 * a.y) * fade * 1.9;
  bool isOff = t < 0. || t > life || uFly.y > 1.5 || p.y < .1;
  p += right * aQuad.x * r + up * aQuad.y * r * (1. + 9. * min(t, .5)); gl_Position = isOff ? vec4(2., 2., 2., 1.) : uVP * vec4(p.x, p.y * uFlip, p.z, 1.);
}`;
  const sprayFragment = `${COMMON}
in vec2 vQuad; in vec3 vLight; out vec4 frag;
void main() { float r = dot(vQuad, vQuad); if (r > 1.) discard; frag = vec4(vLight * (1. - r), .3 * (1. - r)); }`;

  // ---- the next request, at its worst. It stands on what is spent, and the roof is the limit ----
  const ghostVertex = `${COMMON}
layout(location=0) in vec3 aPos; layout(location=1) in vec3 aNormal; uniform vec4 uNext; uniform float uFlip;
out vec3 vPos, vBox, vWorld; out float vTop;
void main() {
  vBox = aPos; vTop = step(.5, aNormal.y);
  vPos = vec3(aPos.x * .428, .072 + uNext.x + aPos.y * uNext.y, aPos.z * .428); vWorld = vPos + vec3(uRow[0].x, 0., uRow[0].y);
  gl_Position = uVP * vec4(vWorld.x, vWorld.y * uFlip, vWorld.z, 1.);
}`;
  const ghostFragment = `${COMMON}
in vec3 vPos, vBox, vWorld; in float vTop; uniform vec4 uNext; out vec4 frag; // uNext: its foot, its height, how much it shows, one step of ten cents
void main() {
  vec2 q = abs(vBox.xz); float wide = fwidth(vPos.y) + .0015, edge = smoothstep(.972, .99, min(q.x, q.y));
  float steps = abs(fract((vPos.y - .072) / uNext.w + .5) - .5) * uNext.w, line = smoothstep(wide * 1.6, wide * .5, steps) * (1. - vTop) * step(wide * 5., uNext.w);
  float rim = vTop > .5 ? smoothstep(.955, .985, max(q.x, q.y)) : smoothstep(wide * 2., wide * .6, uNext.x + uNext.y + .072 - vPos.y);
  float over = smoothstep(2.02, 2.05, vPos.y), high = 1. - smoothstep(3.0, 5.4, vPos.y);
  vec3 tone = mix(MINT, STOP * 1.1, over); float run = .5 + .5 * sin((vPos.y * 9. - uNow * 2.6) + (vPos.x + vPos.z) * 7.);
  float a = (.035 + .025 * run + .30 * edge + .16 * line + .55 * rim) * high * uNext.z;
  frag = vec4(tone * a * mix(.75, 1.25, over), a * .22);
}`;

  // ---- water that no longer fits runs down the outside ----
  const spillVertex = `${COMMON}
layout(location=0) in vec3 aPos; layout(location=1) in vec3 aNormal; uniform float uFlip; out vec3 vPos, vNormal, vWorld; flat out float vMuch; flat out int vSeat;
void main() {
  vec4 row = uRow[gl_InstanceID], more = uMore[gl_InstanceID]; vMuch = more.z; vSeat = gl_InstanceID; vNormal = aNormal;
  float wide = .505 + .03 * (1. - aPos.y); vPos = vec3(aPos.x * wide, .03 + aPos.y * 2.04, aPos.z * wide); vWorld = vPos + vec3(row.x, 0., row.y);
  gl_Position = vMuch < .01 || aNormal.y > .5 ? vec4(2., 2., 2., 1.) : uVP * vec4(vWorld.x, vWorld.y * uFlip, vWorld.z, 1.);
}`;
  const spillFragment = `${COMMON}
in vec3 vPos, vNormal, vWorld; flat in float vMuch; flat in int vSeat; out vec4 frag;
void main() {
  float u = (abs(vNormal.x) > .5 ? vPos.z : vPos.x) + vNormal.x * 3. + vNormal.z * 7., t = uNow * 2.2, y = vPos.y;
  float wave = noise(vec2(u * 9., y * .8 + t * .6)) * .06, thread = noise(vec2((u + wave) * 58., y * 1.7 + t)),
    body = noise(vec2((u + wave) * 13., y * .7 + t * .8));
  float much = smoothstep(.62 - .34 * vMuch, .92 - .30 * vMuch, body * .62 + thread * .46), top = smoothstep(2.0, 2.07, y);
  much = max(much, top * .9) * smoothstep(0., .25, vMuch);
  vec3 lamp = lampOf(vSeat); float sharp = pow(clamp(thread * 1.25 - .25, 0., 1.), 5.);
  frag = vec4(air(lamp * (.018 + .10 * sharp + .03 * top), vWorld) * much, much * .42);
}`;

  Object.assign(shaders, {
    flight: [flightVertex, flightFragment],
    spray: [sprayVertex, sprayFragment],
    ghost: [ghostVertex, ghostFragment],
    spill: [spillVertex, spillFragment],
  });
})();
