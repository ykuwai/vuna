// GLSL that the scenes share.
export const QUAD = `varying vec2 v; void main(){ v = uv; gl_Position = vec4(position.xy, 1., 1.); }`;

export const NOISE = `
uniform sampler2D uNoise;
vec4 nz(vec2 p){ vec2 i = floor(p), f = fract(p); f = f * f * (3. - 2. * f); return texture2D(uNoise, (i + f + .5) / 256.); }
float hash(vec2 p){ p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
`;

// The sky by direction, for everything that is lit by it or mirrors it: azimuth across, all the
// way round, elevation up. What the viewer sees directly is drawn apart, sharper, by VIEW.
export const SKY_AT = `
uniform sampler2D uSky;
vec3 skyAt(vec3 d, float lod){ float az = atan(d.x, -d.z), el = asin(clamp(abs(d.y), 0., 1.)); return textureLod(uSky, vec2(az / 6.28319 + .5, pow(el / 1.5708, .6)), max(lod - 1.2, 0.)).rgb; }
`;

// ---- the aurora. FIELD is its plan, seen from above: where the curtains stand and how bright
// their rays are. The plan is denser near the viewer. The sky then only has to look it up, many
// times on the way through the height of the curtains.
const WARP = `const float M = 3.33; vec2 warp(vec2 p){ return p / (1. + .3 * length(p)) / M * .5 + .5; } vec2 unwarp(vec2 u){ vec2 m = (u * 2. - 1.) * M; return m / max(1. - .3 * length(m), .04); }`;
export const FIELD = `precision highp float; varying vec2 v; uniform sampler2D uNoise; uniform float uTime, uPush; uniform vec3 uPtr; ${WARP}
// Texture units blend in coarse steps, which would show as terraces in the light: blend here instead.
vec4 ns(vec2 p){ ivec2 i = ivec2(floor(p)); vec2 f = fract(p); f = f * f * f * (f * (f * 6. - 15.) + 10.);
  return mix(mix(texelFetch(uNoise, i & 255, 0), texelFetch(uNoise, (i + ivec2(1, 0)) & 255, 0), f.x), mix(texelFetch(uNoise, (i + ivec2(0, 1)) & 255, 0), texelFetch(uNoise, (i + 1) & 255, 0), f.x), f.y); }
void main(){
  vec2 p = unwarp(v); float t = uTime;
  // The curtains lean towards the pointer and part around it.
  vec2 ptr = uPtr.xz / (max(uPtr.y, .02) + .16), q = p - ptr * 1.5; float near = exp(-dot(q, q) * .5) * uPush; p -= q * near * .85;
  vec2 w = p * .30 + vec2(t * .010, -t * .006); vec4 a = ns(w * 1.7 + t * .012), b = ns(w * 4.1 - t * .02);
  vec2 s = w + (a.xy - .5) * 1.15 + (b.xy - .5) * .30;
  float n = ns(s * 1.35 + 11.).x, m = ns(s + 41.).y, sheet = 1.15 * pow(1. - abs(2. * n - 1.), 30.) + .55 * pow(1. - abs(2. * m - 1.), 38.);
  float broad = ns(p * 3.1 + vec2(t * .10, t * .04)).z, fine = ns(p * 7.5 + vec2(t * .16, t * .05)).x * .6 + ns(p * 17. - vec2(t * .22, 0.)).y * .4;
  float rays = .10 + 4.6 * broad * broad * smoothstep(.22, .85, fine);
  gl_FragColor = vec4(sheet * rays * (1. + near * 1.6), 0., 0., 1.);
}`;
const AURORA = `uniform sampler2D uField, uNoise; uniform float uTime, uSurge, uSteps, uTexel; ${WARP}
vec3 aurora(vec3 d, float j){
  vec3 col = mix(vec3(.010, .034, .046), vec3(.0022, .0055, .014), smoothstep(0., .5, d.y)), sum = vec3(0.); if (d.y < 0.) d.y = 0.;
  vec2 dir = d.xz / (d.y + .16); float r = length(dir);
  if (d.y > .014) for (float i = 0.; i < 96.; i++) {
    if (i >= uSteps) break;
    // Closer steps at the bright lower edge.
    float u = (i + j) / uSteps, k = u * u, w = 2. * u / uSteps, h = 1. + 2.1 * k, l = 1. + .3 * r * h;
    float e = textureLod(uField, warp(dir * h), log2(max(1., r * 2.1 * w / (l * l) / uTexel * .6))).r;
    vec3 c = mix(vec3(.10, 1., .42), vec3(.08, .62, .80), smoothstep(.05, .42, k)); c = mix(c, vec3(.62, .22, .95), smoothstep(.30, .85, k)); c += vec3(.55, .02, .30) * smoothstep(.06, 0., k);
    sum += c * e * smoothstep(0., .05, k) * exp(-k * 4.4) * w;
  }
  sum *= 13. / (1. + 9. * max(sum.g, sum.b)); // bright parts keep their colour
  float az = atan(d.x, -d.z) + 1.15;
  sum *= (1. + .12 * sin(uTime * .5) + uSurge * 1.5) * smoothstep(.015, .20, d.y) * smoothstep(1., .72, d.y) * (1. - .55 * exp(-az * az * 4.));
  return col + sum + vec3(.015, .10, .06) * exp(-d.y * 7.) * (.6 + uSurge);
}
// Even, unlike plain noise: a small blur takes it out again.
float ign(vec2 p){ return fract(52.9829189 * fract(dot(p, vec2(.06711056, .00583715)))); }
`;
export const SKY = `precision highp float; varying vec2 v; uniform float uFresh; ${AURORA}
void main(){ float az = (v.x - .5) * 6.28319, el = pow(v.y, 1.6667) * 1.5708; gl_FragColor = vec4(aurora(vec3(sin(az) * cos(el), sin(el), -cos(az) * cos(el)), ign(gl_FragCoord.xy + 5.588 * mod(floor(uTime * 60.), 64.))), uFresh); }`;
export const VIEW = `precision highp float; varying vec2 v; uniform mat4 uUnproject; uniform vec3 uEye; ${AURORA}
void main(){ vec4 h = uUnproject * vec4(v * 2. - 1., 1., 1.); vec3 d = normalize(h.xyz / h.w - uEye); if (d.y < -.03) discard; gl_FragColor = vec4(aurora(d, ign(gl_FragCoord.xy)), 1.); }`;

