// The first scene: an aurora over a lake, in 3D. The mountains, the forest, the water, the
// falling beech leaves and the logo are all geometry; the pointer is wind, a hand in the water
// and a pull on the light.
import * as THREE from "../vendor/three.min.js";
import { Stage, clamp, lerp, random, uniforms, noiseTexture } from "./kit.js";
import * as G from "./glsl.js";

const LOGO = "M744.5 512C744.5 542.1 704.4 572.4 651.5 606.6C619.4 627.3 547.4 670.9 486.3 702.4C430.1 731.4 383.4 750.5 357.2 735.3C331.3 720.3 325.3 670.7 322.6 608.1C320.4 554.4 320.4 469.9 322.6 416.3C325.4 350.6 331.3 303.3 357.6 288.5C383.8 273.7 430 292.6 486 321.4C533.5 345.9 603 386.2 651.2 417.2C704.2 451.5 744.5 481.8 744.5 512Z";

function geometry(pos, idx, extra = {}) {
  const g = new THREE.BufferGeometry();
  g.setAttribute("position", new THREE.Float32BufferAttribute(pos, 3)); g.setIndex(idx);
  for (const [k, [a, n]] of Object.entries(extra)) g.setAttribute(k, new THREE.Float32BufferAttribute(a, n));
  g.computeVertexNormals();
  return g;
}

// The logo as a thick pebble: rings from the middle to the outline, front and back, one shared rim.
function markGeometry(N = 200, R = 34) {
  const path = document.createElementNS("http://www.w3.org/2000/svg", "path"); path.setAttribute("d", LOGO);
  const total = path.getTotalLength(), cx = 480, cy = 512, k = 1 / 440, pos = [], uv = [], idx = [];
  const rim = Array.from({ length: N }, (_, i) => { const p = path.getPointAtLength((i / N) * total); return [p.x, p.y]; });
  const put = (x, y, z) => { pos.push((x - 520) * k, (512 - y) * k, z); uv.push((x - 320) / 424, 1 - (y - 284) / 456); };
  // Flat in the middle, round towards the rim.
  const height = (r) => 0.155 * Math.pow(1 - Math.pow(r, 3.4), 0.5);
  for (const side of [1, -1]) {
    const base = pos.length / 3; put(cx, cy, side * height(0));
    for (let j = 1; j <= R; j++) { const r = Math.sin((j / R) * Math.PI / 2); for (const [x, y] of rim) put(cx + (x - cx) * r, cy + (y - cy) * r, side * height(Math.min(r, 1))); }
    const at = (j, i) => base + 1 + (j - 1) * N + (i % N), tri = (a, b, c) => (side > 0 ? idx.push(a, c, b) : idx.push(a, b, c));
    for (let i = 0; i < N; i++) tri(base, at(1, i), at(1, i + 1));
    for (let j = 1; j < R; j++) for (let i = 0; i < N; i++) { tri(at(j, i), at(j + 1, i), at(j + 1, i + 1)); tri(at(j, i), at(j + 1, i + 1), at(j, i + 1)); }
  }
  const g = geometry(pos, idx, { uv: [uv, 2] }), n = g.attributes.normal, half = pos.length / 6;
  // The two halves meet at the rim: one normal, pointing outwards.
  for (let i = 0; i < N; i++) { const a = 1 + (R - 1) * N + i, b = a + half, x = n.getX(a) + n.getX(b), y = n.getY(a) + n.getY(b), l = Math.hypot(x, y); n.setXYZ(a, x / l, y / l, 0); n.setXYZ(b, x / l, y / l, 0); }
  return g;
}

