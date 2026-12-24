// One living landscape: a picture with depth, water that ripples, leaves in the wind and,
// where asked for, the logo as a leaf over the lake. Time and the pointer move it, never the scroll.
import * as THREE from "../vendor/three.min.js";
import { COMPOSITE, BRIGHT, BLUR, FINAL, VERT, LEAF_VERT, LEAF_FRAG } from "./shaders.js";

const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));

// horizon: its height in the picture, from the bottom. x: the part a narrow screen shows.
const PLATES = {
  alpine: { horizon: 0.47, x: 0.53, night: 0 },
  aurora: { horizon: 0.45, x: 0.5, night: 1 },
};

const LEAF = "M744.5 512C744.5 542.1 704.4 572.4 651.5 606.6C619.4 627.3 547.4 670.9 486.3 702.4C430.1 731.4 383.4 750.5 357.2 735.3C331.3 720.3 325.3 670.7 322.6 608.1C320.4 554.4 320.4 469.9 322.6 416.3C325.4 350.6 331.3 303.3 357.6 288.5C383.8 273.7 430 292.6 486 321.4C533.5 345.9 603 386.2 651.2 417.2C704.2 451.5 744.5 481.8 744.5 512Z";

// The logo as a smooth pebble: rings from the middle to the outline, front and back.
function leafGeometry() {
  const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
  path.setAttribute("d", LEAF);
  const total = path.getTotalLength(), N = 180, R = 26, cx = 480, cy = 512, k = 1 / 440;
  const rim = Array.from({ length: N }, (_, i) => { const p = path.getPointAtLength((i / N) * total); return [p.x, p.y]; });
  const pos = [], uv = [], idx = [];
  const put = (x, y, z) => { pos.push((x - 532) * k, (512 - y) * k, z); uv.push((x - 300) / 464, 1 - (y - 280) / 464); };
  const height = (r) => 0.135 * Math.pow(1 - Math.pow(r, 2.6), 0.6);
  for (const side of [1, -1]) {
    const base = pos.length / 3;
    put(cx, cy, side * height(0));
    for (let j = 1; j <= R; j++) {
      const r = Math.sin((j / R) * Math.PI / 2);
      for (const [x, y] of rim) put(cx + (x - cx) * r, cy + (y - cy) * r, side * height(Math.min(r, 1)));
    }
    const at = (j, i) => base + 1 + (j - 1) * N + (i % N);
    const tri = (a, b, c) => (side > 0 ? idx.push(a, c, b) : idx.push(a, b, c));
    for (let i = 0; i < N; i++) tri(base, at(1, i), at(1, i + 1));
    for (let j = 1; j < R; j++) for (let i = 0; i < N; i++) {
      tri(at(j, i), at(j + 1, i), at(j + 1, i + 1));
      tri(at(j, i), at(j + 1, i + 1), at(j, i + 1));
    }
  }
  const g = new THREE.BufferGeometry();
  g.setAttribute("position", new THREE.Float32BufferAttribute(pos, 3));
  g.setAttribute("uv", new THREE.Float32BufferAttribute(uv, 2));
  g.setIndex(idx);
  g.computeVertexNormals();
  return g;
}

function canvasTexture(w, h, draw, srgb = true) {
  const c = document.createElement("canvas");
  c.width = w; c.height = h;
  draw(c.getContext("2d"));
  const t = new THREE.CanvasTexture(c);
  t.anisotropy = 8;
  if (srgb) t.colorSpace = THREE.SRGBColorSpace;
  return t;
}

