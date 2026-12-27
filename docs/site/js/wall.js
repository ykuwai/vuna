// The library as a curved wall of thick glass tiles. Each row can be pulled along and thrown, a
// tile opens when it is pressed, and the wall sorts itself: by tag, by a search, by duplicates.
import * as THREE from "../vendor/three.min.js";
import { Stage, clamp, lerp, uniforms, noiseTexture, photoLayers } from "./kit.js";
import { NOISE } from "./glsl.js";

const W = 1.6, H = 0.9, D = 0.13, GREEN = [0.10, 0.85, 0.36];
// What is in the pictures, by number: see img/photos.
const TAGS = [{ ids: [0, 14, 10, 9, 8], c: GREEN }, { ids: [5, 15, 4, 1], c: [0.12, 0.55, 1.0] }, { ids: [2, 7, 13, 12], c: [1.0, 0.62, 0.10] }, { ids: [3, 6, 11], c: [1.0, 0.25, 0.40] }], FOUND = [0, 14, 10, 9, 8, 2];

// A box with round corners and a rounded edge towards the viewer.
export function tileGeometry(w = W, h = H, d = D, r = 0.085, C = 7, B = 4) {
  const pos = [], idx = [], ring = [];
  for (let c = 0; c < 4; c++) for (let i = 0; i <= C; i++) { const a = (c + i / C) * Math.PI / 2; ring.push([(c === 0 || c === 3 ? 1 : -1) * (w / 2 - r), (c < 2 ? 1 : -1) * (h / 2 - r), Math.cos(a), Math.sin(a)]); }
  const n = ring.length, e = Math.min(0.035, r * 0.9), loops = [];
  const loop = (inset, z) => { loops.push(pos.length / 3); for (const [x, y, cx, cy] of ring) pos.push(x + cx * (r - inset), y + cy * (r - inset), z); };
  for (let i = 0; i <= B; i++) { const a = (i / B) * Math.PI / 2; loop(e * (1 - Math.sin(a)), d / 2 - e * (1 - Math.cos(a))); }
  loop(0, -d / 2);
  for (let l = 0; l < loops.length - 1; l++) for (let i = 0; i < n; i++) { const a = loops[l] + i, b = loops[l] + ((i + 1) % n), c = loops[l + 1] + i, q = loops[l + 1] + ((i + 1) % n); idx.push(a, c, b, b, c, q); }
  // The face has points of its own, so that it stays flat: a middle, four sides, four corners.
  const mid = pos.length / 3; for (let c = 0; c < 4; c++) pos.push(ring[c * (C + 1)][0], ring[c * (C + 1)][1], d / 2);
  const rim = pos.length / 3; for (const [x, y, cx, cy] of ring) pos.push(x + cx * (r - e), y + cy * (r - e), d / 2);
  idx.push(mid, mid + 1, mid + 2, mid, mid + 2, mid + 3);
  for (let c = 0; c < 4; c++) { const a = rim + c * (C + 1), z = a + C, n0 = rim + ((c + 1) % 4) * (C + 1), m1 = mid + ((c + 1) % 4); for (let i = 0; i < C; i++) idx.push(mid + c, a + i, a + i + 1); idx.push(mid + c, z, n0, mid + c, n0, m1); }
  const g = new THREE.BufferGeometry(); g.setAttribute("position", new THREE.Float32BufferAttribute(pos, 3)); g.setIndex(idx); g.computeVertexNormals();
  return g;
}