export const BACKDROP = `precision highp float; varying vec2 v; uniform mat4 uUnproject; uniform vec3 uEye; uniform sampler2D uView; uniform vec2 uPx; uniform float uTime; ${NOISE}
void main(){
  vec4 h = uUnproject * vec4(v * 2. - 1., 1., 1.); vec3 d = normalize(h.xyz / h.w - uEye);
  if (d.y < -.01) discard;
  // The grain of VIEW repeats about every three pixels: nine soft taps level it.
  vec3 c = vec3(0.); for (int i = -1; i <= 1; i++) for (int j = -1; j <= 1; j++) c += texture2D(uView, v + vec2(i, j) * uPx).rgb * (i == 0 ? 1.1 : .95) * (j == 0 ? 1.1 : .95) / 9.;
  // Stars, and the pale band of the Milky Way behind them.
  vec2 g = vec2(atan(d.x, -d.z), asin(d.y)); float band = exp(-pow((g.y - .62 - g.x * .55) * 3.2, 2.));
  c += vec3(.10, .13, .20) * band * .16 * (.3 + nz(g * 9.).x * nz(g * 23. + 4.).y * 2.2);
  for (float k = 0.; k < 3.; k++) {
    vec2 q = g * (70. + k * 62.), i = floor(q), f = fract(q) - .5; vec4 r = texture2D(uNoise, (i + .5 + k * 37.) / 256.);
    float on = step(.955 - band * .09, r.x), s = length(f - (r.yz - .5) * .7);
    float tw = .65 + .35 * sin(uTime * (1. + r.y * 3.) + r.z * 40.);
    c += on * mix(vec3(.75, .85, 1.), vec3(1., .85, .7), r.w) * exp(-s * s * (260. - k * 50.)) * tw * (1.5 - k * .4) * pow(r.z, 3.) * 2.8 * smoothstep(0., .22, d.y);
  }
  gl_FragColor = vec4(c, 1.);
}`;