function leafTextures() {
  const S = 1024, k = S / 464;
  const world = (g) => { g.scale(k, k); g.translate(-300, -280); };
  const divide = (g) => { g.moveTo(290, 556); g.lineTo(321.2, 550.2); g.bezierCurveTo(480.5, 521.4, 611.5, 509.9, 744.5, 512); g.lineTo(780, 512); };
  const map = canvasTexture(S, S, (g) => {
    world(g);
    let q = g.createLinearGradient(363, 283, 618, 650);
    q.addColorStop(0, "#88f0ad"); q.addColorStop(1, "#46bf71");
    g.fillStyle = q; g.fillRect(290, 270, 500, 500);
    q = g.createLinearGradient(420, 540, 500, 730);
    q.addColorStop(0, "#1fc170"); q.addColorStop(1, "#008140");
    g.fillStyle = q; g.beginPath(); divide(g); g.lineTo(780, 780); g.lineTo(290, 780); g.fill();
    g.strokeStyle = "rgba(232,255,240,.8)"; g.lineWidth = 2.6; g.beginPath(); divide(g); g.stroke();
  });
  const bump = canvasTexture(S, S, (g) => {
    g.fillStyle = "#808080"; g.fillRect(0, 0, S, S); world(g);
    g.filter = "blur(3px)"; g.strokeStyle = "#5a5a5a"; g.lineWidth = 7; g.beginPath(); divide(g); g.stroke();
    g.strokeStyle = "rgba(100,100,100,.55)"; g.lineWidth = 3;
    for (let i = 0; i < 7; i++) {
      const x = 345 + i * 52, y = 546 - i * 5;
      g.beginPath(); g.moveTo(x, y); g.quadraticCurveTo(x + 40, y - 60, x + 95, y - 150); g.stroke();
      g.beginPath(); g.moveTo(x, y); g.quadraticCurveTo(x + 45, y + 45, x + 100, y + 120); g.stroke();
    }
  }, false);
  return { map, bump };
}

export class Scene {
  // name: the plate. leaf: show the logo. leaves: 0 to 1. fade: share of the height that fades into the page.
  constructor(canvas, { name, leaf = false, leaves = 0.4, fade = 0, lite = false }) {
    this.canvas = canvas; this.name = name; this.plate = PLATES[name]; this.lite = lite; this.fade = fade;
    const r = this.renderer = new THREE.WebGLRenderer({ canvas, antialias: false, alpha: true, premultipliedAlpha: true });
    r.autoClear = false; r.toneMapping = THREE.NoToneMapping;
    this.quality = 1; this.mouse = { x: 0, y: 0 };
    this.rings = Array.from({ length: 5 }, () => new THREE.Vector4(0, 0, -99, 0));

    this.quadScene = new THREE.Scene(); this.quadCam = new THREE.Camera();
    this.quad = new THREE.Mesh(new THREE.PlaneGeometry(2, 2)); this.quad.frustumCulled = false; this.quadScene.add(this.quad);
    const pass = (fragmentShader, uniforms) => new THREE.ShaderMaterial({ vertexShader: VERT, fragmentShader, depthTest: false, depthWrite: false,
      uniforms: Object.fromEntries(Object.entries(uniforms).map(([k, value]) => [k, { value }])) });
    this.mComp = pass(COMPOSITE, { tA: null, dA: null, pA: new THREE.Vector4(), cA: new THREE.Vector4(), uTime: 0, uShift: new THREE.Vector2(), t3D: null, tRefl: null, uRefl: 0, uRings: this.rings });
    this.mBright = pass(BRIGHT, { t: null, uPx: new THREE.Vector2() });
    this.mBlur = pass(BLUR, { t: null, uDir: new THREE.Vector2() });
    this.mFinal = pass(FINAL, { t: null, tB1: null, tB2: null, uTime: 0, uRes: new THREE.Vector2(), uBloom: 0, uFade: fade });

    const night = this.plate.night > 0;
    this.scene = new THREE.Scene(); this.scene.environmentIntensity = night ? 2.2 : 1;
    this.cam = new THREE.PerspectiveCamera(32, 1, 0.1, 100);
    const sun = new THREE.DirectionalLight(night ? 0xa8ffd0 : 0xfff0d8, night ? 0.9 : 1.5); sun.position.set(-4, 5, 4);
    this.scene.add(sun, new THREE.HemisphereLight(0xbfd8ff, 0x3a4a3c, night ? 0.7 : 0.9));
    this.world = new THREE.Group(); this.scene.add(this.world);
    if (leaf) this._leaf();
    this._leaves(leaves, night ? 0.5 : 1);
  }