// A beech leaf about one unit long. Two skins with a rolled edge between them, and a stem.
export function leafGeometry(S = 36, T = 7) {
  const pos = [], uv = [], idx = [], width = (s) => 0.34 * Math.pow(Math.sin(Math.PI * Math.pow(clamp(s, 0.0005, 0.9995), 0.86)), 0.78);
  const place = (s, t) => {
    const ph = 9 * s - Math.abs(t) * 1.7, w = width(s) * (1 + 0.035 * Math.cos((9 * s - 1.7) * 2 * Math.PI) * Math.abs(t) ** 3);
    const x = s - 0.5, y = t * w;
    const z = 0.42 * Math.abs(y) * (0.5 + 0.5 * Math.cos(s * 3)) - 0.011 * Math.cos(ph * 2 * Math.PI) * Math.min(1, Math.abs(t) * 3) * (1 - 0.3 * Math.abs(t)) - 0.55 * x * x + 0.10 * Math.sin(s * 5 + t * 1.4) * t * t;
    return [x, y, z];
  };
  const thick = (s, t) => 0.0135 * Math.sqrt(Math.max(0, 1 - t ** 8)) * (0.35 + 0.65 * Math.min(1, width(s) * 6)) + 0.010 * Math.exp(-((t * width(s)) ** 2) * 2600);
  const cols = 2 * T + 1;
  for (const side of [1, -1]) for (let i = 0; i <= S; i++) for (let j = 0; j < cols; j++) {
    const s = i / S, a = (j - T) / T, t = Math.sign(a) * (1 - (1 - Math.abs(a)) ** 1.5), p = place(s, t);
    pos.push(p[0], p[1], p[2] + side * thick(s, t)); uv.push(s, t);
  }
  const back = (S + 1) * cols;
  for (let i = 0; i < S; i++) for (let j = 0; j < cols - 1; j++) {
    const a = i * cols + j, b = a + 1, c = a + cols, d = c + 1;
    idx.push(a, c, b, b, c, d); idx.push(back + a, back + b, back + c, back + b, back + d, back + c);
  }
  // The edge between the skins.
  for (let i = 0; i < S; i++) for (const j of [0, cols - 1]) { const a = i * cols + j, c = a + cols; j ? idx.push(a, c, back + a, c, back + c, back + a) : idx.push(a, back + a, c, c, back + a, back + c); }
  const base = pos.length / 3, K = 6, M = 7;
  for (let i = 0; i <= M; i++) for (let j = 0; j < K; j++) {
    const s = i / M, r = 0.0125 * (1 - s * 0.35) + (i === M ? 0.004 : 0), q = (j / K) * 2 * Math.PI, z = -0.1375 - 0.13 * s * s;
    pos.push(-0.47 - s * 0.25, r * Math.cos(q), z + 0.02 + r * Math.sin(q)); uv.push(0, -3);
    if (i < M) { const a = base + i * K + j, b = base + i * K + ((j + 1) % K); idx.push(a, a + K, b, b, a + K, b + K); }
  }
  return geometry(pos, idx, { uv: [uv, 2] });
}

// Value noise for the shape of the land, on the CPU once.
function landNoise() {
  const r = random(5), p = Float32Array.from({ length: 65536 }, r);
  const at = (x, y) => p[((y & 255) << 8) | (x & 255)];
  const n = (x, y) => { const i = Math.floor(x), j = Math.floor(y); let f = x - i, g = y - j; f = f * f * (3 - 2 * f); g = g * g * (3 - 2 * g); return lerp(lerp(at(i, j), at(i + 1, j), f), lerp(at(i, j + 1), at(i + 1, j + 1), f), g); };
  const ridge = (x, y, o) => { let a = 0.5, s = 0, w = 1; for (let i = 0; i < o; i++) { let v = 1 - Math.abs(2 * n(x, y) - 1); v *= v * w; w = clamp(v * 2); s += a * v; a *= 0.5; [x, y] = [x * 1.62 + y * 1.2 + 7, y * 1.62 - x * 1.2 + 3]; } return s; };
  return { n, ridge };
}

