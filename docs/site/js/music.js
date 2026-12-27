// The music player as things to touch: a shelf of sleeves to flick through, the record of the one
// in front, and the sound itself standing around them as bars of light.
import * as THREE from "../vendor/three.min.js";
import { Stage, clamp, lerp, uniforms, photoLayers } from "./kit.js";
import { tileGeometry, tileMaterial } from "./wall.js";
import Tune from "./tune.js";

const S = 1.62, FLOOR = -1.02, BARS = 96, ALBUMS = [13, 0, 3, 1, 4, 9, 6, 5, 8];

const DISC_F = `precision highp float; varying vec3 vW, vN; varying vec2 vP; uniform sampler2DArray uPhotos; uniform vec3 uEye, uAxisX, uAxisY; uniform float uId, uAngle, uTime, uDim, uFloor, uBeat;
void main(){
  float r = length(vP); if (r < .028) discard;
  vec3 N = normalize(vN), V = normalize(uEye - vW); if (dot(N, V) < 0.) N = -N; float ca = cos(uAngle), sa = sin(uAngle); vec2 q = mat2(ca, -sa, sa, ca) * vP;
  // Grooves catch the light in two fans that stay where the lamps are while the record turns.
  vec2 t2 = vec2(-vP.y, vP.x) / r; vec3 T = normalize(uAxisX * t2.x + uAxisY * t2.y), c = vec3(.006, .008, .009);
  float band = smoothstep(.0, .06, abs(fract(r * 5.2) - .5) - .02), groove = .6 + .4 * sin(r * 700.) * smoothstep(1.6, .5, fwidth(r * 700.));
  for (int i = 0; i < 3; i++) { vec3 L = normalize(i == 0 ? vec3(-.5, .9, .7) : i == 1 ? vec3(.8, -.3, .8) : vec3(.1, .5, -.3)), H = normalize(L + V); float th = dot(T, H), sp = pow(max(1. - th * th, 0.), 90.); c += (i == 1 ? vec3(.10, .55, .34) : i == 0 ? vec3(.62, .78, .72) : vec3(.10, .30, .42)) * sp * (.16 + .30 * band) * groove; }
  c += .05 * vec3(.5, 1., .8) * smoothstep(.70, .715, r);
  // A mark near the edge shows that it turns.
  c += vec3(.12, .9, .4) * smoothstep(.012, .006, abs(r - .66)) * smoothstep(.35, 1., cos(atan(q.y, q.x) * 1.)) * (.25 + uBeat);
  vec3 im = pow(texture(uPhotos, vec3(.5 + q.x / .56 * .5625, .5 - q.y / .56, uId)).rgb, vec3(2.2)); float lab = smoothstep(.262, .256, r); c = mix(c, im * .75, lab); c += vec3(.3, .6, .45) * (smoothstep(.006, .002, abs(r - .262)) + smoothstep(.006, .002, abs(r - .034))) * .4;
  gl_FragColor = vec4(c * uDim * (uFloor > -90. ? smoothstep(-1.1, .1, vW.y - uFloor) : 1.), 1.);
}`;
const BAR_F = `precision highp float; varying vec3 vW, vN; varying vec2 vP; varying float vH, vI; uniform vec3 uEye; uniform float uDim, uFloor, uBeat;
void main(){ vec3 N = normalize(vN), V = normalize(uEye - vW); float up = clamp(vP.y, 0., 1.), F = pow(1. - clamp(dot(N, V), 0., 1.), 3.);
  vec3 a = mix(vec3(.03, .55, .26), vec3(.05, .42, .75), vI), c = a * (.10 + 1.5 * vH * pow(up, 1.6) + F * .5) + vec3(.6, 1., .8) * smoothstep(.93, 1., up) * (.15 + vH);
  float side = smoothstep(4.6, 3.4, abs(vW.x)); gl_FragColor = vec4(c * uDim * side * (uFloor > -90. ? smoothstep(-1.1, .1, vW.y - uFloor) : 1.), side); }`;