  _leaf() {
    const { map, bump } = leafTextures();
    this.leaf = new THREE.Mesh(leafGeometry(), new THREE.MeshPhysicalMaterial({ map, bumpMap: bump, bumpScale: 3, roughness: 0.3, clearcoat: 1, clearcoatRoughness: 0.02, envMapIntensity: 1.9 }));
    // Light that comes through the leaf: brighter towards the outline, like a leaf held to the sun.
    this.leaf.material.onBeforeCompile = (m) => { m.fragmentShader = m.fragmentShader.replace("#include <opaque_fragment>", `
      float rim = pow(1. - abs(dot(normalize(vViewPosition), normal)), 2.2);
      outgoingLight += diffuseColor.rgb * vec3(.75, 1.25, .7) * rim * 1.1 + diffuseColor.rgb * .10;
      #include <opaque_fragment>`); };
    this.world.add(this.leaf);
  }

  _leaves(amount, light) {
    const n = this.lite ? 30 : 60, g = new THREE.InstancedBufferGeometry().copy(new THREE.PlaneGeometry(1, 1));
    const seed = new Float32Array(n * 4); let s = 7;
    for (let i = 0; i < n * 4; i++) seed[i] = (s = (s * 16807) % 2147483647) / 2147483647;
    g.setAttribute("seed", new THREE.InstancedBufferAttribute(seed, 4)); g.instanceCount = n;
    this.leavesMat = new THREE.ShaderMaterial({ vertexShader: LEAF_VERT, fragmentShader: LEAF_FRAG, transparent: true, depthWrite: false, side: THREE.DoubleSide, premultipliedAlpha: true,
      uniforms: { uTime: { value: 0 }, uFly: { value: 0 }, uAmount: { value: amount }, uAutumn: { value: 0 }, uLight: { value: light }, uAspect: { value: 1 } } });
    this.leaves = new THREE.Mesh(g, this.leavesMat); this.leaves.frustumCulled = false;
    this.scene.add(this.leaves);
  }

  async load(base, size) {
    const L = new THREE.TextureLoader();
    const get = async (url) => { const t = await L.loadAsync(url); t.generateMipmaps = false; t.minFilter = THREE.LinearFilter; return t; };
    [this.tex, this.depth] = await Promise.all([get(`${base}${this.name}-${size}.webp`), get(`${base}${this.name}-depth.png`)]);
    if (!this.leaf) return;
    // The leaf mirrors the landscape it floats in.
    const eq = this.tex.clone(); eq.mapping = THREE.EquirectangularReflectionMapping; eq.colorSpace = THREE.SRGBColorSpace; eq.needsUpdate = true;
    this.scene.environment = new THREE.PMREMGenerator(this.renderer).fromEquirectangular(eq).texture; eq.dispose();
  }

  resize() {
    const w = this.canvas.clientWidth, h = this.canvas.clientHeight; if (!w || !h) return;
    const dpr = Math.min(devicePixelRatio || 1, this.lite ? 1.5 : 1.75) * this.quality;
    this.aspect = w / h; this.h = h;
    const W = this.W = Math.max(2, Math.round(w * dpr)), H = this.H = Math.max(2, Math.round(h * dpr));
    this.renderer.setPixelRatio(1); this.renderer.setSize(W, H, false);
    for (const k of ["rt3", "rtR", "rtC", "b1", "b1b", "b2", "b2b"]) this[k]?.dispose();
    const rt = (w, h, o = {}) => new THREE.WebGLRenderTarget(Math.max(1, w | 0), Math.max(1, h | 0), { type: THREE.HalfFloatType, depthBuffer: false, ...o });
    this.rt3 = rt(W, H, { depthBuffer: true, samples: this.lite ? 2 : 4 });
    this.rtR = rt(W / 2, H / 2, { depthBuffer: true });
    this.rtC = rt(W, H);
    this.b1 = rt(W / 4, H / 4); this.b1b = rt(W / 4, H / 4); this.b2 = rt(W / 12, H / 12); this.b2b = rt(W / 12, H / 12);
    // The plate fills the canvas like `object-fit: cover`, with a little to spare for the parallax.
    const a = this.aspect / (16 / 9), k = 0.93, sx = a >= 1 ? k : a * k, sy = a >= 1 ? k / a : k;
    this.view = new THREE.Vector4(sx, sy, clamp(this.plate.x, sx / 2 + 0.03, 1 - sx / 2 - 0.03), 0.5);
  }

