// All GLSL of the film.
export const VERT = `varying vec2 v; void main(){ v = uv; gl_Position = vec4(position.xy, 0., 1.); }`;

const NOISE = `
float h21(vec2 p){ p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
float vn(vec2 p){ vec2 i = floor(p), f = fract(p); f = f*f*(3.-2.*f);
  return mix(mix(h21(i), h21(i+vec2(1,0)), f.x), mix(h21(i+vec2(0,1)), h21(i+vec2(1,1)), f.x), f.y); }
`;

// A plate is a picture and its depth: r nearness (0 sky, 1 nearest; water carries the
// nearness of what it mirrors), g water, b sky.
export const PLATE_GLSL = `
precision highp float;
varying vec2 v;
uniform float uTime, uLamp; uniform vec2 uShift; uniform vec4 uRings[5];
${NOISE}
vec3 plate(sampler2D tx, sampler2D dp, vec2 uv, vec4 P, out vec3 D){
  vec2 c = vec2(.5, P.x), s = uv;
  // Find the texel that the moved camera sees here: near things move more.
  for (int i = 0; i < 6; i++) {
    float n = texture2D(dp, clamp(s, .001, .999)).r;
    s = mix(s, (uv - c) / (1. + P.y * (.12 + n)) + c - uShift * (n - .25), .8);
  }
  s = clamp(s, .002, .998);
  D = texture2D(dp, s).rgb;
  vec2 q = s; float glint = 0.;
  float below = max(P.x - s.y, .0008);
  if (D.g > .02) {
    // Ripples, in the perspective of the water.
    vec2 w = vec2((s.x - .5) / below, 1. / below);
    float fade = smoothstep(.0, .06, below);
    float a = vn(w * vec2(5., 2.6) + vec2(uTime * .35, uTime * .8)) - .5, b = vn(w * vec2(11., 5.) - vec2(uTime * .5, uTime * 1.1)) - .5;
    vec2 r = vec2(a + b * .5, a * .6 - b) * .0035 * fade;
    for (int i = 0; i < 5; i++) {
      float age = uTime - uRings[i].z; if (age < 0. || age > 7.) continue;
      vec2 d = w - uRings[i].xy; d.y *= .55; float l = length(d), x = l - age * .85;
      float wave = sin(x * 16.) * exp(-x * x * 7.) * exp(-age * .55) * uRings[i].w;
      r += d / max(l, .05) * wave * .02 * vec2(1., 1.6) * smoothstep(0., .08, below); glint += max(0., wave) * .32;
    }
    q += r * D.g;
  }
  vec3 col = texture2D(tx, q).rgb;
  // Clouds drift: two copies that slide and take turns.
  float move = max(D.b, D.g * (1. - smoothstep(.0, .08, D.r)));
  vec2 dir = vec2(.016, .001 * (D.g > .5 ? -1. : 1.));
  if (P.z > .5) { float l = dot(col, vec3(.33)); float m = (1. - D.b) * smoothstep(.42, .62, l); move = max(D.b, m); if (D.b < .5) dir = vec2(.02, -.006) * (.4 + 2.5 * below); }
  if (move > .02) {
    float f = fract(uTime * .035), g = fract(f + .5);
    vec2 qa = q + dir * (f - .5) * move, qb = q + dir * (g - .5) * move;
    vec3 ea = texture2D(dp, qa).rgb, eb = texture2D(dp, qb).rgb;
    float ka = step(abs(ea.b - D.b), .15) * step(abs(ea.r - D.r), .1), kb = step(abs(eb.b - D.b), .15) * step(abs(eb.r - D.r), .1);
    vec3 ca = mix(col, texture2D(tx, qa).rgb, ka), cb = mix(col, texture2D(tx, qb).rgb, kb);
    vec3 fl = mix(ca, cb, abs(2. * f - 1.));
    col = mix(col, fl, move);
  }
  if (P.w > .9) {
    // The aurora breathes: curtains brighten and sway.
    float g = clamp((col.g - max(col.r, col.b) * .85) * 6., 0., 1.);
    float x = q.x + .01 * sin(uTime * .3 + q.x * 20.);
    float n = vn(vec2(x * 22. + uTime * .25, uTime * .22)) * .6 + vn(vec2(x * 70. - uTime * .4, uTime * .5)) * .4;
    col *= mix(1., .55 + 1.35 * n, g * move); col += col * g * move * .3;
  } else if (P.w > .1) {
    float st = smoothstep(.25, .6, dot(col, vec3(.33)));
    col *= 1. + .22 * move * (vn(q * vec2(1100., 620.) + uTime * .7) - .4) * (1. + st);
    col = pow(col, vec3(.88)) * 1.12;
    // One lit window by the water.
    if (uLamp > .001) {
      vec2 L = vec2(.692, P.x + .0125), d = (s - L) * vec2(1.778, 1.); float fl = .92 + .08 * sin(uTime * 3.1) * sin(uTime * 1.7);
      vec2 a = abs(d - vec2(0., .004)); float wall = step(a.x, .017) * step(a.y, .011), roof = step(abs(d.x) * .72 + (d.y - .015), .0155) * step(.0135, d.y);
      col = mix(col, vec3(.052, .040, .036) * (1. + 1.2 * smoothstep(.02, .0, length(d - vec2(.004, .004)))), max(wall, roof * .8));
      vec2 b = abs(d - vec2(.0045, .005)); float win = step(b.x, .0052) * step(b.y, .0045) * (1. - step(b.x, .0006)) * (1. - step(b.y, .0005));
      vec3 warm = vec3(1., .66, .28);
      col += uLamp * fl * (win * warm * 2.2 + warm * (.0000 + .00022 / (dot(d, d) + .0004)) * .34 + warm * .10 * exp(-dot(d, d) * 90.));
      float dy = P.x - s.y; float wob = (vn(vec2(s.y * 260. , uTime * 1.6)) - .5) * .02 * smoothstep(0., .2, dy);
      col += uLamp * fl * warm * D.g * exp(-pow(abs((s.x + wob - L.x)) * 190., 1.3)) * exp(-dy * 13.) * .95;
    }
  }
  return col + glint * D.g * (col * 1.6 + .1);
}
`;

