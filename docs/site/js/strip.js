// The editor as a strip of film: thick, with holes, winding through the light. The parts in
// use have a green edge and stand higher; the pointer pushes the strip.
import * as THREE from "../vendor/three.min.js";
import { Stage, uniforms, noiseTexture } from "./kit.js";
import { NOISE } from "./glsl.js";

const VERT = `attribute vec3 aCut; varying vec3 vW, vN; varying vec2 vU; varying float vSide, vUse; uniform float uTime, uSlide, uSpan; uniform vec3 uHand; uniform vec2 uPush;
float use(float f){ f = mod(f, 7.); return smoothstep(1.92, 2., f) * smoothstep(5.08, 5., f); }
vec3 mid(float x){
  float a = x * .52 + uTime * .16; vec3 p = vec3(x, .42 * sin(a) + .16 * sin(x * 1.1 - uTime * .22), 1.15 * cos(a * .9 + .8));
  vec2 d = p.xy - uHand.xy; float k = exp(-d.x * d.x * .55) * uHand.z; p.z += k * 1.0; p.y += k * uPush.y * .9; p.x += k * uPush.x * .4; return p; }
float turn(float x){ vec2 d = vec2(x - uHand.x, 0.); return .42 * sin(x * .45 + uTime * .19) - .18 + exp(-d.x * d.x * .4) * uHand.z * (uHand.y * .5); }
void main(){
  // aCut: along the strip, across it (-1 to 1), front or back
  float x = aCut.x * uSpan, f = x / 1.12 + uSlide, u = use(f); vUse = u;
  vec3 c = mid(x), t = normalize(mid(x + .02) - mid(x - .02)); float a = turn(x);
  vec3 up = normalize(vec3(0., 1., 0.) - t * t.y), n = cross(t, up); vec3 A = up * cos(a) + n * sin(a), N = n * cos(a) - up * sin(a); N *= sign(N.z + .0001) ; 
  vec3 p = c + A * (aCut.y * .5 + u * .11) + N * (aCut.z * .022 + u * .10); vec4 w = modelMatrix * vec4(p, 1.);
  vec3 q = normal.z != 0. ? N * normal.z : A * normal.y; vW = w.xyz; vN = q; vU = vec2(f, aCut.y * .5 + .5); vSide = abs(normal.y); gl_Position = projectionMatrix * viewMatrix * w;
}`;
const FRAG = `precision highp float; varying vec3 vW, vN; varying vec2 vU; varying float vSide, vUse; uniform sampler2D uPhotos; uniform vec3 uEye, uLight; uniform float uTime, uReach; ${NOISE}
float rr(vec2 p, vec2 b, float r){ vec2 d = abs(p) - b + r; return length(max(d, 0.)) + min(max(d.x, d.y), 0.) - r; }
void main(){
  float f = vU.x, i = floor(f); vec2 p = vec2(fract(f), vU.y);
  float hole = rr(vec2((fract(f * 6.) - .5) / 6. * 1.12, min(p.y, 1. - p.y) - .072), vec2(.040, .030), .012); if (hole < 0. && vSide < .5) discard;
  vec3 N = normalize(vN), V = normalize(uEye - vW); if (dot(N, V) < 0.) N = -N; float nv = dot(N, V), F = .05 + .95 * pow(1. - nv, 5.);
  vec2 q = vec2((p.x - .5) * 1.12, p.y - .5); float frame = rr(q, vec2(.525, .345), .03), a = fwidth(frame) + .001, in_ = smoothstep(a, -a, frame);
  float id = mod(i * 5. + 3., 16.); vec2 uv = clamp(q / vec2(1.05, .69) + .5, .004, .996), cell = vec2(mod(id, 4.), floor(id / 4. + .01)); uv.y = (uv.y - .5) * .98 + .5;
  vec3 im = texture2D(uPhotos, vec2((cell.x + uv.x) / 4., 1. - (cell.y + 1. - uv.y) / 4.)).rgb; im = pow(im, vec3(2.2));
  vec3 L = uLight - vW; float ld = length(L); L /= ld; float near = 1. / (1. + ld * ld * .35); vec3 key = normalize(vec3(-.4, .8, .7));
  vec3 base = vec3(.012, .020, .017); vec3 c = mix(base, im * mix(.20, .78, vUse), in_) * (.62 + .45 * max(dot(N, key), 0.) + .8 * near);
  // The green edge around a part in use.
  float m = mod(f, 7.), border = smoothstep(.030, .012, .5 - abs(p.y - .5)), ends = smoothstep(.07, .05, abs(m - 2.04)) + smoothstep(.07, .05, abs(m - 4.96));
  c = mix(c, vec3(.10, .72, .28) * .85, clamp(max(border, ends), 0., 1.) * step(.5, vUse));
  c = mix(c, vec3(.05, .13, .09) + vec3(.3, .9, .5) * near * .5 + vec3(.10, .72, .28) * vUse, step(.5, vSide));
  vec3 H = normalize(key + V), R = reflect(-V, N); c += vec3(.85, 1., .92) * (pow(max(dot(N, H), 0.), 70.) * .035 + pow(max(dot(N, normalize(L + V)), 0.), 90.) * near * .35 + F * .16 * smoothstep(.0, .8, R.y));
  float e = smoothstep(uReach, uReach * .62, abs(vW.x)); gl_FragColor = vec4(c * e, e);
}`;