  _run(mat, target) { this.quad.material = mat; this.renderer.setRenderTarget(target); this.renderer.render(this.quadScene, this.quadCam); }
  _blur(src, tmp) {
    const d = this.mBlur.uniforms;
    d.t.value = src.texture; d.uDir.value.set(1 / src.width, 0); this._run(this.mBlur, tmp);
    d.t.value = tmp.texture; d.uDir.value.set(0, 1 / src.height); this._run(this.mBlur, src);
  }

  // A ripple where the pointer touches the water. x, y: 0 to 1 in the canvas, y down.
  ripple(x, y, strength) {
    const c = this.view, u = (x - 0.5) * c.x + c.z, v = (0.5 - y) * c.y + c.w, below = this.plate.horizon - v;
    if (below < 0.03) return;
    const r = this.rings.pop(); r.set((u - 0.5) / below, 1 / below, this.time, strength); this.rings.unshift(r);
  }

  draw(time) {
    this.time = time;
    if (!this.tex || !this.view) return;
    const r = this.renderer, u = this.mComp.uniforms, P = this.plate, c = this.view;
    u.tA.value = this.tex; u.dA.value = this.depth; u.uTime.value = time;
    u.pA.value.set(P.horizon, 0.05, 0, P.night); u.cA.value.copy(c);
    // Without a mouse the camera still sways a little.
    const mx = this.mouse.x + Math.sin(time * 0.17) * 0.25, my = this.mouse.y + Math.sin(time * 0.13) * 0.2;
    u.uShift.value.set(mx * 0.024, my * 0.01);

    // The 3D camera shares the horizon of the picture.
    this.hN = ((P.horizon - c.w) / c.y) * 2;
    this.cam.aspect = this.aspect; this.cam.updateProjectionMatrix();
    this.cam.projectionMatrix.elements[9] = -this.hN; this.cam.projectionMatrixInverse.copy(this.cam.projectionMatrix).invert();
    this.leavesMat.uniforms.uTime.value = time; this.leavesMat.uniforms.uAspect.value = this.aspect;
    if (this.leaf) this._place(time, mx, my);

    r.setClearColor(0, 0);
    r.setRenderTarget(this.rt3); r.clear(); r.render(this.scene, this.cam);
    if (this.leaf) {
      this.leaves.visible = false; this.world.scale.y = -1; this.world.position.y = -2;
      r.setRenderTarget(this.rtR); r.clear(); r.render(this.scene, this.cam);
      this.world.scale.y = 1; this.world.position.y = 0; this.leaves.visible = true;
    }
    u.t3D.value = this.rt3.texture; u.tRefl.value = this.rtR.texture; u.uRefl.value = this.leaf ? 1 : 0;
    this._run(this.mComp, this.rtC);
    this.mBright.uniforms.t.value = this.rtC.texture; this.mBright.uniforms.uPx.value.set(1 / this.W, 1 / this.H); this._run(this.mBright, this.b1);
    this._blur(this.b1, this.b1b);
    this.mBlur.uniforms.t.value = this.b1.texture; this.mBlur.uniforms.uDir.value.set(0, 0); this._run(this.mBlur, this.b2); this._blur(this.b2, this.b2b);
    const f = this.mFinal.uniforms;
    f.t.value = this.rtC.texture; f.tB1.value = this.b1.texture; f.tB2.value = this.b2.texture; f.uTime.value = time; f.uRes.value.set(this.W, this.H); f.uBloom.value = P.night ? 0.8 : 0.3;
    r.setRenderTarget(null); r.clear(); this._run(this.mFinal, null);
  }

  _place(time, mx, my) {
    const m = this.leaf, Z = 12, hh = Math.tan((this.cam.fov * Math.PI) / 360) * Z, size = Math.min(0.36, 0.4 * this.aspect);
    m.position.set(0, (0.34 - this.hN) * hh + Math.sin(time * 0.8) * 0.07, -Z);
    m.scale.setScalar(size * 2 * hh);
    m.rotation.set(-0.06 + Math.sin(time * 0.6) * 0.05 - my * 0.16, -0.25 + Math.sin(time * 0.45) * 0.13 + mx * 0.35, Math.sin(time * 0.5 + 1) * 0.03);
  }
}