// Tiles with a picture on the face. Also the sleeves in js/music.js.
export function tileMaterial(w, h, bar) {
  return new THREE.ShaderMaterial({ transparent: true, premultipliedAlpha: true, side: THREE.DoubleSide, uniforms: uniforms({ uNoise: noiseTexture(), uPhotos: null, uEye: new THREE.Vector3(), uLight: new THREE.Vector3(0, 0, 1.5), uTime: 0, uDim: 1, uFloor: -99 }),
    vertexShader: `attribute vec4 aTile; attribute vec4 aEdge; varying vec3 vW, vN, vP; varying vec4 vT, vE;
void main(){ mat4 m = modelMatrix * instanceMatrix; vec4 w = m * vec4(position, 1.); vW = w.xyz; vN = mat3(m) * normal; vP = position; vT = aTile; vE = aEdge; gl_Position = projectionMatrix * viewMatrix * w; }`,
    fragmentShader: `precision highp float; varying vec3 vW, vN, vP; varying vec4 vT, vE; uniform sampler2DArray uPhotos; uniform vec3 uEye, uLight; uniform float uTime, uDim, uFloor; ${NOISE}
void main(){
  vec3 N = normalize(vN), V = normalize(uEye - vW), L = uLight - vW; float ld = length(L); L /= ld; float nv = clamp(dot(N, V), 0., 1.), F = .04 + .96 * pow(1. - nv, 5.);
  vec2 uv = clamp(vP.xy / vec2(${w.toFixed(3)}, ${h.toFixed(3)}) * (.985 - .05 * vT.y), -.498, .498); uv.x *= ${(w / h / (16 / 9)).toFixed(4)}; uv += .5;
  vec3 im = texture(uPhotos, vec3(uv.x, 1. - uv.y, floor(vT.x + .5)), -.4).rgb; im = pow(im, vec3(2.2)) * .92;
  float front = smoothstep(.27, .47, vP.z / ${bar ? D : 0.07});
  ${bar ? `// The green line shows how far each one was watched.
  float id = vT.x, w = .2 + .7 * fract(id * .618 + .13), line = smoothstep(-.405, -.41, vP.y) * step(.35, fract(id * .37)); im = mix(im, vP.x / ${w.toFixed(2)} + .5 < w ? vec3(.10, .75, .28) : im * .35 + .02, line);` : ""}
  float near = 1. / (1. + ld * ld * .5); vec3 key = normalize(vec3(-.4, .8, .6)), H1 = normalize(key + V), H2 = normalize(L + V);
  vec3 c = im * (.24 + .22 * max(dot(N, key), 0.) + .85 * near * max(dot(N, L), 0.) + vT.y * .25);
  vec3 edge = im * .55 + vec3(.05, .16, .11) + vec3(.30, .55, .42) * pow(max(dot(N, key), 0.), 2.) * .55 + vec3(.35, 1., .6) * near * .5; edge = mix(edge, vE.rgb * .9, vE.a);
  // A coloured frame on the face too, when the tile carries a tag.
  vec2 b = vec2(${(w / 2).toFixed(3)}, ${(h / 2).toFixed(3)}) - abs(vP.xy); c = mix(c, vE.rgb * .7, vE.a * smoothstep(.050, .038, min(b.x, b.y)));
  c = mix(edge, c, front);
  vec3 R = reflect(-V, N); float soft = smoothstep(.35, .75, R.y) * smoothstep(.9, .2, abs(R.x + .2));
  c += (vec3(.8, 1., .92) * (pow(max(dot(N, H2), 0.), 120.) * .5 * near + pow(max(dot(N, H1), 0.), 90.) * .05 + soft * F * 1.2) + vec3(.2, .8, .5) * F * .25) * vT.w;
  float a = vT.z; c *= vT.w * uDim * (uFloor > -90. ? smoothstep(-1.1, .1, vW.y - uFloor) : 1.);
  gl_FragColor = vec4(c * a, a);
}` });
}