export default class Strip extends Stage {
  constructor(canvas, { lite, base = "" }) {
    super(canvas, { lite, see: true, bloom: 0.3 }); this.base = base; this.scene = new THREE.Scene(); this.cam = new THREE.PerspectiveCamera(30, 1, 0.1, 60); this.look = { x: 0, y: 0 }; this.hand = new THREE.Vector3(0, 0, 0); this.speed = 0;
    const S = lite ? 260 : 460, cut = [], nor = [], idx = [], side = (rows, n, flip) => { const b = cut.length / 3; for (let i = 0; i <= S; i++) for (const [y, z] of rows) { cut.push((i / S) * 2 - 1, y, z); nor.push(...n); } for (let i = 0; i < S; i++) for (let j = 0; j < rows.length - 1; j++) { const a = b + i * rows.length + j, c = a + rows.length; flip ? idx.push(a, a + 1, c, a + 1, c + 1, c) : idx.push(a, c, a + 1, a + 1, c, c + 1); } };
    const across = (z) => Array.from({ length: 5 }, (_, j) => [j / 2 - 1, z]);
    side(across(1), [0, 0, 1]); side(across(-1), [0, 0, -1], true); side([[1, 1], [1, -1]], [0, 1, 0]); side([[-1, 1], [-1, -1]], [0, -1, 0], true);
    const g = new THREE.BufferGeometry(); g.setAttribute("position", new THREE.Float32BufferAttribute(cut, 3)); g.setAttribute("aCut", new THREE.Float32BufferAttribute(cut, 3)); g.setAttribute("normal", new THREE.Float32BufferAttribute(nor, 3)); g.setIndex(idx);
    this.mat = new THREE.ShaderMaterial({ vertexShader: VERT, fragmentShader: FRAG, side: THREE.DoubleSide, transparent: true, premultipliedAlpha: true, uniforms: uniforms({ uNoise: noiseTexture(), uPhotos: null, uTime: 0, uSlide: 0, uSpan: 6, uReach: 5, uHand: this.hand, uPush: new THREE.Vector2(), uEye: new THREE.Vector3(), uLight: new THREE.Vector3(0, 0.6, 2) }) });
    const m = new THREE.Mesh(g, this.mat); m.frustumCulled = false; this.scene.add(m);
  }
  async load() { const t = await new THREE.TextureLoader().loadAsync(`${this.base}img/photos.webp`); t.anisotropy = 8; this.mat.uniforms.uPhotos.value = t; }
  resize() { if (!super.resize()) return; this.cam.aspect = this.aspect; this.cam.updateProjectionMatrix(); this.far = this.aspect > 2 ? 5.2 : this.aspect > 1.2 ? 6 : 7.4; this.half = Math.tan((this.cam.fov * Math.PI) / 360) * this.far; this.mat.uniforms.uReach.value = this.half * this.aspect * 1.08; this.mat.uniforms.uSpan.value = this.half * this.aspect * 1.25; }
  hover(x, y, dx, dy) { this.at = { x, y }; this.speed += dx * 1.2; const p = this.mat.uniforms.uPush.value; p.x = Math.max(-1, Math.min(1, p.x + dx * 3)); p.y = Math.max(-1, Math.min(1, p.y + dy * 3)); }
  leave() { this.at = null; }
  press() { this.speed += 5; }
  draw(time, dt) {
    if (!this.far || !this.mat.uniforms.uPhotos.value) return;
    const u = this.mat.uniforms, c = this.cam, P = this.pointer, k = 1 - Math.exp(-dt * 5); this.look.x += (P.x - this.look.x) * k; this.look.y += (P.y - this.look.y) * k;
    c.position.set(this.look.x * 0.9 + Math.sin(time * 0.2) * 0.2, 0.35 + this.look.y * 0.7, this.far); c.lookAt(0, 0.05, 0);
    const to = this.at ? [this.at.x * this.half * this.aspect, this.at.y * this.half, 1] : [this.hand.x, this.hand.y, 0]; this.hand.x += (to[0] - this.hand.x) * k * 1.4; this.hand.y += (to[1] - this.hand.y) * k * 1.4; this.hand.z += (to[2] - this.hand.z) * k * 0.7;
    this.speed *= Math.exp(-dt * 1.8); u.uPush.value.multiplyScalar(Math.exp(-dt * 2.4)); u.uSlide.value = (u.uSlide.value + dt * (0.14 - this.speed * 0.5) + 112) % 112;
    u.uLight.value.set(this.hand.x * this.hand.z, this.hand.y * this.hand.z + 0.5, 2.3); u.uTime.value = time; u.uEye.value.copy(c.position);
    const r = this.renderer; r.setClearColor(0, 0); r.setRenderTarget(this.targets.main); r.clear(); r.render(this.scene, c); this.finish(time);
  }
}