export default class Music extends Stage {
  constructor(canvas, { lite, base = "" }) {
    super(canvas, { lite, see: true, bloom: 0.42 }); this.base = base; this.tune = new Tune(); this.look = { x: 0, y: 0 };
    this.at = this.to = 4; this.rate = 0; this.angle = 0; this.spin = 0; this.out = 1; this.level = new Float32Array(BARS);
    this.scene = new THREE.Scene(); this.all = new THREE.Group(); this.scene.add(this.all); this.cam = new THREE.PerspectiveCamera(30, 1, 0.1, 60);
    const n = ALBUMS.length, g = tileGeometry(S, S, 0.07, 0.03, 4, 3); this.tiles = new THREE.InstancedBufferAttribute(new Float32Array(n * 4), 4); g.setAttribute("aTile", this.tiles); g.setAttribute("aEdge", new THREE.InstancedBufferAttribute(new Float32Array(n * 4), 4));
    this.mSleeve = tileMaterial(S, S, false); this.sleeves = new THREE.InstancedMesh(g, this.mSleeve, n); this.sleeves.frustumCulled = false; this.all.add(this.sleeves);
    const vert = `varying vec3 vW, vN; varying vec2 vP; void main(){ vec4 w = modelMatrix * vec4(position, 1.); vW = w.xyz; vN = mat3(modelMatrix) * normal; vP = position.xy; gl_Position = projectionMatrix * viewMatrix * w; }`;
    const share = (this.share = uniforms({ uEye: new THREE.Vector3(), uTime: 0, uDim: 1, uFloor: -99, uBeat: 0 }));
    const disc = new THREE.CylinderGeometry(0.74, 0.74, 0.022, 120, 1); disc.rotateX(Math.PI / 2);
    this.mDisc = new THREE.ShaderMaterial({ vertexShader: vert, fragmentShader: DISC_F, side: THREE.DoubleSide, uniforms: { ...share, ...uniforms({ uPhotos: null, uId: 0, uAngle: 0, uAxisX: new THREE.Vector3(), uAxisY: new THREE.Vector3() }) } });
    this.disc = new THREE.Mesh(disc, this.mDisc); this.all.add(this.disc);
    const b = tileGeometry(0.075, 1, 0.075, 0.03, 3, 2); b.translate(0, 0.5, 0); this.hs = new THREE.InstancedBufferAttribute(new Float32Array(BARS * 2), 2); b.setAttribute("aBar", this.hs);
    this.mBars = new THREE.ShaderMaterial({ side: THREE.DoubleSide, transparent: true, premultipliedAlpha: true, uniforms: share, fragmentShader: BAR_F, vertexShader: `attribute vec2 aBar; varying vec3 vW, vN; varying vec2 vP; varying float vH, vI; void main(){ mat4 m = modelMatrix * instanceMatrix; vec4 w = m * vec4(position, 1.); vW = w.xyz; vN = normalize(mat3(m) * (normal / vec3(1., max(aBar.x, .05), 1.))); vP = position.xy; vH = aBar.x; vI = aBar.y; gl_Position = projectionMatrix * viewMatrix * w; }` });
    this.bars = new THREE.InstancedMesh(b, this.mBars, BARS); this.bars.frustumCulled = false; this.all.add(this.bars);
  }
  async load() { this.mDisc.uniforms.uPhotos.value = this.mSleeve.uniforms.uPhotos.value = await photoLayers(this.base, this.lite); }
  resize() { if (!super.resize()) return; this.cam.aspect = this.aspect; this.cam.updateProjectionMatrix(); this.far = this.aspect < 1.1 ? 8 : 6.6; this.hh = Math.tan((this.cam.fov * Math.PI) / 360) * this.far; }

  // ---- control: the buttons, the sleeves and the record all come here
  act(what) { if (what === "play") this.play(!this.tune.on); else this.pick(this.to + (what === "next" ? 1 : -1)); }
  play(on) { this.tune.play(on, ((this.to % 9) + 9) % 9); this.canvas.dispatchEvent(new CustomEvent("playing", { detail: this.tune.on })); }
  pick(i) { this.to = clamp(i, 0, ALBUMS.length - 1); this.rate = 0; if (this.tune.on) this.tune.play(true, this.to); }
  hide() { if (this.tune.on) this.play(false); }