export default class Lake extends Stage {
  constructor(canvas, { lite }) {
    super(canvas, { lite, bloom: 0.55 });
    this.calm = false; this.surge = 0; this.drops = []; this.turn = { yaw: 0, pitch: 0, vy: 0, vp: 0 }; this.pose = new THREE.Quaternion().setFromEuler(new THREE.Euler(0.02, -0.32, 0)); this.whirl = new THREE.Vector3(); this.look = { x: 0, y: 0 }; this.push = 0;
    const map = lite ? [640, 160] : [1024, 256], plan = lite ? 896 : 1536;
    this.sky = this.target("sky", ...map, { generateMipmaps: true, minFilter: THREE.LinearMipmapLinearFilter, wrapS: THREE.RepeatWrapping });
    this.field = this.target("field", plan, plan, { generateMipmaps: true, minFilter: THREE.LinearMipmapLinearFilter });
    this.mField = this.pass(G.FIELD, { uTime: 0, uPush: 0, uPtr: new THREE.Vector3(0, 0.5, -1) });
    this.shared = { uNoise: { value: noiseTexture() }, uSky: { value: this.sky.texture }, uTime: { value: 0 }, uSurge: { value: 0 }, uEye: { value: new THREE.Vector3() }, uMirror: { value: 0 }, uLamp: { value: new THREE.Vector3() } };
    const light = { uField: this.field.texture, uTime: 0, uSurge: 0, uTexel: 1 / plan * 6.66 };
    this.mSky = this.pass(G.SKY, { ...light, uSteps: 20, uFresh: 1 }); this.mView = this.pass(G.VIEW, { ...light, uSteps: lite ? 36 : 64, uEye: new THREE.Vector3(), uUnproject: new THREE.Matrix4() });
    this.mSky.transparent = true; this.mCopy = this.pass(G.COPY, { t: null });
    const mat = (vertexShader, fragmentShader, extra = {}, o = {}) => new THREE.ShaderMaterial({ vertexShader, fragmentShader, uniforms: { ...this.shared, ...uniforms(extra) }, ...o });
    this.scene = new THREE.Scene(); this.world = new THREE.Group(); this.scene.add(this.world);
    this.cam = new THREE.PerspectiveCamera(40, 1, 0.1, 900); this.cam.rotation.order = "YXZ"; this.sectors = [];

    this.backdrop = new THREE.Mesh(this.quad.geometry, mat(G.QUAD, G.BACKDROP, { uUnproject: this.mView.uniforms.uUnproject.value, uView: null, uPx: new THREE.Vector2() }, { depthWrite: false, depthTest: false }));
    this.backdrop.frustumCulled = false; this.backdrop.renderOrder = -10; this.scene.add(this.backdrop);
    this._land(mat); this._water(mat);
    this.mark = new THREE.Mesh(markGeometry(), mat(G.MARK_V, G.MARK_F, { uBack: null, uRes: new THREE.Vector2(), uRight: new THREE.Vector3(), uUp: new THREE.Vector3() })); this.world.add(this.mark);
    this._leaves(mat);
  }

  // What stands in one eighth of the circle, so that the part behind the viewer can be left out.
  _sector(k, mesh) { mesh.frustumCulled = false; const a = ((k + 0.5) / 8) * 2 * Math.PI - Math.PI; this.sectors.push({ mesh, x: Math.sin(a), z: -Math.cos(a) }); this.world.add(mesh); }