export const COMPOSITE = `
uniform sampler2D tA, dA, tB, dB, t3D, tRefl; uniform vec4 pA, pB, cA, cB; uniform float uMix, uRefl; uniform vec3 uLeak; uniform vec2 uPx;
vec3 show(vec3 c){ c = c / (1. + max(vec3(0.), c - .8) * .55); return pow(max(c, 0.), vec3(1. / 2.2)); }
void main(){
  vec3 D, E; vec2 uv = (v - .5) * cA.xy + cA.zw;
  vec3 col = plate(tA, dA, uv, pA, D); float water = D.g; float hy = pA.x; vec2 pu = uv;
  if (uMix > .001) {
    vec2 ub = (v - .5) * cB.xy + cB.zw; vec3 cb = plate(tB, dB, ub, pB, E);
    float n = vn(v * vec2(7., 4.)) * .16;
    float w = smoothstep(0., .34, uMix * 1.52 - .62 * (1. - D.r) - n);
    vec3 flash = uLeak * (.5 * exp(-pow((v.x - 1.25 + uMix * 1.5) * 2.2, 2.)) + .22) * sin(uMix * 3.1416);
    col = mix(col, cb, w); col = 1. - (1. - clamp(col, 0., 1.)) * (1. - flash * .55);
    water = mix(D.g, E.g, w); if (w > .5) { hy = pB.x; pu = ub; }
  }
  if (uRefl > .5 && water > .01) {
    float below = max(hy - pu.y, .001); vec2 w = vec2((pu.x - .5) / below, 1. / below);
    float a = vn(w * vec2(5., 2.6) + vec2(uTime * .35, uTime * .8)) - .5, b = vn(w * vec2(9., 9.) - vec2(uTime * .5, uTime * 1.1)) - .5;
    vec4 r = texture2D(tRefl, v + vec2(a + b * .6, a * .8) * .022);
    col = mix(col, show(r.rgb / max(r.a, .001)) * vec3(.72, .8, .84), clamp(r.a, 0., 1.) * .72 * water);
  }
  vec4 o = texture2D(t3D, v); if (o.a > .001) col = mix(col, show(o.rgb / o.a), clamp(o.a, 0., 1.));
  gl_FragColor = vec4(col, 1.);
}`;

export const BRIGHT = `precision highp float; varying vec2 v; uniform sampler2D t; uniform vec2 uPx;
void main(){ vec3 c = vec3(0.); for (int i = -1; i <= 1; i += 2) for (int j = -1; j <= 1; j += 2) c += min(texture2D(t, v + vec2(i, j) * uPx).rgb, 2.);
  c *= .25; float l = max(c.r, max(c.g, c.b)); gl_FragColor = vec4(c * smoothstep(.84, 1.3, l), 1.); }`;
export const BLUR = `precision highp float; varying vec2 v; uniform sampler2D t; uniform vec2 uDir;
void main(){ vec3 c = texture2D(t, v).rgb * .2; vec4 o = vec4(1.4, 3.3, 5.2, 7.1), k = vec4(.17, .12, .07, .04);
  for (int i = 0; i < 4; i++) { c += (texture2D(t, v + uDir * o[i]).rgb + texture2D(t, v - uDir * o[i]).rgb) * k[i]; } gl_FragColor = vec4(c, 1.); }`;