  _hit(x, y) { // what is under the pointer: the record, or a sleeve by its number
    const o = this.cam.position, d = new THREE.Vector3(x, y, 0.5).unproject(this.cam).sub(o), inv = new THREE.Matrix4(), a = new THREE.Vector3(), b = new THREE.Vector3(); let hit = null, near = 1e9;
    const test = (m, inside, what) => { inv.copy(m).invert(); a.copy(o).applyMatrix4(inv); b.copy(o).add(d).applyMatrix4(inv).sub(a); const k = -a.z / b.z; if (k > 0 && k < near && inside(a.x + b.x * k, a.y + b.y * k)) { near = k; hit = what; } };
    const m = new THREE.Matrix4(); for (let i = 0; i < ALBUMS.length; i++) { this.sleeves.getMatrixAt(i, m); test(m, (x, y) => Math.max(Math.abs(x), Math.abs(y)) < S / 2, i); }
    test(this.disc.matrixWorld, (x, y) => Math.hypot(x, y) < 0.74, "disc"); return hit;
  }
  hover(x, y, dx) { this.hand = { x: x * this.hh * this.aspect, e: Math.min(1, (this.hand?.e ?? 0) + Math.abs(dx) * 3) }; }
  leave() {}
  overMark(x, y) { return this._hit(x, y) !== null; }
  grab(x, y) { this.held = this._hit(x, y) === "disc" ? "disc" : "shelf"; this.from = [x, y]; return true; }
  drag(dx, dy, dt) {
    const k = 1 / Math.max(dt, 0.008); if (this.held === "shelf") { const d = (-dx * this.hh * this.aspect) / 0.95; this.at = clamp(this.at + d, -0.4, ALBUMS.length - 0.6); this.rate = lerp(this.rate, d * k, 0.4); return; }
    // The record turns with the hand, about its own middle.
    const p = this.disc.getWorldPosition(new THREE.Vector3()).project(this.cam), a = Math.atan2(this.from[1] - p.y, (this.from[0] - p.x) * this.aspect); this.from[0] += dx; this.from[1] += dy;
    let d = Math.atan2(this.from[1] - p.y, (this.from[0] - p.x) * this.aspect) - a; d = Math.atan2(Math.sin(d), Math.cos(d)); this.angle += d; this.spin = lerp(this.spin, clamp(d * k, -30, 30), 0.5);
  }
  release(idle) { if (this.held === "shelf") this.pick(Math.round(this.at + (idle > 0.09 ? 0 : clamp(this.rate * 0.22, -3, 3)))); this.held = null; }
  press(x, y) { const h = this._hit(x, y); if (h === null) return; if (h === "disc" || h === this.to) this.play(!this.tune.on); else this.pick(h); }

