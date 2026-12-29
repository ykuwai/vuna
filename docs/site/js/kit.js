// What every 3D scene needs: a renderer, noise, the sky map's reader, glow and the finish.
import * as THREE from "../vendor/three.min.js";
import { QUAD, BRIGHT, BLUR, FINISH } from "./glsl.js";

export const PAGE = [0x07 / 255, 0x0d / 255, 0x10 / 255]; // the page's own colour, see --bg in site.css
export const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
export const lerp = (a, b, t) => a + (b - a) * t;
export const random = (seed) => () => (seed = (seed * 16807) % 2147483647) / 2147483647;
export const uniforms = (o) => Object.fromEntries(Object.entries(o).map(([k, value]) => [k, { value }]));

let noise;
export function noiseTexture() {
  if (noise) return noise;
  const d = new Uint8Array(256 * 256 * 4), r = random(11);
  for (let i = 0; i < d.length; i++) d[i] = r() * 256;
  noise = new THREE.DataTexture(d, 256, 256); noise.wrapS = noise.wrapT = THREE.RepeatWrapping;
  noise.minFilter = noise.magFilter = THREE.LinearFilter; noise.needsUpdate = true;
  return noise;
}

// The demo pictures, one layer each, shared by the scenes that show them.
let photos;
export async function photoLayers(base, lite) {
  photos ??= (async () => {
    const w = lite ? 800 : 1600, h = (w * 9) / 16, n = 16, data = new Uint8Array(w * h * 4 * n), c = document.createElement("canvas"); c.width = w; c.height = h;
    const g = c.getContext("2d", { willReadFrequently: true });
    const all = Array.from({ length: n }, (_, i) => { const im = new Image(); im.src = `${base}img/photos/${i}.webp`; return im.decode().then(() => im); });
    for (let i = 0; i < n; i++) { g.drawImage(await all[i], 0, 0, w, h); data.set(g.getImageData(0, 0, w, h).data, i * w * h * 4); await new Promise((r) => setTimeout(r)); }
    return { data, w, h, n };
  })();
  const { data, w, h, n } = await photos, t = new THREE.DataArrayTexture(data, w, h, n);
  t.minFilter = THREE.LinearMipmapLinearFilter; t.magFilter = THREE.LinearFilter; t.generateMipmaps = true; t.anisotropy = 8; t.needsUpdate = true;
  return t;
}

export class Stage {
  constructor(canvas, { lite, see = false, bloom = 0.5 }) {
    this.canvas = canvas; this.lite = lite; this.quality = 1; this.pointer = { x: 0, y: 0, vx: 0, vy: 0, in: 0 };
    const r = this.renderer = new THREE.WebGLRenderer({ canvas, antialias: false, alpha: see, premultipliedAlpha: true, powerPreference: "high-performance" });
    r.autoClear = false; r.toneMapping = THREE.NoToneMapping; r.setPixelRatio(1);
    this.flat = new THREE.Scene(); this.eye = new THREE.Camera();
    this.quad = new THREE.Mesh(new THREE.PlaneGeometry(2, 2)); this.quad.frustumCulled = false; this.flat.add(this.quad);
    this.mBright = this.pass(BRIGHT, { t: null, uPx: new THREE.Vector2() });
    this.mBlur = this.pass(BLUR, { t: null, uDir: new THREE.Vector2() });
    this.mFinish = this.pass(FINISH, { t: null, tB1: null, tB2: null, uTime: 0, uBloom: bloom, uAlpha: see ? 1 : 0, uRes: new THREE.Vector2(), uPage: new THREE.Vector3(...PAGE) });
    this.targets = {};
  }
  pass(fragmentShader, u) { return new THREE.ShaderMaterial({ vertexShader: QUAD, fragmentShader, uniforms: uniforms({ uNoise: noiseTexture(), ...u }), depthTest: false, depthWrite: false }); }
  run(material, target) { this.quad.material = material; this.renderer.setRenderTarget(target); this.renderer.render(this.flat, this.eye); }
  target(name, w, h, o = {}) {
    this.targets[name]?.dispose();
    return (this.targets[name] = new THREE.WebGLRenderTarget(Math.max(1, w | 0), Math.max(1, h | 0), { type: THREE.HalfFloatType, depthBuffer: false, ...o }));
  }
  resize() {
    const w = this.canvas.clientWidth, h = this.canvas.clientHeight; if (!w || !h) return false;
    const k = Math.min(devicePixelRatio || 1, this.lite ? 3 : 2) * this.quality; // as fine as the screen itself
    this.w = w; this.h = h; this.aspect = w / h; this.W = Math.max(2, Math.round(w * k)); this.H = Math.max(2, Math.round(h * k));
    this.renderer.setSize(this.W, this.H, false);
    this.target("main", this.W, this.H, { depthBuffer: true, samples: this.lite && k > 2 ? 2 : 4 });
    for (const [n, d] of [["b1", 4], ["b1b", 4], ["b2", 14], ["b2b", 14]]) this.target(n, this.W / d, this.H / d);
    return true;
  }
  // Out of sight: gives its picture memory back. It is made again with the next picture.
  rest() { for (const t of Object.values(this.targets)) t.dispose(); this.fresh = true; }
  blur(src, tmp) {
    const u = this.mBlur.uniforms;
    u.t.value = src.texture; u.uDir.value.set(1 / src.width, 0); this.run(this.mBlur, tmp);
    u.t.value = tmp.texture; u.uDir.value.set(0, 1 / src.height); this.run(this.mBlur, src);
  }
  // Glow, tone and grain, from the main target to the canvas.
  finish(time) {
    const { main, b1, b1b, b2, b2b } = this.targets, f = this.mFinish.uniforms;
    this.mBright.uniforms.t.value = main.texture; this.mBright.uniforms.uPx.value.set(1 / this.W, 1 / this.H); this.run(this.mBright, b1); this.blur(b1, b1b);
    this.mBlur.uniforms.t.value = b1.texture; this.mBlur.uniforms.uDir.value.set(0, 0); this.run(this.mBlur, b2); this.blur(b2, b2b);
    f.t.value = main.texture; f.tB1.value = b1.texture; f.tB2.value = b2.texture; f.uTime.value = time; f.uRes.value.set(this.W, this.H);
    this.renderer.setRenderTarget(null); this.renderer.clear(); this.run(this.mFinish, null);
  }
}