  // Mountains on rings around the viewer, so that near land has more detail than far land.
  _land(mat) {
    const { n, ridge } = landNoise(), A = this.lite ? 560 : 1040, R = this.lite ? 70 : 110, pos = [], idx = [];
    const height = (x, z) => {
      const r = Math.hypot(x, z), a = Math.atan2(x, -z);
      const shore = Math.max(41, 62 + 26 * Math.sin(a * 2 + 0.6) + 20 * (n(Math.sin(a) * 6 + 29, Math.cos(a) * 6 + 22) - 0.5) - 26 * Math.exp(-(((a + 0.62) / 0.17) ** 2)) - 22 * Math.exp(-(((a - 0.74) / 0.16) ** 2)));
      const in_ = clamp((r - shore) / 26), rise = clamp((r - shore - 30) / 170);
      const low = (n(x * 0.05, z * 0.05) * 5 + n(x * 0.16, z * 0.16) * 1.6) * in_;
      const gap = 0.34 + 0.66 * clamp(Math.abs(a - 0.04) / 0.42) ** 1.3;
      return -1.2 + 1.5 * in_ + low + ridge(x * 0.0105 + 3.3, z * 0.0105 + 8.1, 6) * 112 * rise ** 1.25 * gap;
    };
    for (let j = 0; j <= R; j++) for (let i = 0; i <= A; i++) { const a = lerp(-Math.PI, Math.PI, i / A), r = 34 * Math.pow(420 / 34, j / R), x = Math.sin(a) * r, z = -Math.cos(a) * r; pos.push(x, height(x, z), z); }
    const parts = Array.from({ length: 8 }, () => []);
    for (let j = 0; j < R; j++) for (let i = 0; i < A; i++) { const a = j * (A + 1) + i, b = a + 1, c = a + A + 1, t = [a, b, c, b, c + 1, c]; idx.push(...t); parts[Math.floor((i / A) * 8)].push(...t); }
    const land = geometry(pos, idx), rock = mat(G.LAND_V, G.LAND_F), N = land.attributes.normal;
    // The ring closes behind the viewer: its two ends share their light.
    for (let j = 0; j <= R; j++) { const a = j * (A + 1), b = a + A, x = N.getX(a) + N.getX(b), y = N.getY(a) + N.getY(b), z = N.getZ(a) + N.getZ(b), l = Math.hypot(x, y, z); N.setXYZ(a, x / l, y / l, z / l); N.setXYZ(b, x / l, y / l, z / l); }
    parts.forEach((p, k) => { const g = new THREE.BufferGeometry(); g.setAttribute("position", land.attributes.position); g.setAttribute("normal", N); g.setIndex(p); this._sector(k, new THREE.Mesh(g, rock)); });

    // Spruces: seven skirts of branches each, thousands of them along the shore.
    const p = [], ix = [], K = 7, tiers = this.lite ? 5 : 7;
    for (let t = 0; t < tiers; t++) { const y0 = 0.10 + (t / tiers) * 0.82, r = 0.17 * (1 - t / tiers) + 0.02, y1 = y0 + 0.24 - 0.08 * (t / tiers), b = p.length / 3; p.push(0, Math.min(1, y1), 0); for (let k = 0; k <= K; k++) { const q = (k / K) * 6.2832 + t; const rr = r * (k % 2 ? 1 : 0.72); p.push(Math.cos(q) * rr, y0 - (k % 2 ? 0.03 : 0), Math.sin(q) * rr); if (k < K) ix.push(b, b + k + 2, b + k + 1); } }
    const b = p.length / 3; for (let k = 0; k < 4; k++) { const q = k * 1.5708; p.push(Math.cos(q) * 0.016, 0.16, Math.sin(q) * 0.016, Math.cos(q) * 0.02, -0.05, Math.sin(q) * 0.02); const c = b + k * 2, d = b + ((k + 1) % 4) * 2; ix.push(c, d, c + 1, d, d + 1, c + 1); }
    const rnd = random(21), woods = Array.from({ length: 8 }, () => [[], []]), want = this.lite ? 3400 : 10500; let count = 0;
    for (let i = 0; i < want * 9 && count < want; i++) {
      const a = lerp(-Math.PI, Math.PI, rnd()), r = 36 + 105 * rnd() ** 1.4, x = Math.sin(a) * r, z = -Math.cos(a) * r, h = height(x, z);
      if (h < 0.25 || h > 17 || n(x * 0.09 + 5, z * 0.09) < 0.36) continue;
      const [trees, base] = woods[Math.min(7, Math.floor((a / Math.PI + 1) * 4))]; count++;
      trees.push(x, z, (2.6 + 3.8 * rnd()) * (0.75 + 0.5 * n(x * 0.05, z * 0.05)), rnd()); base.push(h);
    }
    const wood = mat(G.TREE_V, G.TREE_F), one = geometry(p, ix);
    woods.forEach(([trees, base], k) => {
      const tree = new THREE.BufferGeometry(); tree.setAttribute("position", one.attributes.position); tree.setAttribute("normal", one.attributes.normal); tree.setIndex(one.index);
      tree.setAttribute("aTree", new THREE.InstancedBufferAttribute(new Float32Array(trees), 4)); tree.setAttribute("aBase", new THREE.InstancedBufferAttribute(new Float32Array(base), 1));
      this._sector(k, new THREE.InstancedMesh(tree, wood, base.length));
    });
  }

  _water(mat) {
    const N = 384, o = { minFilter: THREE.LinearFilter };
    this.waves = [this.target("w0", N, N, o), this.target("w1", N, N, o)]; this.area = { x: 0, z: -6, s: 42 };
    this.mWaves = this.pass(G.WAVES, { uPrev: null, uDrop: Array.from({ length: 6 }, () => new THREE.Vector4(0, 0, 1, 0)), uTexel: 1 / N });
    this.lake = new THREE.Mesh(new THREE.PlaneGeometry(1400, 1400), mat(G.LAKE_V, G.LAKE_F, { uWave: null, uRefl: null, uArea: new THREE.Vector4(this.area.x, this.area.z, this.area.s, this.area.s), uRes: new THREE.Vector2(), uTexel: 1 / N }));
    this.lake.rotation.x = -Math.PI / 2; this.lake.frustumCulled = false; this.scene.add(this.lake);
  }