export default class Wall extends Stage {
  constructor(canvas, { lite, base = "" }) {
    super(canvas, { lite, see: true, bloom: 0.22 }); this.base = base;
    this.rows = 4; this.cols = lite ? 7 : 9; const n = this.rows * this.cols, r = this.rows;
    this.look = { x: 0, y: 0 }; this.slide = new Float32Array(r); this.speed = Float32Array.from({ length: r }, (_, i) => (i % 2 ? 0.1 : -0.1)); this.mode = null; this.open = -1;
    this.scene = new THREE.Scene(); this.cam = new THREE.PerspectiveCamera(32, 1, 0.1, 60);
    const g = tileGeometry(), dyn = (k) => { const a = new THREE.InstancedBufferAttribute(new Float32Array(n * 4), 4); a.setUsage(THREE.DynamicDrawUsage); g.setAttribute(k, a); return a; }; this.attr = dyn("aTile"); this.edge = dyn("aEdge");
    this.mat = tileMaterial(W, H, true); this.light = this.mat.uniforms.uLight.value;
    this.mesh = new THREE.InstancedMesh(g, this.mat, n); this.mesh.instanceMatrix.setUsage(THREE.DynamicDrawUsage); this.mesh.frustumCulled = false; this.scene.add(this.mesh);
    this.tiles = Array.from({ length: n }, (_, i) => ({ i, row: i % r, col: Math.floor(i / r), up: 0, v: 0, id: (Math.floor(i / r) * 3 + (i % r) * 7) % 16, mix: 0, dim: 1, glow: 0, c: GREEN, p: new THREE.Vector3(), q: new THREE.Quaternion(), s: 1, to: null, m: new THREE.Matrix4() }));
  }
  async load() { this.mat.uniforms.uPhotos.value = await photoLayers(this.base, this.lite); }
  resize() { if (!super.resize()) return; this.cam.aspect = this.aspect; this.cam.updateProjectionMatrix(); this.far = this.aspect < 0.9 ? 6.6 : 7.0; this.hh = Math.tan((this.cam.fov * Math.PI) / 360) * this.far; this._arrange(); }

  // ---- arrangements. Each tile gets a place of its own, or steps back.
  act(mode) { this.mode = mode; this.open = -1; this._arrange(); }
  _arrange() {
    const half = this.hh * this.aspect, put = (t, x, y, z, s, c, rz = 0) => { t.to = { x, y, z, s, rz, c }; };
    for (const t of this.tiles) t.to = null;
    if (this.mode === "tags") {
      const gap = Math.min(1.75, (half * 2) / 4.7), s = (gap / W) * 0.88;
      TAGS.forEach((tag, g) => { const mine = this.tiles.filter((t) => tag.ids.includes(t.id)).slice(0, 9), dy = Math.min(0.30, 2.5 / mine.length); mine.forEach((t, j) => put(t, (g - 1.5) * gap, ((mine.length - 1) / 2 - j) * dy, 0.2 + j * 0.15, s, tag.c, Math.sin(j * 2.4 + g) * 0.05)); });
    } else if (this.mode === "search") {
      const cols = this.aspect < 0.9 ? 2 : 3, s = Math.min(1.12, (half * 2) / (cols * 1.75) / W * 1.45), n = FOUND.length, rows = Math.ceil(n / cols);
      FOUND.forEach((id, j) => { const t = this.tiles.find((o) => o.id === id); if (t) put(t, ((j % cols) - (cols - 1) / 2) * (W + 0.14) * s, ((rows - 1) / 2 - Math.floor(j / cols)) * (H + 0.14) * s - 0.12, 0.9, s, null); });
    } else if (this.mode === "twins") {
      const pairs = [0, 5, 10, 7, 11, 2, 6].map((id) => this.tiles.filter((t) => t.id === id).slice(0, 2)).filter((p) => p.length > 1).slice(0, this.aspect < 0.9 ? 3 : 4), cols = this.aspect < 0.9 ? 1 : 2, rows = Math.ceil(pairs.length / cols), s = Math.min(1, (half * 2) / (cols * 4.7));
      pairs.forEach((p, k) => p.forEach((t, j) => put(t, (((k % cols) - (cols - 1) / 2) * 2.45 + (j - 0.5) * 1.03) * W * s, ((rows - 1) / 2 - Math.floor(k / cols)) * 1.42 * s, 0.8 + j * 0.12, s, TAGS[2].c)));
    }
  }

