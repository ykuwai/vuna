// The library as a curved wall of thick glass tiles. They drift, lean towards the pointer and
// push each other forward where it points.
import * as THREE from "../vendor/three.min.js";
import { Stage, clamp, lerp, uniforms, noiseTexture } from "./kit.js";
import { NOISE } from "./glsl.js";

const W = 1.6, H = 0.9, D = 0.13;

// A box with round corners and a rounded edge towards the viewer.
export function tileGeometry(w = W, h = H, d = D, r = 0.085, C = 7, B = 4) {
  const pos = [], idx = [], ring = [];
  for (let c = 0; c < 4; c++) for (let i = 0; i <= C; i++) { const a = (c + i / C) * Math.PI / 2; ring.push([(c === 0 || c === 3 ? 1 : -1) * (w / 2 - r), (c < 2 ? 1 : -1) * (h / 2 - r), Math.cos(a), Math.sin(a)]); }
  const n = ring.length, e = 0.035, loops = [];
  const loop = (inset, z) => { loops.push(pos.length / 3); for (const [x, y, cx, cy] of ring) pos.push(x + cx * (r - inset), y + cy * (r - inset), z); };
  for (let i = 0; i <= B; i++) { const a = (i / B) * Math.PI / 2; loop(e * (1 - Math.sin(a)), d / 2 - e * (1 - Math.cos(a))); }
  loop(0, -d / 2);
  for (let l = 0; l < loops.length - 1; l++) for (let i = 0; i < n; i++) { const a = loops[l] + i, b = loops[l] + ((i + 1) % n), c = loops[l + 1] + i, q = loops[l + 1] + ((i + 1) % n); idx.push(a, c, b, b, c, q); }
  // The face has points of its own, so that it stays flat.
  const face = pos.length / 3; pos.push(0, 0, d / 2); for (const [x, y, cx, cy] of ring) pos.push(x + cx * (r - e), y + cy * (r - e), d / 2);
  for (let i = 0; i < n; i++) idx.push(face, face + 1 + i, face + 1 + ((i + 1) % n));
  const g = new THREE.BufferGeometry(); g.setAttribute("position", new THREE.Float32BufferAttribute(pos, 3)); g.setIndex(idx); g.computeVertexNormals();
  return g;
}

const VERT = `attribute vec4 aTile; varying vec3 vW, vN, vP; varying vec4 vT;
void main(){ mat4 m = modelMatrix * instanceMatrix; vec4 w = m * vec4(position, 1.); vW = w.xyz; vN = mat3(m) * normal; vP = position; vT = aTile; gl_Position = projectionMatrix * viewMatrix * w; }`;
const FRAG = `precision highp float; varying vec3 vW, vN, vP; varying vec4 vT; uniform sampler2D uPhotos; uniform vec3 uEye, uLight; uniform float uTime, uFade; ${NOISE}
void main(){
  vec3 N = normalize(vN), V = normalize(uEye - vW), L = uLight - vW; float ld = length(L); L /= ld; float nv = clamp(dot(N, V), 0., 1.), F = .04 + .96 * pow(1. - nv, 5.);
  vec2 uv = clamp(vP.xy / vec2(${W.toFixed(2)}, ${H.toFixed(2)}) * (.985 - .07 * vT.y) + .5 - V.xy * .010, .004, .996); float id = floor(vT.x + .5); vec2 cell = vec2(mod(id, 4.), floor(id / 4. + .01));
  vec3 im = texture2D(uPhotos, vec2((cell.x + uv.x) / 4., 1. - (cell.y + 1. - uv.y) / 4.)).rgb; im = pow(im, vec3(2.2)) * .92;
  float front = smoothstep(.035, .062, vP.z);
  // The green line shows how far each one was watched.
  float w = .2 + .7 * fract(id * .618 + .13), bar = smoothstep(-.405, -.41, vP.y) * step(.35, fract(id * .37)); im = mix(im, vP.x / ${W.toFixed(2)} + .5 < w ? vec3(.10, .75, .28) : im * .35 + .02, bar);
  float near = 1. / (1. + ld * ld * .5); vec3 key = normalize(vec3(-.4, .8, .6)), H1 = normalize(key + V), H2 = normalize(L + V);
  vec3 c = im * (.24 + .22 * max(dot(N, key), 0.) + .85 * near * max(dot(N, L), 0.) + vT.y * .25);
  vec3 edge = im * .55 + vec3(.05, .16, .11) + vec3(.30, .55, .42) * pow(max(dot(N, key), 0.), 2.) * .55 + vec3(.35, 1., .6) * near * .5; c = mix(edge, c, front);
  vec3 R = reflect(-V, N); float soft = smoothstep(.35, .75, R.y) * smoothstep(.9, .2, abs(R.x + .2));
  c += vec3(.8, 1., .92) * (pow(max(dot(N, H2), 0.), 120.) * .5 * near + pow(max(dot(N, H1), 0.), 90.) * .05 + soft * F * 1.2) + vec3(.2, .8, .5) * F * .25;
  gl_FragColor = vec4(c * vT.z, vT.z);
}`;