  _leaves(mat) {
    const n = this.nLeaves = this.lite ? 36 : 84, g = leafGeometry(), rnd = (this.rnd = random(77)), look = new Float32Array(n * 4);
    this.leaves = Array.from({ length: n }, (_, i) => {
      look.set([rnd(), rnd() < 0.38 ? 0.35 + 0.65 * rnd() : 0, rnd(), 0], i * 4);
      const l = { p: new THREE.Vector3(), v: new THREE.Vector3(), q: new THREE.Quaternion(), w: new THREE.Vector3(), size: 1, wet: 0 };
      this._drop(l, true); return l;
    });
    g.setAttribute("aLook", new THREE.InstancedBufferAttribute(look, 4));
    this.leafMesh = new THREE.InstancedMesh(g, mat(G.LEAF_V, G.LEAF_F), n); this.leafMesh.instanceMatrix.setUsage(THREE.DynamicDrawUsage); this.leafMesh.frustumCulled = false;
    this.world.add(this.leafMesh);
  }
  _drop(l, anywhere) {
    const r = this.rnd, far = 11 * Math.sqrt(r()), a = r() * 2 * Math.PI, c = this.home ?? { x: 3, z: -8.5 };
    l.p.set(c.x + Math.cos(a) * far + (anywhere ? 0 : 3), anywhere ? lerp(0.4, 8, r()) : lerp(5.5, 9, r()), c.z + Math.sin(a) * far);
    l.v.set(-0.3, -0.3, 0); l.q.set(r() - 0.5, r() - 0.5, r() - 0.5, r() - 0.5).normalize(); l.w.set(r() - 0.5, r() - 0.5, r() - 0.5).multiplyScalar(3); l.size = lerp(0.26, 0.5, r()); l.wet = 0;
  }

  resize() {
    if (!super.resize()) return;
    this.target("refl", this.W / 2, this.H / 2, { depthBuffer: true });
    this.target("view", this.W * (this.lite ? 0.42 : 0.6), this.H * (this.lite ? 0.42 : 0.6), { minFilter: THREE.LinearFilter });
    this.target("back", this.W / 2, this.H / 2, { generateMipmaps: true, minFilter: THREE.LinearMipmapLinearFilter }); this.fresh = true;
    // Beside the words on a wide screen, below them on a narrow one.
    const tall = this.tall = this.aspect < 1.05;
    this.cam.fov = tall ? 46 : 40; this.cam.aspect = this.aspect; this.cam.updateProjectionMatrix();
    const horizon = tall ? -0.60 : -0.44; this.cam.projectionMatrix.elements[9] = -horizon; this.cam.projectionMatrixInverse.copy(this.cam.projectionMatrix).invert();
    const Z = 9.5, hh = Math.tan((this.cam.fov * Math.PI) / 360) * Z, wide = hh * this.aspect;
    this.home = new THREE.Vector3(tall ? 0 : clamp(wide * 0.47, 0, 4.6), 0, -Z + 1);
    this.size = tall ? Math.min(2.5, wide * 1.12) : Math.min(3.35, wide * 0.72); this.home.y = this.size * 0.5 + (tall ? 0.55 : 0.85);
  }

  // ---- the pointer. x, y: -1 to 1, y up.
  _ray(x, y) { return new THREE.Vector3(x, y, 0.5).applyMatrix4(this.cam.projectionMatrixInverse).applyQuaternion(this.cam.quaternion).normalize(); }
  hover(x, y, dx, dy) { // a move of the pointer, in the same units
    if (!this.home) return;
    const d = this._ray(x, y), v = Math.hypot(dx, dy); this.aim = d; this.gust = { x: dx, y: dy, t: 1 };
    this.push = Math.min(1, this.push + v * 1.6);
    // Passing by sets the logo turning, and it keeps the turn.
    if (!this.held && this._miss(d) < this.size * 0.75) this._spin(dx, dy, 3.2);
    if (d.y < -0.01) this._touch(d, 0.045 * Math.min(1, v * 12), 0.35);
  }
  _miss(d) { const to = this.home.clone().sub(this.cam.position), a = to.dot(d); return Math.sqrt(Math.max(0, to.lengthSq() - a * a)); }
  // Turns about the axes of the screen.
  _axes(dx, dy) { return new THREE.Vector3(-dy, dx * this.aspect, 0).applyQuaternion(this.cam.quaternion); }
  _spin(dx, dy, k) { this.whirl.addScaledVector(this._axes(dx, dy), k); const l = this.whirl.length(); if (l > 14) this.whirl.multiplyScalar(14 / l); }
  _roll(v, t) { const a = v.length() * t; if (a > 1e-6) this.pose.premultiply(new THREE.Quaternion().setFromAxisAngle(v.clone().normalize(), a)).normalize(); }