// ---- things in the world. uMirror draws them upside down, for the lake.
const WORLD = `uniform float uMirror; uniform vec3 uEye;
void world(inout vec3 W, inout vec3 N, out vec3 V){ if (uMirror > .5) { if (W.y > .01) discard; W.y = -W.y; N.y = -N.y; } V = normalize(uEye - W); }
`;
const HAZE = `vec3 haze(vec3 c, vec3 W){ float d = distance(W, uEye); vec3 dir = normalize(vec3(W.x - uEye.x, d * .16, W.z - uEye.z)); vec3 h = skyAt(dir, 4.) * .55 + vec3(.004, .012, .016);
  float f = 1. - exp(-d * .0021), low = exp(-max(W.y, 0.) * .16) * smoothstep(25., 150., d) * .78; return mix(c, h, clamp(f + low, 0., 1.)); }
`;

export const LAND_V = `varying vec3 vW, vN; void main(){ vec4 w = modelMatrix * vec4(position, 1.); vW = w.xyz; vN = mat3(modelMatrix) * normal; gl_Position = projectionMatrix * viewMatrix * w; }`;
export const LAND_F = `precision highp float; varying vec3 vW, vN; uniform float uSurge; ${NOISE} ${SKY_AT} ${WORLD} ${HAZE}
void main(){
  vec3 W = vW, N = normalize(vN), V; world(W, N, V);
  vec4 a = nz(W.xz * .35), b = nz(W.zy * .55) * abs(N.x) + nz(W.xy * .55 + 9.) * abs(N.z) + .5 * (1. - abs(N.x) - abs(N.z)), e = nz(W.xz * 1.7 + W.y);
  // Close to the viewer the rock has grain and cracks of its own.
  float close = exp(-distance(W, uEye) * .011); vec4 u1 = nz(W.xz * 4.3 + W.y * 3.1), u2 = nz(W.zx * 11. + W.y * 7.); vec2 grit = ((u1.xy - .5) * .9 + (u2.xy - .5) * .7) * close;
  N = normalize(N + vec3(a.x + b.x * .8 + e.x * .5 - 1.15, 0., a.y + b.y * .8 + e.y * .5 - 1.15) * .85 + vec3(grit.x, 0., grit.y));
  float snow = smoothstep(.56, .68, N.y + (a.z - .5) * .4 + (u1.z - .5) * .25 * close + W.y * .006 - .12) * smoothstep(7., 20., W.y + a.w * 10.);
  vec3 alb = mix(vec3(.030, .036, .042), vec3(.62, .70, .80), snow);
  vec3 moon = normalize(vec3(-.65, .55, .35)), sky = skyAt(normalize(N + vec3(0., .7, 0.)), 6.);
  vec3 c = alb * (vec3(.34, .44, .62) * max(dot(N, moon), 0.) * .46 + sky * 1.05 + vec3(.004, .008, .012));
  gl_FragColor = vec4(haze(c, W), 1.);
}`;

export const TREE_V = `attribute vec4 aTree; varying vec3 vW, vN; varying float vT;
void main(){ float c = cos(aTree.w * 40.), s = sin(aTree.w * 40.); vec3 p = position; p.xz = mat2(c, s, -s, c) * p.xz; vec3 n = normal; n.xz = mat2(c, s, -s, c) * n.xz;
  p = p * aTree.z * vec3(.8 + aTree.w * .4, 1., .8 + aTree.w * .4) + vec3(aTree.x, uvY(aTree), aTree.y);
  vec4 w = modelMatrix * vec4(p, 1.); vW = w.xyz; vN = mat3(modelMatrix) * n; vT = position.y; gl_Position = projectionMatrix * viewMatrix * w; }`.replace("uvY(aTree)", "aBase").replace("attribute vec4 aTree;", "attribute vec4 aTree; attribute float aBase;");
export const TREE_F = `precision highp float; varying vec3 vW, vN; varying float vT; ${NOISE} ${SKY_AT} ${WORLD} ${HAZE}
void main(){ vec3 W = vW, N = normalize(vN), V; world(W, N, V); vec4 a = nz(W.xy * 5. + W.z); N = normalize(N + (a.xyz - .5) * 1.1);
  vec3 c = vec3(.012, .026, .020) * (.4 + a.w) * (skyAt(normalize(N + vec3(0., .6, 0.)), 6.) * 9. + vec3(.3, .4, .55) * max(dot(N, normalize(vec3(-.65, .55, .35))), 0.) + .06);
  c += skyAt(reflect(-V, N), 5.) * .02; gl_FragColor = vec4(haze(c, W), 1.); }`;