  hover(x, y, dx) { this.at = { x, y }; if (!this.held && this.over !== undefined && this.over >= 0) { const r = this.tiles[this.over].row; this.speed[r] = clamp(this.speed[r] + dx * 0.9, -4, 4); } }
  leave() { this.at = null; }
  // The tile under the pointer.
  _pick(x, y) {
    const o = this.cam.position, d = new THREE.Vector3(x, y, 0.5).unproject(this.cam).sub(o), inv = new THREE.Matrix4(), a = new THREE.Vector3(), b = new THREE.Vector3(); let best = -1, near = 1e9;
    for (const t of this.tiles) { inv.copy(t.m).invert(); a.copy(o).applyMatrix4(inv); b.copy(o).add(d).applyMatrix4(inv).sub(a); const k = (D / 2 - a.z) / b.z; if (k > 0 && k < near && Math.abs(a.x + b.x * k) < W / 2 && Math.abs(a.y + b.y * k) < H / 2) { near = k; best = t.i; } }
    return best;
  }
  overMark(x, y) { return (this.over = this._pick(x, y)) >= 0; }
  grab(x, y) { const i = this._pick(x, y); this.held = { row: i >= 0 && !this.mode && this.open < 0 ? this.tiles[i].row : -1 }; return true; }
  drag(dx, dy, dt) {
    const d = dx * this.hh * this.aspect * 1.05, k = 1 / Math.max(dt, 0.008);
    for (let r = 0; r < this.rows; r++) { const w = this.held.row < 0 || this.held.row === r ? 1 : 0.35; this.slide[r] += d * w; this.speed[r] = lerp(this.speed[r], d * w * k, 0.4); }
  }
  release(idle) { this.held = null; if (idle > 0.09) this.speed.fill(0); }
  press(x, y) { const i = this._pick(x, y); this.open = this.open >= 0 ? -1 : i; }