export const FINAL = `precision highp float; varying vec2 v; uniform sampler2D t, tB1, tB2; uniform float uTime, uMode, uWarm, uFade, uBloom; uniform vec2 uRes; uniform vec4 uMask, uScrim;
${NOISE}
void main(){
  vec2 uv = v; vec2 m = abs(v - uMask.xy) / max(uMask.zw, 1e-4); bool inside = max(m.x, m.y) < 1.;
  vec3 c;
  if (uMode > .5 && uMode < 1.5 && inside) { vec2 cell = uMask.zw * 2. / vec2(8., 8.), o = uMask.xy - uMask.zw; uv = o + (floor((v - o) / cell) + .5) * cell;
    c = vec3(0.); for (int i = -1; i <= 1; i++) for (int j = -1; j <= 1; j++) c += texture2D(t, uv + vec2(i, j) * cell * .3).rgb; c /= 9.; }
  else if (uMode > 1.5 && inside) { c = vec3(0.); float n = 0.; for (int i = -4; i <= 4; i++) for (int j = -4; j <= 4; j++) { float w = exp(-float(i*i + j*j) * .1); c += texture2D(t, v + vec2(i, j) * uMask.zw * .13).rgb * w; n += w; } c /= n; }
  else c = texture2D(t, v).rgb;
  c += (texture2D(tB1, v).rgb * .45 + texture2D(tB2, v).rgb * .8) * uBloom;
  // Warmth of the edit chapter's slider.
  c = mix(c, c * vec3(1.16, 1.0, .74) + vec3(.03, .005, -.02), max(uWarm, 0.)); c = mix(c, c * vec3(.8, .98, 1.18), max(-uWarm, 0.));
  // Shade behind the words.
  float s = uScrim.x * (1. - smoothstep(.12, .66, v.x)) + uScrim.y * (1. - smoothstep(.1, .62, abs(v.y - mix(.3, .76, uScrim.w)) * 1.1));
  c *= 1. - .62 * clamp(s, 0., 1.); c *= 1. - uScrim.z;
  c *= 1. - .5 * smoothstep(.26, .0, v.y) * .8; c *= 1. - .3 * smoothstep(.86, 1., v.y);
  vec2 q = v - .5; c *= 1. - dot(q, q) * .42;
  c += (h21(v * uRes + fract(uTime) * 91.) - .5) * .014;
  gl_FragColor = vec4(c * (1. - uFade), 1.);
}`;

const LEAF_SHAPE = `
float tri(vec2 p){ // the logo's outline: a play triangle with round corners
  vec2 a = vec2(-.27, .29), b = vec2(-.27, -.29), c = vec2(.31, 0.);
  vec2 e0 = b - a, e1 = c - b, e2 = a - c, v0 = p - a, v1 = p - b, v2 = p - c;
  vec2 q0 = v0 - e0 * clamp(dot(v0, e0) / dot(e0, e0), 0., 1.), q1 = v1 - e1 * clamp(dot(v1, e1) / dot(e1, e1), 0., 1.), q2 = v2 - e2 * clamp(dot(v2, e2) / dot(e2, e2), 0., 1.);
  float s = sign(e0.x * e2.y - e0.y * e2.x);
  vec2 d = min(min(vec2(dot(q0, q0), s * (v0.x * e0.y - v0.y * e0.x)), vec2(dot(q1, q1), s * (v1.x * e1.y - v1.y * e1.x))), vec2(dot(q2, q2), s * (v2.x * e2.y - v2.y * e2.x)));
  return -sqrt(d.x) * sign(d.y) - .13;
}
vec3 leafColor(vec2 p, float autumn, float seed){
  float cut = p.y + .07 - (p.x + .4) * .09;
  vec3 up = mix(vec3(.25, .78, .42), vec3(.10, .50, .20), p.x + .4), lo = mix(vec3(.02, .45, .17), vec3(.0, .2, .06), -p.y * 1.4);
  vec3 g = mix(lo, up, smoothstep(-.006, .006, cut));
  vec3 cu = mix(vec3(.75, .19, .02), vec3(.8, .42, .05), seed); vec3 au = mix(cu * .55, cu, smoothstep(-.006, .006, cut));
  g = mix(g, au, autumn); return g + .35 * smoothstep(.012, .0, abs(cut));
}`;