// ---- the lake
export const WAVES = `precision highp float; varying vec2 v; uniform sampler2D uPrev; uniform vec4 uDrop[6]; uniform float uTexel;
void main(){ vec4 s = texture2D(uPrev, v); float h = s.x;
  float n = texture2D(uPrev, v + vec2(uTexel, 0.)).x + texture2D(uPrev, v - vec2(uTexel, 0.)).x + texture2D(uPrev, v + vec2(0., uTexel)).x + texture2D(uPrev, v - vec2(0., uTexel)).x;
  float w = (2. * h - s.y + .24 * (n - 4. * h)) * .9935;
  for (int i = 0; i < 6; i++) { vec2 d = (v - uDrop[i].xy) / uDrop[i].z; w += uDrop[i].w * exp(-dot(d, d)); }
  vec2 e = smoothstep(0., .06, v) * smoothstep(1., .94, v); gl_FragColor = vec4(w * mix(.9, 1., e.x * e.y), h, 0., 1.); }`;

export const LAKE_V = `varying vec3 vW; void main(){ vec4 w = modelMatrix * vec4(position, 1.); vW = w.xyz; gl_Position = projectionMatrix * viewMatrix * w; }`;
export const LAKE_F = `precision highp float; varying vec3 vW; uniform sampler2D uWave, uRefl; uniform vec4 uArea; uniform vec2 uRes; uniform vec3 uEye, uLamp; uniform float uTime, uSurge, uTexel; ${NOISE} ${SKY_AT} ${HAZE}
float hgt(vec2 p){ return nz(p * vec2(.55, 1.1) + vec2(uTime * .10, uTime * .16)).x * .5 + nz(p * vec2(1.5, 2.6) - vec2(uTime * .22, uTime * .10)).y * .2 + nz(p * 5. + uTime * .3).z * .05; }
void main(){
  vec3 W = vW, V = normalize(uEye - W); float dist = distance(W, uEye), calm = 1. / (1. + dist * .05);
  float e = .02 + dist * .004, h0 = hgt(W.xz); vec2 g = vec2(hgt(W.xz + vec2(e, 0.)) - h0, hgt(W.xz + vec2(0., e)) - h0) / e * .035 * calm;
  vec2 a = (W.xz - uArea.xy) / uArea.zw + .5; float ring = 0.;
  if (a.x > 0. && a.x < 1. && a.y > 0. && a.y < 1.) { float c = texture2D(uWave, a).x; vec2 q = vec2(texture2D(uWave, a + vec2(uTexel, 0.)).x - texture2D(uWave, a - vec2(uTexel, 0.)).x, texture2D(uWave, a + vec2(0., uTexel)).x - texture2D(uWave, a - vec2(0., uTexel)).x);
    g += q * 2.6; ring = length(q); }
  vec3 N = normalize(vec3(-g.x, 1., -g.y)), R = reflect(-V, N); R.y = abs(R.y);
  vec3 c = skyAt(R, 1. + calm * .5);
  vec4 r = texture2D(uRefl, gl_FragCoord.xy / uRes + vec2(-g.x, -g.y * 1.6) * .85 / (1. + dist * .03)); c = mix(c, r.rgb / max(r.a, .001), clamp(r.a, 0., 1.));
  float F = .04 + .96 * pow(1. - max(dot(N, V), 0.), 5.); c = mix(vec3(.0015, .010, .012), c, mix(.36, 1., F));
  // The leaf lights the water below it.
  vec3 L = uLamp - W; float ld = length(L); L /= ld; c += vec3(.10, .80, .36) * (pow(max(dot(R, L), 0.), 90.) * .9 + .10 * max(N.y * L.y, 0.) / (1. + ld * ld * .10)) * (.55 + uSurge);
  c += skyAt(normalize(R + vec3(0., .5, 0.)), 5.) * ring * 5.;
  gl_FragColor = vec4(haze(c, W + vec3(0., .4, 0.)), 1.);
}`;