  // ---- dragging: the logo turns in the hand, anywhere else the viewer walks round it. Both keep
  // the speed they are let go with, and stay where they come to rest.
  grab(x, y) { if (!this.home) return false; this.held = this.overMark(x, y) ? "mark" : "view"; this.turn.vy = this.turn.vp = 0; if (this.held === "mark") this.whirl.set(0, 0, 0); return true; }
  drag(dx, dy, dt) {
    const T = this.turn, k = 1 / Math.max(dt, 0.008);
    if (this.held === "mark") { const a = this._axes(dx, dy).multiplyScalar(2.4); this._roll(a, 1); this.whirl.lerp(a.multiplyScalar(k), 0.4); }
    else { const y = -dx * 0.62 * Math.max(0.8, this.aspect), p = -dy * 0.42; T.yaw += y; this._pitch(p); T.vy = lerp(T.vy, y * k, 0.4); T.vp = lerp(T.vp, p * k, 0.4); }
  }
  release(idle) { this.held = null; if (idle > 0.09) { this.turn.vy = this.turn.vp = 0; this.whirl.set(0, 0, 0); } }
  _pitch(d) { this.turn.pitch = clamp(this.turn.pitch + d, -0.5, 0.55); }

  press(x, y) {
    if (!this.home) return;
    const d = this._ray(x, y);
    if (this._miss(d) < this.size * 0.5) { this.surge = 1; this.whirl.y += 9; this._ring(this.home.x, this.home.z, 1.1, 0.16); for (const l of this.leaves) if (!l.wet) { const o = l.p.clone().sub(this.home); l.v.addScaledVector(o.normalize(), 5 / (1 + o.length() * 0.2)); l.w.multiplyScalar(3); } }
    else if (d.y < -0.01) this._touch(d, 0.16, 0.6);
    else { this.surge = Math.max(this.surge, 0.5); this.push = 1; }
  }
  overMark(x, y) { return !!this.home && this._miss(this._ray(x, y)) < this.size * 0.42; }
  _touch(d, strength, radius) { const k = -this.cam.position.y / d.y; this._ring(this.cam.position.x + d.x * k, this.cam.position.z + d.z * k, radius, strength); }
  _ring(x, z, radius, strength) { const a = this.area, u = (x - a.x) / a.s + 0.5, v = (z - a.z) / a.s + 0.5; if (u > 0.02 && u < 0.98 && v > 0.02 && v < 0.98) this.drops.push([u, v, radius / a.s, strength]); }