  draw(time, dt) {
    if (!this.far || !this.mat.uniforms.uPhotos.value) return;
    const c = this.cam, P = this.pointer, k = 1 - Math.exp(-dt * 4), quiet = this.mode || this.open >= 0 ? 0.45 : 1; this.look.x += (P.x * quiet - this.look.x) * k; this.look.y += (P.y * quiet - this.look.y) * k;
    this.lean = lerp(this.lean ?? 1, quiet < 1 ? 0.25 : 1, k);
    const lx = this.look.x + Math.sin(time * 0.25) * 0.15 * quiet, ly = this.look.y + Math.sin(time * 0.2) * 0.12 * quiet;
    c.position.set(lx * 1.9 - 1.5 * this.lean, ly * 1.1 + 0.9 * this.lean, this.far); c.lookAt(lx * 0.25, 0, 0); c.updateMatrixWorld();
    const to = this.at ? [this.at.x * this.hh * this.aspect, this.at.y * this.hh, 1.0] : [this.light.x, this.light.y, 1.3];
    this.light.x += (to[0] - this.light.x) * k * 1.6; this.light.y += (to[1] - this.light.y) * k * 1.6; this.light.z += (to[2] + (quiet < 1 ? 1.4 : 0) - this.light.z) * k;
    for (let r = 0; r < this.rows; r++) { if (!this.held) this.slide[r] += this.speed[r] * dt; const rest = this.speed[r] < 0 ? -0.1 : 0.1; this.speed[r] = rest + (this.speed[r] - rest) * Math.exp(-dt * 1.1); }
    const step = W + 0.13, span = this.cols * step, p = new THREE.Vector3(), q = new THREE.Quaternion(), e = new THREE.Quaternion(), s = new THREE.Vector3(), X = new THREE.Vector3(1, 0, 0), Y = new THREE.Vector3(0, 1, 0), Z = new THREE.Vector3(0, 0, 1), R = 8.5, slow = 1 - Math.exp(-dt * 7);
    for (const t of this.tiles) {
      const i = t.i; let u = (t.col * step + (t.row % 2) * step * 0.5 + this.slide[t.row]) % span; if (u < 0) u += span; u -= span / 2;
      const y = (t.row - (this.rows - 1) / 2) * (H + 0.13), a = u / R, x = Math.sin(a) * R, z0 = R - Math.cos(a) * R; // the wall bends towards the viewer at its ends
      const here = t.to ? this.over === i && this.at : this.at, d = Math.hypot(x - this.light.x, y - this.light.y), want = this.open >= 0 ? 0 : t.to ? (here ? 0.35 : 0) : this.at && !this.mode ? Math.exp(-d * d * 0.7) : 0;
      t.v += ((want - t.up) * 90 - t.v * 11) * dt; t.up += t.v * dt;
      p.set(x, y, z0 * 0.8 + t.up * 1.55 + Math.sin(time * 0.8 + i * 1.3) * 0.018);
      q.setFromAxisAngle(Y, -a * 0.9 + clamp(this.light.x - x, -1.4, 1.4) * 0.26 * t.up); e.setFromAxisAngle(X, -clamp(this.light.y - y, -1, 1) * 0.34 * t.up); q.multiply(e);
      let size = 1, fade = clamp((span / 2 - Math.abs(u)) / (step * 1.1)), dim = 1, glow = 0;
      const opened = this.open === i, away = (this.mode && !t.to) || (this.open >= 0 && !opened), target = opened || t.to;
      if (away) dim = this.open >= 0 ? 0.35 : 0.16;
      // On its way to a place of its own, one tile after another.
      t.mix = clamp(t.mix + (target ? dt * 1.5 : -dt * 1.9)); const m = clamp(t.mix * 1.6 - (opened ? 0 : (i % 9) * 0.07)), f = m * m * (3 - 2 * m);
      if (opened) { const D0 = 3.1, h = Math.min(Math.tan((c.fov * Math.PI) / 360) * D0 * 1.72 / H, Math.tan((c.fov * Math.PI) / 360) * D0 * this.aspect * 1.84 / W); t.goal = { p: new THREE.Vector3(0, 0, -D0).applyQuaternion(c.quaternion).add(c.position), q: c.quaternion.clone().multiply(e.setFromAxisAngle(Y, this.look.x * -0.35)).multiply(new THREE.Quaternion().setFromAxisAngle(X, this.look.y * 0.3)), s: h }; }
      else if (t.to) { t.goal = { p: new THREE.Vector3(t.to.x, t.to.y + Math.sin(time * 0.9 + i) * 0.015, t.to.z + t.up * 0.9), q: new THREE.Quaternion().setFromAxisAngle(Z, t.to.rz), s: t.to.s }; if (t.to.c) { t.c = t.to.c; glow = 1; } }
      if (t.goal && t.mix > 0) {
        // From one place to the next it glides; from the wall it takes a small bow.
        t.now ??= { p: t.goal.p.clone(), q: t.goal.q.clone(), s: t.goal.s }; if (target) { t.now.p.lerp(t.goal.p, slow); t.now.q.slerp(t.goal.q, slow); t.now.s = lerp(t.now.s, t.goal.s, slow); }
        p.lerp(t.now.p, f); p.z += Math.sin(f * Math.PI) * 0.9; q.slerp(t.now.q, f); size = lerp(1, t.now.s, f); fade = lerp(fade, 1, f);
      } else t.now = null;
      t.dim += (dim - t.dim) * k; t.glow += (glow - t.glow) * k;
      t.m.compose(p, q, s.setScalar(size)); this.mesh.setMatrixAt(i, t.m);
      this.attr.setXYZW(i, t.id, clamp(Math.max(t.up, opened ? f * 1.6 : t.to ? f * 0.7 : 0), 0, 1.6), fade, t.dim); this.edge.setXYZW(i, ...t.c, t.glow * f);
    }
    this.mesh.instanceMatrix.needsUpdate = this.attr.needsUpdate = this.edge.needsUpdate = true;
    this.mat.uniforms.uEye.value.copy(c.position); this.mat.uniforms.uTime.value = time;
    const r = this.renderer; r.setClearColor(0, 0); r.setRenderTarget(this.targets.main); r.clear(); r.render(this.scene, c); this.finish(time);
  }
}