// ---- a beech leaf: a closed shape with a rib, veins, a rolled edge and a stem
export const LEAF_V = `attribute vec4 aLook; varying vec3 vW, vN, vO; varying vec2 vU; varying vec4 vK;
void main(){ mat4 m = modelMatrix * instanceMatrix; vec4 w = m * vec4(position, 1.); vW = w.xyz; vN = mat3(m) * normal; vU = uv; vK = aLook; vO = position; gl_Position = projectionMatrix * viewMatrix * w; }`;
export const LEAF_F = `precision highp float; varying vec3 vW, vN, vO; varying vec2 vU; varying vec4 vK; uniform vec3 uLamp; uniform float uSurge; ${NOISE} ${SKY_AT} ${WORLD}
void main(){
  vec3 W = vW, N = normalize(vN), V; world(W, N, V);
  float s = vU.x, t = vU.y, body = step(-1.5, t); t *= body;
  float ph = 9. * s - abs(t) * 1.7, line = abs(fract(ph) - .5) * 2.; float vein = smoothstep(.80, .97, line) * smoothstep(1., .75, abs(t)), rib = smoothstep(.10, .02, abs(t)); vein = max(vein * .8, rib) * body;
  vec4 a = nz(vO.xy * 26. + vK.x * 90.), b = nz(vO.xy * 7. + vK.x * 50.);
  vec3 fresh = mix(vec3(.05, .30, .07), vec3(.16, .46, .08), b.x), copper = mix(vec3(.42, .10, .015), vec3(.62, .27, .03), b.x);
  float turn = clamp(vK.y + (abs(t) - .55) * .55 * step(.05, vK.y) + (b.y - .5) * .5 * step(.05, vK.y), 0., 1.);
  vec3 alb = mix(fresh, copper, turn) * (.72 + .5 * a.x); alb = mix(alb, alb * 1.5 + .05, vein * .8); alb = mix(vec3(.16, .10, .045), alb, body); alb *= 1. - .35 * smoothstep(.9, 1., abs(t));
  N = normalize(N + (a.xyz - .5) * .16);
  vec3 key = normalize(vec3(-.55, .62, .55)), K = vec3(.85, .95, 1.), L = uLamp - W; float ld = length(L); L /= ld; vec3 G = vec3(.20, 1., .45) * (2.2 + uSurge * 4.) / (1. + ld * ld * .22);
  float wrap = max((dot(N, key) + .25) / 1.25, 0.), thru = max(dot(-N, key), 0.);
  vec3 c = alb * (K * wrap * .95 + skyAt(normalize(N + vec3(0., .5, 0.)), 6.) * 2.6 + G * max(dot(N, L), 0.));
  c += alb * alb * vec3(2.6, 3., 1.4) * (K * thru * .9 + G * max(dot(-N, L), 0.) + skyAt(-N, 6.) * 1.4) * (1. - vein * .55);
  float F = .04 + .96 * pow(1. - max(dot(N, V), 0.), 5.); vec3 H = normalize(key + V);
  c += skyAt(reflect(-V, N), 3.) * (F * .9 + .05) + K * pow(max(dot(N, H), 0.), 46.) * .42;
  gl_FragColor = vec4(c, 1.);
}`;

