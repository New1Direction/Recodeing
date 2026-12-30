/* What Recodeing-chan looks like up close: felt, leather, thread, hair and her face, painted by the graphics card
   from where each point lies on her model sheet. booth-shaders.js puts the light of the street on top. */
window.boothChanLooks = (() => {
  "use strict";

  /* Her points are moved by up to four bones. uBone holds three rows for each. */
  const skin = `
layout(location=0) in vec3 aPlace; layout(location=1) in vec3 aNormal; layout(location=2) in vec2 aMark;
layout(location=3) in vec4 aJoint; layout(location=4) in vec4 aWeight;
const int BONES = 47;
uniform vec4 uBone[BONES * 3]; uniform vec3 uHands[2]; uniform sampler2D uShade;
void boned(out vec3 place, out vec3 normal) {
  vec4 rows[3] = vec4[3](vec4(0.), vec4(0.), vec4(0.));
  for (int i = 0; i < 4; i++) {
    int b = int(aJoint[i]) * 3;
    for (int r = 0; r < 3; r++) rows[r] += uBone[b + r] * aWeight[i];
  }
  vec4 p = vec4(aPlace, 1.); place = vec3(dot(rows[0], p), dot(rows[1], p), dot(rows[2], p));
  normal = normalize(vec3(dot(rows[0].xyz, aNormal), dot(rows[1].xyz, aNormal), dot(rows[2].xyz, aNormal)));
}
/* How much of the sky each point sees. Worked out once and kept in a small picture, a pixel for a point; only her
   hands move enough to be added here. */
float openness(vec3 p, vec3 n) {
  int wide = textureSize(uShade, 0).x;
  float open = texelFetch(uShade, ivec2(gl_VertexID % wide, gl_VertexID / wide), 0).r;
  if (aMark.y > .99 && (aMark.x == 7. || aMark.x == 11.)) return open;
  for (int i = 0; i < 2; i++) {
    vec3 to = uHands[i] - p; float far = dot(to, to);
    open *= 1. - min(.0028 / far, .8) * clamp(dot(n, to) / sqrt(far) * .7 + .3, 0., 1.);
  }
  return open;
}
/* Back to the pixels of the model sheet: x and y from the front, z from the side. */
vec3 sheet() { return vec3(420. + aPlace.x * 1198., 1216. - aPlace.y * 1198., 385. + aPlace.z * 1198.); }
`;

  const paint = `
const int HOOD = 0, LINING = 1, MINTY = 2, CLOTH = 3, SKIN = 4, HAIR = 5, TIPS = 6, SHIRT = 7, BOOTS = 8, TAIL = 9,
  THREAD = 10, HAND = 11, BUTTON = 12, FACE = 13;
struct Stuff { vec3 colour; float rough, fuzz, warm, glow; };
vec3 ink(float r, float g, float b) { return pow(vec3(r, g, b) / 255., vec3(2.2)); }
float inside(float far, float soft) { return clamp(.5 - far / soft, 0., 1.); }
float oval(vec2 p, vec2 r) { return (length(p / r) - 1.) * min(r.x, r.y); }
float stroke(float far, float half_, float soft) { return inside(abs(far) - half_, soft); }
float dome(float x, float rx, float ry, float n) { return pow(max(1. - pow(min(abs(x) / rx, 1.), n), 0.), 1. / n) * ry; }

/* uLook: where she looks (x, y) and how far her right and left eye are open.
   uMood: smile, brow, mouth open, blush. */
vec3 eye(vec2 e, float gaze, float up, float open, float smile, vec3 skin, float soft) {
  vec3 c = skin, dark = ink(46., 40., 42.);
  // the lid comes down over the eye and takes the lashes along
  float sees = mix(8., 60., smoothstep(.0, .3, open)); // as the lid comes down, nothing is left under it
  float low = -6. - dome(e.x - 6., e.x > 6. ? 52. : 50., 35., 2.);
  float top = -15.4 - dome(e.x - 8., e.x > 8. ? 69. : 48., 41.6, e.x > 8. ? 1.4 : 2.3);
  float shut = 25. - .0052 * (e.x - 6.) * (e.x - 6.);
  float lid = mix(shut, low, open), thick = mix(5.5, low - top, smoothstep(.0, .7, open));
  float white = max(max(oval(e - vec2(7.4 - .1 * e.y, -1.), vec2(47.6, 43.5)), lid - e.y), e.y - sees);
  c = mix(c, mix(ink(214., 200., 198.), ink(246., 239., 235.), smoothstep(-34., -6., e.y)), inside(white, soft));
  vec2 i = e - vec2(gaze, up);
  float rim = oval(i, vec2(34.4, 42.)), ball = max(rim, max(lid - e.y, white - 1.5));
  vec3 iris = mix(ink(74., 69., 72.), ink(106., 98., 101.), smoothstep(-14., 12., i.y));
  iris = mix(iris, mix(ink(148., 132., 134.), ink(104., 95., 99.), smoothstep(14., 40., i.y)), inside(oval(i - vec2(-1., 39.), vec2(24., 22.5)), soft * 2.) * .8);
  iris = mix(iris, ink(64., 59., 62.), inside(oval(i - vec2(-4.2, 0.), vec2(7.6, 15.6)), soft) * .6);
  iris = mix(iris, ink(54., 49., 52.), stroke(rim + .6, .6, soft) * .9);
  iris = mix(iris, ink(40., 35., 38.), smoothstep(-26., -44., e.y - lid + low) * .55);
  c = mix(c, iris, inside(ball, soft));
  c = mix(c, vec3(1.05), inside(max(oval(i - vec2(-7., -23.), vec2(6.9, 8.1)), lid - e.y), soft));
  // lashes: a band over the eye, and a wing at its outer end
  float ends = max(-39. - e.x, e.x - mix(56., 78., open)), low_ = mix(lid, min(lid, -14.6), step(54.5, e.x) * smoothstep(.0, .5, open));
  float band = max(max(lid - thick - e.y, e.y - low_), ends), w = clamp((e.y + 15.6) / 30.7, 0., 1.);
  float wing = max(max(51. + 3.6 * (1. - w) + 8. * w * (1. - w) - e.x, (e.x - 51. - 25.9 * pow(1. - w, 1.7)) * .75), max(-18. - e.y, e.y - 15.1));
  float lash = max(inside(band, soft), inside(wing, soft) * smoothstep(.35, .8, open));
  c = mix(c, mix(dark, ink(74., 65., 68.), smoothstep(10., 0., abs(e.y - lid + thick * .6)) * .5 * open), lash);
  // a fold over the lid
  float fold = e.y + 63. - .0105 * (e.x - 6.) * (e.x - 6.) * step(e.x, 6.) - .02 * (e.x - 6.) * (e.x - 6.) * step(6., e.x);
  c = mix(c, ink(204., 142., 120.), stroke(fold, .9, soft) * smoothstep(-31., -24., e.x) * smoothstep(13., 4., e.x) * .6 * open);
  // eyes shut with a smile
  float arc = e.y + 6. - .0088 * (e.x - 6.) * (e.x - 6.);
  vec3 glad = mix(skin, dark, inside(max(abs(arc) - 3.6 * sqrt(max(1. - pow((e.x - 6.) / 47., 2.), 0.)) - .4, abs(e.x - 6.) - 46.), soft));
  return mix(c, glad, smile);
}
float browOf(vec2 e, float up, float soft) {
  float far = e.y + 109. + up - .0042 * (e.x + 14.) * (e.x + 14.) + up * .02 * e.x;
  return inside(max(abs(far) - 3.6 * smoothstep(38., -8., e.x), abs(e.x - 5.) - 32.), soft);
}
vec3 face(vec2 s, float soft, vec4 look_, vec4 mood) {
  float isLeft = step(420.4, s.x);
  vec2 e = vec2(abs(s.x - 420.4) - 91.5, s.y - 508.5);
  vec3 c = mix(ink(251., 228., 211.), ink(247., 214., 196.), smoothstep(560., 640., s.y));
  c = mix(c, ink(243., 168., 146.), exp(-dot((e - vec2(33., 57.)) / vec2(34., 21.), (e - vec2(33., 57.)) / vec2(34., 21.))) * (.5 + .5 * mood.w));
  // a few fine strokes in the blush
  float hatch = 9.; for (int k = 0; k < 4; k++) { vec2 q = e - vec2(-1. + float(k) * 8.6, 61.5); hatch = min(hatch, max(abs(q.x + (isLeft - .5) * q.y), abs(q.y) - 6.5 + float(k == 0) * 2.)); }
  c = mix(c, ink(222., 150., 130.), inside(hatch - .35, soft) * .34);
  c = eye(e, isLeft > .5 ? look_.x : -look_.x, look_.y, isLeft > .5 ? look_.w : look_.z, mood.x, c, soft);
  c = mix(c, ink(58., 50., 52.), browOf(e, mood.y, soft));
  // a small mouth: high in the middle, and rounder the more it opens
  vec2 m = vec2(s.x - 420.4, s.y - 582.); float wide = 7.6 + 2. * mood.z + 4. * mood.x, tall = 6.8 + 5. * mood.z;
  float aside = sqrt(m.x * m.x + 5.) - 2.24, roof = mix(4.6 - (tall + 4.6) * (1. - aside / wide), -3.5, mood.x),
    floor_ = 5.4 + 3. * mood.z + mood.x * 4. - m.x * m.x * mix(.012, .075, mood.x);
  float gap = max(max(roof - m.y, m.y - floor_), abs(m.x) - wide);
  return mix(c, mix(ink(196., 104., 92.), ink(232., 148., 132.), smoothstep(-6., 5., m.y)), inside(gap - .6, soft * 1.3));
}

float line_(float far, float half_, float soft) { return stroke(far, half_, soft) * min(1., 2. * half_ / soft); }
/* The colour and the feel of one point. s is its place on the sheet and b its place across a lock of hair, or along
   the hood. */
Stuff stuff(int kind, vec3 s, float b, float soft, vec4 look_, vec4 mood) {
  float dx = abs(s.x - 420.), felt = fbm(s.xy * .055 + s.z * .04) - .47, fine = noise(s.xy * .9 + s.z * .7) - .5;
  fine *= smoothstep(1.6, .5, soft);
  Stuff m = Stuff(vec3(.5), .8, .5, 0., 0.);
  if (kind == HOOD) {
    m.colour = ink(74., 68., 70.) * (1. + .32 * felt + .3 * fine);
    float seam = line_(dx, 1.4, soft) * step(s.z, 330.) + .6 * line_((b * 14. - 8.) * 46., .9, soft);
    m.colour *= 1. - .6 * min(seam, 1.);
  } else if (kind == LINING) m = Stuff(ink(44., 38., 41.) * (1. - .6 * smoothstep(.72, .95, b)), .9, .15, 0., 0.);
  else if (kind == MINTY) m = Stuff(ink(112., 205., 160.) * (1. + .16 * felt + .14 * fine), .62, .35, 0., 0.);
  else if (kind == CLOTH) {
    m.colour = ink(238., 220., 203.) * (1. + .15 * felt + .16 * fine);
    float t = clamp((s.y - 830.) / 228., 0., 1.), front = step(376., s.z), at = 102. + 100. * t - 52. * t * t;
    float seam = front * step(830., s.y) * step(s.y, 1056.) * (line_(dx - at, .9, soft) + .5 * line_(dx - at + 11., .7, soft));
    seam += line_(s.z - 351., .9, soft) * step(150., dx) * step(905., s.y) * step(s.y, 1056.);
    seam += front * line_(s.y - 818., .9, soft) * step(dx, 118.);
    m.colour *= mix(vec3(1.), vec3(.66, .58, .54), min(seam, 1.)); m.rough = .85;
  } else if (kind == HAIR) {
    m.colour = mix(ink(112., 103., 110.), ink(103., 93., 95.), smoothstep(250., 610., s.y));
    float comb = pow(abs(sin(3.1416 * (b * 2.6 + .3 + .12 * sin(s.y * .011 + b * 5.)))), 26.) * smoothstep(.03, .2, b) * smoothstep(.97, .8, b);
    m.colour *= (1. - .16 * comb) * (1. + .08 * (noise(vec2(b * 22., s.y * .009)) - .5)); m.rough = .62; m.fuzz = .35;
    vec2 e = vec2(abs(s.x - 420.4) - 91.5, s.y - 508.5);
    m.colour = mix(m.colour, ink(58., 50., 52.), browOf(e, mood.y, soft) * smoothstep(-2., 4., e.x) * step(470., s.z) * .8); // her brows show through
  } else if (kind == TIPS) { m = Stuff(ink(240., 224., 209.) * (1. + .1 * felt), .6, .3, .3, 0.); }
  else if (kind == SHIRT) { m.colour = ink(69., 63., 65.) * (1. + .3 * felt + .25 * fine); }
  else if (kind == BOOTS) {
    m = Stuff(ink(70., 63., 64.) * (1. + .2 * felt), .6, .3, 0., 0.);
    if (s.y > 1214.5) { // a paw on each sole
      vec2 p = vec2(dx - 94., s.z - 392.); float paw = oval(p - vec2(0., -22.), vec2(33., 26.));
      for (int i = 0; i < 4; i++) { float k = float(i) - 1.5; paw = min(paw, oval(p - vec2(k * 24., 34. - 7. * k * k), vec2(10., 14.))); }
      m.colour = mix(ink(64., 57., 58.), ink(104., 94., 96.), inside(paw, soft * 1.5)); m.rough = .8;
    }
  }
  else if (kind == TAIL) { m.colour = ink(82., 75., 80.) * (1. + .3 * felt + .3 * fine); m.fuzz = .7; }
  else if (kind == THREAD) m = Stuff(ink(252., 247., 240.), .6, .3, 0., 0.);
  else if (kind == HAND) m = Stuff(ink(250., 233., 221.) * (1. + .08 * felt), .75, .4, .6, 0.);
  else if (kind == BUTTON) m = Stuff(ink(58., 50., 53.), .32, .05, 0., 0.);
  else if (kind == FACE) m = Stuff(face(s.xy, soft, look_, mood), .7, .25, 1., 0.);
  else m = Stuff(ink(248., 222., 205.), .7, .25, 1., 0.);
  return m;
}
`;

  return { skin, paint };
})();