export default class Wall extends Stage {
  constructor(canvas, { lite, base = "" }) {
    super(canvas, { lite, see: true, bloom: 0.22 }); this.base = base;
    this.rows = 4; this.cols = lite ? 7 : 9; const n = this.rows * this.cols;
    this.look = { x: 0, y: 0 }; this.light = new THREE.Vector3(0, 0, 1.5); this.drag = 0;
    this.scene = new THREE.Scene(); this.cam = new THREE.PerspectiveCamera(32, 1, 0.1, 60);
    const g = tileGeometry(); this.attr = new THREE.InstancedBufferAttribute(new Float32Array(n * 4), 4); this.attr.setUsage(THREE.DynamicDrawUsage); g.setAttribute("aTile", this.attr);
    this.mat = new THREE.ShaderMaterial({ vertexShader: VERT, fragmentShader: FRAG, transparent: true, premultipliedAlpha: true, uniforms: uniforms({ uNoise: noiseTexture(), uPhotos: null, uEye: new THREE.Vector3(), uLight: this.light, uTime: 0, uFade: 0 }) });
    this.mesh = new THREE.InstancedMesh(g, this.mat, n); this.mesh.instanceMatrix.setUsage(THREE.DynamicDrawUsage); this.mesh.frustumCulled = false; this.scene.add(this.mesh);
    this.tiles = Array.from({ length: n }, (_, i) => ({ row: i % this.rows, col: Math.floor(i / this.rows), up: 0, v: 0, id: (Math.floor(i / this.rows) * 3 + (i % this.rows) * 7) % 16 }));
  }
  async load() { const t = await new THREE.TextureLoader().loadAsync(`${this.base}img/photos.webp`); t.anisotropy = 8; this.mat.uniforms.uPhotos.value = t; }
  resize() { if (!super.resize()) return; this.cam.aspect = this.aspect; this.cam.updateProjectionMatrix(); this.far = this.aspect < 0.9 ? 6.6 : 7.0; }
  hover(x, y, dx) { this.at = { x, y }; this.drag += dx * 0.5; }
  leave() { this.at = null; }
  press() { if (!this.at) return; this.wave = { x: this.light.x, y: this.light.y, t: 0 }; }

  draw(time, dt) {
    if (!this.far || !this.mat.uniforms.uPhotos.value) return;
    const c = this.cam, P = this.pointer, k = 1 - Math.exp(-dt * 4); this.look.x += (P.x - this.look.x) * k; this.look.y += (P.y - this.look.y) * k;
    const lx = this.look.x + Math.sin(time * 0.25) * 0.15, ly = this.look.y + Math.sin(time * 0.2) * 0.12;
    c.position.set(lx * 1.9 - 1.5, ly * 1.1 + 0.9, this.far); c.lookAt(lx * 0.25, 0, 0);
    this.drag *= Math.exp(-dt * 2.2); this.slide = (this.slide ?? 0) + dt * (0.10 + this.drag * 0.9);
    const hh = Math.tan((c.fov * Math.PI) / 360) * this.far, to = this.at ? [this.at.x * hh * this.aspect, this.at.y * hh, 1.0] : [Math.sin(time * 0.4) * 1.6, Math.cos(time * 0.31) * 0.8, 1.3];
    this.light.x += (to[0] - this.light.x) * k * 1.6; this.light.y += (to[1] - this.light.y) * k * 1.6; this.light.z += (to[2] - this.light.z) * k;
    if (this.wave && (this.wave.t += dt) > 2) this.wave = null;
    const step = W + 0.13, span = this.cols * step, m = new THREE.Matrix4(), p = new THREE.Vector3(), q = new THREE.Quaternion(), e = new THREE.Quaternion(), s = new THREE.Vector3(), X = new THREE.Vector3(1, 0, 0), Y = new THREE.Vector3(0, 1, 0), R = 8.5;
    this.tiles.forEach((t, i) => {
      const way = t.row % 2 ? 1 : -1; let u = (t.col * step + (t.row % 2) * step * 0.5 + way * this.slide) % span; if (u < 0) u += span; u -= span / 2;
      const y = (t.row - (this.rows - 1) / 2) * (H + 0.13), a = u / R, x = Math.sin(a) * R, z0 = R - Math.cos(a) * R; // the wall bends towards the viewer at its ends
      const d = Math.hypot(x - this.light.x, y - this.light.y); let want = this.at ? Math.exp(-d * d * 0.7) : 0.12 * Math.exp(-d * d * 0.6);
      if (this.wave) { const f = d0(this.wave, x, y) - this.wave.t * 4.5; want += Math.exp(-f * f * 5) * 0.9 * (1 - this.wave.t / 2); }
      t.v += ((want - t.up) * 90 - t.v * 11) * dt; t.up += t.v * dt;
      p.set(x, y, z0 * 0.8 + t.up * 1.55 + Math.sin(time * 0.8 + i * 1.3) * 0.018);
      q.setFromAxisAngle(Y, -a * 0.9 + clamp(this.light.x - x, -1.4, 1.4) * 0.26 * t.up); e.setFromAxisAngle(X, -clamp(this.light.y - y, -1, 1) * 0.34 * t.up); q.multiply(e);
      m.compose(p, q, s.setScalar(1)); this.mesh.setMatrixAt(i, m);
      this.attr.setXYZW(i, t.id, clamp(t.up), clamp((span / 2 - Math.abs(u)) / (step * 1.1)), 0);
    });
    this.mesh.instanceMatrix.needsUpdate = this.attr.needsUpdate = true;
    this.mat.uniforms.uEye.value.copy(c.position); this.mat.uniforms.uTime.value = time;
    const r = this.renderer; r.setClearColor(0, 0); r.setRenderTarget(this.targets.main); r.clear(); r.render(this.scene, c); this.finish(time);
  }
}
const d0 = (w, x, y) => Math.hypot(w.x - x, w.y - y);