  // ---- motion
  _fly(dt, time) {
    const up = new THREE.Vector3(0, 0, 1), n = new THREE.Vector3(), rel = new THREE.Vector3(), t = new THREE.Vector3(), q = new THREE.Quaternion(), gust = this.gust, eye = this.cam.position, cy = Math.cos(this.turn.yaw), sy = Math.sin(this.turn.yaw), m = new THREE.Matrix4(), s = new THREE.Vector3();
    this.leaves.forEach((l, i) => {
      if (l.wet) {
        // On the water: it lies flat, bobs and drifts, then goes under.
        l.wet += dt; n.copy(up).applyQuaternion(l.q); t.crossVectors(n, s.set(0, n.y < 0 ? -1 : 1, 0)).multiplyScalar(4 * dt); q.set(t.x / 2, t.y / 2, t.z / 2, 1).normalize(); l.q.premultiply(q).normalize();
        l.v.multiplyScalar(1 - dt * 0.8); l.p.addScaledVector(l.v, dt); l.p.x -= dt * 0.05; l.p.y = 0.045 * l.size + 0.012 * Math.sin(time * 1.6 + i) - Math.max(0, l.wet - 13) * 0.05; if (l.wet > 16) this._drop(l);
      } else {
        // In the air: broadside it is held back, edge on it slips. That is what makes it swing.
        n.copy(up).applyQuaternion(l.q);
        const wx = -0.55 - 0.4 * Math.sin(time * 0.23 + l.p.y * 0.3) + 0.25 * Math.sin(time * 0.9 + i), wy = 0.16 * Math.sin(time * 0.7 + l.p.x * 0.6 + i), wz = 0.2 * Math.sin(time * 0.4 + i * 1.7);
        rel.set(l.v.x - wx, l.v.y - wy, l.v.z - wz); const vn = rel.dot(n);
        l.v.y -= 1.5 * dt; l.v.addScaledVector(n, -vn * Math.min(1, 3.4 * dt)); l.v.addScaledVector(rel.addScaledVector(n, -vn), -Math.min(1, 0.75 * dt));
        t.crossVectors(n, l.v); l.w.addScaledVector(t, 2.6 * dt * Math.sign(vn || 1)); l.w.x += Math.sin(time * 1.1 + i * 2) * 1.6 * dt; l.w.y += Math.cos(time * 0.8 + i) * 1.6 * dt; l.w.multiplyScalar(1 - Math.min(1, 0.9 * dt));
        if (gust && this.aim) { // the pointer is wind
          t.copy(l.p).sub(eye); const a = t.dot(this.aim), d2 = Math.max(0, t.lengthSq() - a * a), k = Math.exp(-d2 / 2.6) * gust.t;
          if (k > 0.01) { l.v.x += (gust.x * 26 * cy - Math.abs(gust.x) * 8 * sy) * k * dt * 12; l.v.y += (gust.y * 26 + Math.abs(gust.x) * 6) * k * dt * 12; l.v.z -= (gust.x * 26 * sy + Math.abs(gust.x) * 8 * cy) * k * dt * 12; l.w.z += gust.x * 60 * k * dt * 12; l.w.x += gust.y * 50 * k * dt * 12; }
        }
        const sp = l.v.length(); if (sp > 7) l.v.multiplyScalar(7 / sp); const ws = l.w.length(); if (ws > 9) l.w.multiplyScalar(9 / ws);
        l.p.addScaledVector(l.v, dt); q.set(l.w.x * dt / 2, l.w.y * dt / 2, l.w.z * dt / 2, 1).normalize(); l.q.premultiply(q).normalize();
        // It goes round the logo, not through it.
        t.copy(l.p).sub(this.home); const r = t.length(), keep = this.size * 0.52; if (r < keep) { l.p.addScaledVector(t, (keep - r) / r); l.v.addScaledVector(t.normalize(), Math.max(0, -l.v.dot(t)) * 1.2); }
        t.copy(l.p).sub(eye); const near = t.length(); if (near < 3) l.p.addScaledVector(t, (3 - near) / near); // never in the viewer's face
        if (l.p.y < 0.03) { l.wet = 0.001; l.v.y = 0; l.v.multiplyScalar(0.4); this._ring(l.p.x, l.p.z, 0.32, 0.05); }
        if (Math.hypot(l.p.x - this.home.x, l.p.z - this.home.z) > 15 || l.p.y > 12) this._drop(l);
      }
      m.compose(l.p, l.q, s.setScalar(l.size)); this.leafMesh.setMatrixAt(i, m);
    });
    this.leafMesh.instanceMatrix.needsUpdate = true;
    if (gust) { gust.t *= Math.exp(-dt * 7); if (gust.t < 0.02) this.gust = null; }
  }

  _ripple() {
    const u = this.mWaves.uniforms, batch = this.drops.splice(0, 6);
    u.uDrop.value.forEach((v, i) => (batch[i] ? v.set(...batch[i]) : v.set(0, 0, 1, 0)));
    u.uPrev.value = this.waves[0].texture; this.run(this.mWaves, this.waves[1]); this.waves.reverse();
  }

