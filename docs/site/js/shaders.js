// All GLSL of the living landscapes.
export const VERT = `varying vec2 v; void main(){ v = uv; gl_Position = vec4(position.xy, 0., 1.); }`;

const NOISE = `
float h21(vec2 p){ p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
float vn(vec2 p){ vec2 i = floor(p), f = fract(p); f = f*f*(3.-2.*f);
  return mix(mix(h21(i), h21(i+vec2(1,0)), f.x), mix(h21(i+vec2(0,1)), h21(i+vec2(1,1)), f.x), f.y); }
`;

// A plate is a picture and its depth: r nearness (0 sky, 1 nearest; water carries the
// nearness of what it mirrors), g water, b sky.
const PLATE_GLSL = `
precision highp float;
varying vec2 v;
uniform float uTime; uniform vec2 uShift; uniform vec4 uRings[5];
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
  }
  return col + glint * D.g * (col * 1.6 + .1);
}
`;

export const COMPOSITE = PLATE_GLSL + `
uniform sampler2D tA, dA, t3D, tRefl; uniform vec4 pA, cA; uniform float uRefl;
vec3 show(vec3 c){ c = c / (1. + max(vec3(0.), c - .8) * .55); return pow(max(c, 0.), vec3(1. / 2.2)); }
void main(){
  vec3 D; vec2 uv = (v - .5) * cA.xy + cA.zw;
  vec3 col = plate(tA, dA, uv, pA, D);
  if (uRefl > .5 && D.g > .01) {
    float below = max(pA.x - uv.y, .001); vec2 w = vec2((uv.x - .5) / below, 1. / below);
    float a = vn(w * vec2(5., 2.6) + vec2(uTime * .35, uTime * .8)) - .5, b = vn(w * vec2(9., 9.) - vec2(uTime * .5, uTime * 1.1)) - .5;
    vec4 r = texture2D(tRefl, v + vec2(a + b * .6, a * .8) * .022);
    col = mix(col, show(r.rgb / max(r.a, .001)) * vec3(.72, .8, .84), clamp(r.a, 0., 1.) * .72 * D.g);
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

// Glow, a little grain, and the top edge fading into the page.
export const FINAL = `precision highp float; varying vec2 v; uniform sampler2D t, tB1, tB2; uniform float uTime, uBloom, uFade; uniform vec2 uRes;
${NOISE}
void main(){
  vec3 c = texture2D(t, v).rgb + (texture2D(tB1, v).rgb * .45 + texture2D(tB2, v).rgb * .8) * uBloom;
  c += (h21(v * uRes + fract(uTime) * 91.) - .5) * .014;
  float a = uFade > 0. ? 1. - smoothstep(1. - uFade, 1., v.y) : 1.;
  gl_FragColor = vec4(clamp(c, 0., 1.) * a, a);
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