// ---- the logo: a leaf of green glass
export const MARK_V = `varying vec3 vW, vN; varying vec2 vU; void main(){ vec4 w = modelMatrix * vec4(position, 1.); vW = w.xyz; vN = mat3(modelMatrix) * normal; vU = uv; gl_Position = projectionMatrix * viewMatrix * w; }`;
export const MARK_F = `precision highp float; varying vec3 vW, vN; varying vec2 vU; uniform float uTime, uSurge; uniform sampler2D uBack; uniform vec2 uRes; uniform vec3 uRight, uUp; ${NOISE} ${SKY_AT} ${WORLD}
float box(vec2 p, vec2 b, float s){ vec2 d = smoothstep(b + s, b - s, abs(p)); return d.x * d.y; }
void main(){
  vec3 W = vW, N = normalize(vN), V; world(W, N, V); vec2 p = vU;
  // The line that parts the two greens, as in the mark.
  float x = p.x, cut = .405 + .100 * (1. - pow(1. - x, 2.)), side = smoothstep(-.004, .004, p.y - cut), line = smoothstep(.0055, .0015, abs(p.y - cut));
  float y = p.y - cut, vein = smoothstep(.88, .99, abs(fract((x * 1.25 - abs(y) * .55) * 7.) - .5) * 2.) * smoothstep(0., .05, abs(y));
  float nv = clamp(dot(N, V), 0., 1.), F = .04 + .96 * pow(1. - nv, 5.); vec3 R = reflect(-V, N);
  vec3 tint = mix(vec3(.05, .62, .24), vec3(.20, .92, .40), side), body = mix(vec3(.002, .17, .055), vec3(.045, .40, .14), side);
  // What stands behind it, bent by the glass; blue bends more than red.
  vec3 back;
  if (uMirror > .5) back = skyAt(refract(-V, N, .7), 2.);
  else { vec2 s = gl_FragCoord.xy / uRes, o = -vec2(dot(N, uRight) * uRes.y / uRes.x, dot(N, uUp)) * (.10 + .22 * pow(1. - nv, 1.5)) + vein * .004; float l = 1.2 + 2.2 * (1. - nv);
    back = vec3(texture2D(uBack, s + o * .92, l).r, texture2D(uBack, s + o, l).g, texture2D(uBack, s + o * 1.09, l).b); }
  vec3 c = back * tint * mix(1.25, 1.15, side) + body * (.30 + .5 * max(dot(N, normalize(vec3(-.5, .65, .6))), 0.) + .22 * N.y);
  // Light gathers towards the rim, as it does in thick glass.
  c += tint * vec3(.45, .75, .5) * (pow(1. - nv, 2.4) * .85 + exp(-pow((nv - .50) * 6., 2.)) * .10); c *= 1. - .45 * exp(-pow((nv - .30) * 9., 2.));
  c = mix(c, vec3(.70, 1., .80), line * .7); c += tint * vein * .045;
  vec2 q = R.xy / (abs(R.z) + .35); float f = step(0., R.z), s1 = box(q - vec2(-.80, .74), vec2(.24, .44), .04), s2 = box(q - vec2(1.05, .1), vec2(.10, .8), .12);
  c += vec3(.86, 1., .95) * f * (s1 * .60 + s2 * .07) + skyAt(R, 1.) * (F * 1.5 + .13);
  c += vec3(.10, .9, .4) * uSurge * (.25 + pow(1. - nv, 2.));
  gl_FragColor = vec4(c, 1.);
}`;

// ---- finish
export const COPY = `precision highp float; varying vec2 v; uniform sampler2D t; void main(){ gl_FragColor = texture2D(t, v); }`;
export const BRIGHT = `precision highp float; varying vec2 v; uniform sampler2D t; uniform vec2 uPx;
void main(){ vec3 c = vec3(0.); for (int i = -1; i <= 1; i += 2) for (int j = -1; j <= 1; j += 2) c += min(texture2D(t, v + vec2(i, j) * uPx).rgb, 6.); c *= .25; float l = max(c.r, max(c.g, c.b)); gl_FragColor = vec4(c * smoothstep(.45, 1.4, l), 1.); }`;
export const BLUR = `precision highp float; varying vec2 v; uniform sampler2D t; uniform vec2 uDir;
void main(){ vec3 c = texture2D(t, v).rgb * .2; vec4 o = vec4(1.4, 3.3, 5.2, 7.1), k = vec4(.17, .12, .07, .04);
  for (int i = 0; i < 4; i++) c += (texture2D(t, v + uDir * o[i]).rgb + texture2D(t, v - uDir * o[i]).rgb) * k[i]; gl_FragColor = vec4(c, 1.); }`;
export const FINISH = `precision highp float; varying vec2 v; uniform sampler2D t, tB1, tB2; uniform float uTime, uBloom, uAlpha; uniform vec2 uRes; uniform vec3 uPage; ${NOISE}
vec3 aces(vec3 x){ return clamp((x * (2.51 * x + .03)) / (x * (2.43 * x + .59) + .14), 0., 1.); }
void main(){ vec4 s = texture2D(t, v); vec3 c = s.rgb + (texture2D(tB1, v).rgb * .5 + texture2D(tB2, v).rgb * .9) * uBloom;
  c = pow(aces(c * 1.05), vec3(1. / 2.2)); c += (hash(v * uRes + fract(uTime) * 91.) - .5) * .016;
  if (uAlpha > .5) { float a = clamp(max(s.a, max(c.r, max(c.g, c.b)) * .9), 0., 1.); gl_FragColor = vec4(c * step(.004, a), a); }
  else gl_FragColor = vec4(mix(uPage, c, smoothstep(0., .16, v.y)), 1.); }`;