  draw(time, dt) {
    if (!this.far || !this.mDisc.uniforms.uPhotos.value) return;
    const c = this.cam, P = this.pointer, k = 1 - Math.exp(-dt * 4); this.look.x += (P.x - this.look.x) * k; this.look.y += (P.y - this.look.y) * k;
    const lx = this.look.x + Math.sin(time * 0.22) * 0.12, ly = this.look.y + Math.sin(time * 0.17) * 0.1; c.position.set(lx * 1.7, 0.75 + ly * 0.55, this.far); c.lookAt(lx * 0.15, -0.05, 0); c.updateMatrixWorld();
    if (this.held !== "shelf") this.at += (this.to - this.at) * (1 - Math.exp(-dt * 7));
    const on = this.tune.on; if (this.held !== "disc") { this.spin += ((on ? 3.5 : 0) - this.spin) * (1 - Math.exp(-dt * (on ? 2 : 0.7))); this.angle -= this.spin * dt * (on ? 1 : -1) * 1; }
    const m = new THREE.Matrix4(), p = new THREE.Vector3(), q = new THREE.Quaternion(), s = new THREE.Vector3(1, 1, 1), Y = new THREE.Vector3(0, 1, 0), narrow = this.aspect < 1.1, still = 1 - clamp(Math.abs(this.at - Math.round(this.at)) * 3);
    this.out += (still - this.out) * (1 - Math.exp(-dt * 6)); const shift = narrow ? -0.28 : -0.42;
    ALBUMS.forEach((id, i) => {
      const d = i - this.at, a = clamp(d, -1, 1), far = d - a; p.set(shift + a * 1.72 + far * 0.62 + (a > 0 ? 0.62 * a * this.out : 0), FLOOR + S / 2 + 0.02, 0.55 * (1 - Math.abs(a)) - Math.abs(a) * 0.55 - Math.abs(far) * 0.12);
      q.setFromAxisAngle(Y, -a * 1.05 + (1 - Math.abs(a)) * (0.10 + this.look.x * 0.16)); m.compose(p, q, s); this.sleeves.setMatrixAt(i, m); this.tiles.setXYZW(i, id, 0.3 - 0.3 * Math.abs(a), 1, clamp(1.25 - Math.abs(d) * 0.22, 0.2));
      if (i === Math.round(clamp(this.at, 0, ALBUMS.length - 1))) { this.disc.position.set(p.x + 0.10 + 0.72 * this.out, p.y, p.z - 0.10); this.disc.quaternion.copy(q); this.mDisc.uniforms.uId.value = id; }
    });
    this.sleeves.instanceMatrix.needsUpdate = this.tiles.needsUpdate = true; this.disc.updateMatrixWorld(); this.disc.matrixWorld.extractBasis(this.mDisc.uniforms.uAxisX.value, this.mDisc.uniforms.uAxisY.value, p); this.mDisc.uniforms.uAngle.value = this.angle;

    // The bars: the sound when it plays, a slow swell when it does not, and the hand above them.
    const f = this.tune.levels(), R = narrow ? 2.9 : 4.6; if (this.hand) this.hand.e *= Math.exp(-dt * 1.2); let beat = 0;
    for (let i = 0; i < BARS; i++) {
      const u = i / (BARS - 1), w = Math.abs(u - 0.5) * 2, a = (u - 0.5) * 2.7, x = Math.sin(a) * R, z = 1.2 - Math.cos(a) * R * 0.75; let h = 0.10 + 0.16 * (1 + Math.sin(time * 1.1 + i * 0.35)) * (0.6 + 0.4 * Math.sin(time * 0.7 - i * 0.13));
      if (f) { const v = f[Math.floor(1 + w ** 1.6 * 70)] / 255; h += v * v * 3.0; beat = Math.max(beat, v); }
      if (this.hand) h += Math.exp(-((x - this.hand.x) ** 2) * 1.6) * this.hand.e * 0.9;
      this.level[i] += (h - this.level[i]) * (1 - Math.exp(-dt * (h > this.level[i] ? 22 : 6))); h = this.level[i]; q.setFromAxisAngle(Y, -a); m.compose(p.set(x, FLOOR, z), q, s.set(1, h, 1)); this.bars.setMatrixAt(i, m); this.hs.setXY(i, h, w);
    }
    this.bars.instanceMatrix.needsUpdate = this.hs.needsUpdate = true;

    const A = this.share, B = this.mSleeve.uniforms, r = this.renderer; A.uEye.value.copy(c.position); B.uEye.value.copy(c.position); A.uTime.value = B.uTime.value = time; A.uBeat.value = beat; B.uLight.value.set(this.look.x * 1.6, 0.3 + this.look.y, 2.6);
    // First upside down, as the floor shows it; then as it is.
    r.setClearColor(0, 0); r.setRenderTarget(this.targets.main); r.clear(); this.all.scale.y = -1; this.all.position.y = 2 * FLOOR; A.uDim.value = B.uDim.value = 0.30; A.uFloor.value = B.uFloor.value = FLOOR; r.render(this.scene, c);
    r.clearDepth(); this.all.scale.y = 1; this.all.position.y = 0; A.uDim.value = B.uDim.value = 1; A.uFloor.value = B.uFloor.value = -99; r.render(this.scene, c); this.finish(time);
  }
}