  draw(time, dt) {
    if (!this.home) return;
    const r = this.renderer, S = this.shared, c = this.cam, P = this.pointer;
    // The viewer leans with the pointer. Near things move a lot, the mountains hardly at all.
    const k = 1 - Math.exp(-dt * 3.2); this.look.x += (P.x - this.look.x) * k; this.look.y += (P.y - this.look.y) * k;
    const lx = this.look.x + Math.sin(time * 0.19) * 0.16, ly = this.look.y + Math.sin(time * 0.15) * 0.14;
    const T = this.turn, H = this.home; if (!this.held) { T.yaw += T.vy * dt; this._pitch(T.vp * dt); } T.vy *= Math.exp(-dt * 1.3); T.vp *= Math.exp(-dt * 2.2);
    const up = Math.max(0, T.pitch), ox = lx * 1.9 - H.x, oz = (1 - Math.abs(lx) * 0.3 - H.z) * Math.cos(up), cy = Math.cos(T.yaw), sy = Math.sin(T.yaw);
    c.position.set(H.x + ox * cy + oz * sy, 1.75 + ly * 0.75 + Math.sin(up) * 9.5, H.z - ox * sy + oz * cy); c.rotation.set(-ly * 0.012 - T.pitch, T.yaw + lx * 0.115, -lx * 0.012); c.updateMatrixWorld();
    const fx = -Math.sin(c.rotation.y), fz = -Math.cos(c.rotation.y), wide = Math.min(-0.2, Math.cos(Math.min(Math.PI, Math.atan(Math.tan((c.fov * Math.PI) / 360) * this.aspect) + 0.40 + 0.55)));
    for (const o of this.sectors) o.mesh.visible = o.x * fx + o.z * fz > wide;
    this.surge *= Math.exp(-dt * 0.9); this.push *= Math.exp(-dt * 0.55);
    // Nothing pulls the logo back: it turns until the air slows it down.
    const m = this.mark; if (!this.held) this._roll(this.whirl, dt); this.whirl.multiplyScalar(Math.exp(-dt * 0.55));
    m.position.copy(H); m.position.y += Math.sin(time * 0.8) * 0.09; m.quaternion.setFromEuler(new THREE.Euler(Math.sin(time * 0.6) * 0.04, Math.sin(time * 0.45) * 0.07, Math.sin(time * 0.5) * 0.025)).multiply(this.pose); m.scale.setScalar(this.size);
    if (dt > 0) this._fly(Math.min(dt, 0.04), time);
    if (Math.random() < dt * 0.5) this._ring(this.home.x + (Math.random() - 0.5) * 2, this.home.z + (Math.random() - 0.5) * 2, 0.4, 0.012);
    this.step = Math.min(3, (this.step ?? 1) + dt * 60); while (this.step >= 1) { this._ripple(); this.step -= 1; }

    const { refl, main, back, view } = this.targets, K = this.mSky.uniforms, F = this.mField.uniforms, E = this.mView.uniforms;
    for (const u of [K, F, E]) u.uTime.value = time; for (const u of [K, E]) u.uSurge.value = this.surge;
    F.uPush.value = this.push; if (this.aim) F.uPtr.value.lerp(this.aim, 1 - Math.exp(-dt * 4)).normalize();
    // The light changes slowly: its plan every other frame, the map for lighting in between.
    this.odd = !this.odd;
    if (this.fresh || this.odd) this.run(this.mField, this.field);
    if (this.fresh || !this.odd) { K.uFresh.value = this.fresh ? 1 : 0.2; this.run(this.mSky, this.sky); this.fresh = false; }
    E.uUnproject.value.copy(c.matrixWorld).multiply(c.projectionMatrixInverse); E.uEye.value.copy(c.position); r.setClearColor(0, 0); r.setRenderTarget(view); r.clear(); this.run(this.mView, view);
    const B = this.backdrop.material.uniforms; B.uView.value = view.texture; B.uPx.value.set(1 / view.width, 1 / view.height);
    S.uTime.value = time; S.uSurge.value = this.surge; S.uEye.value.copy(c.position); S.uLamp.value.copy(m.position);

    this.backdrop.visible = this.lake.visible = false; this.world.scale.y = -1; S.uMirror.value = 1;
    r.setClearColor(0, 0); r.setRenderTarget(refl); r.clear(); r.render(this.scene, c);
    this.backdrop.visible = this.lake.visible = true; this.world.scale.y = 1; S.uMirror.value = 0;
    const L = this.lake.material.uniforms; L.uWave.value = this.waves[0].texture; L.uRefl.value = refl.texture; L.uRes.value.set(this.W, this.H);
    // Everything but the logo first, then the logo with that behind it.
    this.mark.visible = false; r.setRenderTarget(main); r.clear(); r.render(this.scene, c);
    this.mCopy.uniforms.t.value = main.texture; this.run(this.mCopy, back);
    const M = this.mark.material.uniforms; M.uBack.value = back.texture; M.uRes.value.set(this.W, this.H); c.matrixWorld.extractBasis(M.uRight.value, M.uUp.value, this.tmp ??= new THREE.Vector3());
    const only = this.world.children.concat(this.backdrop, this.lake).filter((o) => o !== this.mark && o.visible); only.forEach((o) => (o.visible = false)); this.mark.visible = true;
    r.setRenderTarget(main); r.render(this.scene, c); only.forEach((o) => (o.visible = true));
    this.finish(time);
  }
}