export const LEAF_VERT = `
attribute vec4 seed; uniform float uTime, uFly, uAspect; varying vec2 vP; varying float vLit, vSeed, vFar;
mat3 rot(vec3 a){ vec3 s = sin(a), c = cos(a); return mat3(c.y*c.z, c.y*s.z, -s.y, s.x*s.y*c.z-c.x*s.z, s.x*s.y*s.z+c.x*c.z, s.x*c.y, c.x*s.y*c.z+s.x*s.z, c.x*s.y*s.z-s.x*c.z, c.x*c.y); }
void main(){
  float d = mix(2.6, 13., pow(seed.z, .7)); float hh = .30 * d, hw = hh * uAspect;
  float t = uTime * mix(.02, .045, seed.w) + uFly * mix(.5, 1.1, seed.y);
  float x = fract(seed.x - t * .8) * 2.5 - 1.25, y = fract(seed.y - t * .55 + .15 * sin(seed.x * 40.)) * 2.6 - 1.3;
  vec3 c = vec3(x * hw + sin(uTime * .9 + seed.x * 30.) * .12, y * hh + sin(uTime * .7 + seed.y * 30.) * .08, -d);
  vec3 a = vec3(uTime * mix(.4, 1.3, seed.w) + seed.x * 20., uTime * mix(.3, 1., seed.x) + seed.y * 20., seed.z * 6.3 + uTime * .3) + uFly * 6. * vec3(seed.w, seed.x, .4);
  mat3 R = rot(a); vec3 n = R * vec3(0., 0., 1.); vLit = .55 + .65 * abs(dot(n, normalize(vec3(-.5, .7, .5)))); vSeed = seed.w; vFar = d; vP = position.xy;
  vec3 q = position; q.z = q.x * q.x * .35;
  gl_Position = projectionMatrix * vec4(R * q * mix(.10, .17, seed.w) + c, 1.);
}`;
export const LEAF_FRAG = `precision highp float; varying vec2 vP; varying float vLit, vSeed, vFar; uniform float uAmount, uAutumn, uLight; ${LEAF_SHAPE}
void main(){ float d = tri(vP), blur = vFar < 4. ? .06 : .012; float a = smoothstep(blur, -blur, d) * step(fract(vSeed * 7.77), uAmount); if (a < .01) discard;
  a *= smoothstep(2.4, 3.2, vFar) * .96; vec3 c = leafColor(vP, uAutumn * step(.12, vSeed), fract(vSeed * 3.3)) * vLit * uLight; gl_FragColor = vec4(c * a, a); }`;

// A card starts as a leaf and opens into a video.
export const CARD_VERT = `
attribute vec4 aPos, aSt; attribute float aId; varying vec2 vP; varying float vM, vHi, vA, vId, vLit;
void main(){
  vM = aSt.x; vHi = aSt.y; vA = aSt.w; vId = aId; vP = position.xy;
  float an = aSt.z, open = vM; vec3 p = position * vec3(1., mix(1., .5625, open), 1.);
  p.z += p.x * p.x * .35 * (1. - open) + sin(open * 3.1416) * .25 * sin(p.x * 5. + p.y * 3.);
  float cx = cos(an * .7 * (1. - open)), sx = sin(an * .7 * (1. - open)), cy = cos(an), sy = sin(an);
  p.yz = mat2(cx, sx, -sx, cx) * p.yz; vec3 r = vec3(cy * p.x + sy * p.z, p.y, -sy * p.x + cy * p.z);
  vLit = mix(.6 + .5 * abs(cy * cx), 1., open);
  gl_Position = projectionMatrix * vec4(r * aPos.w * mix(1., 1.06, vHi) + aPos.xyz, 1.);
}`;
export const CARD_FRAG = `precision highp float; varying vec2 vP; varying float vM, vHi, vA, vId, vLit; uniform sampler2D tAtlas; uniform float uTime; ${LEAF_SHAPE}
void main(){
  float asp = mix(1., 1.7778, vM); vec2 p = vP * vec2(asp, 1.); vec2 b = abs(p) - vec2(asp * .5, .5) + .075;
  float rect = length(max(b, 0.)) + min(max(b.x, b.y), 0.) - .07, d = mix(tri(vP), rect, smoothstep(0., .75, vM));
  float aa = fwidth(d) + .002, a = smoothstep(aa, -aa, d) * vA; if (a < .01) discard;
  float id = floor(vId + .5); vec2 cell = vec2(mod(id, 5.), floor(id / 5. + .01)), uv = (vP - 0.) * mix(1.0, .93, vHi) + .5 + vec2(sin(uTime * .1 + vId) * .012, 0.);
  uv = clamp(uv, .006, .994); vec3 im = texture2D(tAtlas, vec2((cell.x + uv.x) / 5., 1. - (cell.y + 1. - uv.y) / 4.)).rgb; im = pow(im, vec3(2.2)) * (1. + vHi * .12);
  // the green line of what was watched
  float w = .25 + .6 * fract(vId * .618), bar = step(vP.y, -.462) * vM; im = mix(im, vP.x + .5 < w ? vec3(.13, .68, .27) : im * .4 + .03, bar);
  vec3 c = mix(leafColor(vP, 0., .5) * vLit, im, smoothstep(.35, .85, vM));
  c += vec3(.12, .6, .25) * smoothstep(.02, 0., abs(d + .012)) * vHi * .9;
  gl_FragColor = vec4(c * a, a);
}`;
