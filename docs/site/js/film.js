// The film: seven landscape plates with depth, a little 3D in front of them, and the
// finishing pass. It draws one moment of the film; main.js decides which moment.
import * as THREE from "../vendor/three.min.js";
import { PLATE_GLSL, COMPOSITE, BRIGHT, BLUR, FINAL, VERT, LEAF_VERT, LEAF_FRAG, CARD_VERT, CARD_FRAG } from "./shaders.js";

const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
export const smooth = (a, b, x) => { const t = clamp((x - a) / (b - a)); return t * t * (3 - 2 * t); };
const lerp = (a, b, t) => a + (b - a) * t;

// horizon: height of the horizon in the picture, from the bottom. pan: the part of the
// picture a narrow screen looks at, at the start and at the end of the chapter.
export const PLATES = [
  { id: "alpine", horizon: 0.47, pan: [0.42, 0.62], sea: 0, night: 0, leak: [1.0, 0.72, 0.45] },
  { id: "clouds", horizon: 0.58, pan: [0.3, 0.8], sea: 1, night: 0, leak: [1.0, 0.85, 0.6] },
  { id: "autumn", horizon: 0.493, pan: [0.3, 0.6], sea: 0, night: 0, leak: [1.0, 0.75, 0.4] },
  { id: "fjord", horizon: 0.48, pan: [0.5, 0.56], sea: 0, night: 0, leak: [0.85, 0.95, 1.0] },
  { id: "cliffs", horizon: 0.5, pan: [0.5, 0.82], sea: 0, night: 0, leak: [1.0, 0.6, 0.25] },
  { id: "milky", horizon: 0.3245, pan: [0.6, 0.68], sea: 0, night: 0.35, leak: [0.3, 0.35, 0.7] },
  { id: "aurora", horizon: 0.45, pan: [0.4, 0.62], sea: 0, night: 1, leak: [0.3, 1.0, 0.6] },
];
// Which plate each chapter shows.
const CHAPTER_PLATE = [0, 1, 2, 3, 4, 5, 6, 6];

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
    q = g.createLinearGradient(389, 672, 607, 970);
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

// A small sloop. The number on the sail is what the edit chapter hides.
function boat() {
  const group = new THREE.Group();
  const L = 1.5, B = 0.24, D = 0.2, U = 40, V = 16, pos = [], idx = [];
  for (let i = 0; i <= U; i++) for (let j = 0; j <= V; j++) {
    const u = i / U, v = (j / V) * 2 - 1;
    const w = B * Math.pow(Math.sin(Math.PI * Math.pow(0.16 + 0.84 * u, 1.15)), 0.75);
    const sheer = 0.07 * Math.pow(Math.abs(u - 0.42) * 1.8, 2);
    pos.push((0.5 - u) * L, 0.09 + sheer - (D + sheer) * (1 - Math.pow(Math.abs(v), 2.6)) * Math.pow(Math.max(0.0001, w / B), 0.5), v * w);
    if (i < U && j < V) { const a = i * (V + 1) + j, b = a + V + 1; idx.push(a, a + 1, b, b, a + 1, b + 1); }
  }
  const hull = new THREE.BufferGeometry();
  hull.setAttribute("position", new THREE.Float32BufferAttribute(pos, 3)); hull.setIndex(idx); hull.computeVertexNormals();
  group.add(new THREE.Mesh(hull, new THREE.MeshStandardMaterial({ color: 0xf4f1ea, roughness: 0.35, side: THREE.DoubleSide })));
  const wood = new THREE.MeshStandardMaterial({ color: 0x9a6238, roughness: 0.6, side: THREE.DoubleSide });
  const deckP = [], deckI = [];
  for (let i = 0; i <= U; i++) for (const s of [0, V]) { const o = (i * (V + 1) + s) * 3; deckP.push(pos[o], pos[o + 1] - 0.012, pos[o + 2] * 0.97); if (i < U) { const a = i * 2 + (s ? 1 : 0); if (!s) deckI.push(a, a + 1, a + 2, a + 2, a + 1, a + 3); } }
  const deck = new THREE.BufferGeometry();
  deck.setAttribute("position", new THREE.Float32BufferAttribute(deckP, 3)); deck.setIndex(deckI); deck.computeVertexNormals();
  group.add(new THREE.Mesh(deck, wood));
  const cabin = new THREE.Mesh(new THREE.CapsuleGeometry(0.07, 0.3, 6, 16).rotateZ(Math.PI / 2).scale(1, 0.75, 1.35), new THREE.MeshStandardMaterial({ color: 0xffffff, roughness: 0.4 }));
  cabin.position.set(0.02, 0.11, 0); group.add(cabin);
  const mast = new THREE.Mesh(new THREE.CylinderGeometry(0.008, 0.012, 1.95, 10), wood); mast.position.set(0.16, 1.03, 0); group.add(mast);
  const boom = new THREE.Mesh(new THREE.CylinderGeometry(0.008, 0.008, 0.82, 8).rotateZ(Math.PI / 2), wood); boom.position.set(-0.25, 0.27, 0); group.add(boom);
  // A sail: a curved triangle between tack, clew and head.
  const sail = (tack, clew, head, belly, map) => {
    const n = 22, p = [], t = [], ix = [];
    for (let i = 0; i <= n; i++) for (let j = 0; j <= n; j++) {
      const v = i / n, u = j / n, curve = Math.sin(v * Math.PI) * 0.07;
      const ax = lerp(tack[0], head[0], v), ay = lerp(tack[1], head[1], v);
      const bx = lerp(clew[0], head[0], v) - curve, by = lerp(clew[1], head[1], v);
      p.push(lerp(ax, bx, u), lerp(ay, by, u), belly * Math.sin(u * Math.PI) * (1 - v * 0.7));
      t.push(lerp(ax, bx, u), lerp(ay, by, u));
      if (i < n && j < n) { const a = i * (n + 1) + j; ix.push(a, a + 1, a + n + 1, a + n + 1, a + 1, a + n + 2); }
    }
    const g = new THREE.BufferGeometry();
    for (let i = 0; i < t.length; i += 2) { t[i] = 1 - (t[i] + 0.75) / 0.95; t[i + 1] = (t[i + 1] - 0.25) / 1.75; }
    g.setAttribute("position", new THREE.Float32BufferAttribute(p, 3)); g.setAttribute("uv", new THREE.Float32BufferAttribute(t, 2));
    g.setIndex(ix); g.computeVertexNormals();
    const m = new THREE.Mesh(g, new THREE.MeshStandardMaterial({ map, color: 0xffffff, roughness: 0.85, side: THREE.DoubleSide, emissive: 0xfff2dc, emissiveIntensity: 0.12 }));
    group.add(m); return m;
  };
  const clothOf = (number) => canvasTexture(570, 1050, (g) => {
    g.fillStyle = "#fbfaf5"; g.fillRect(0, 0, 570, 1050);
    g.strokeStyle = "rgba(90,100,110,.16)"; g.lineWidth = 2;
    for (let y = 30; y < 1050; y += 96) { g.beginPath(); g.moveTo(0, y); g.lineTo(570, y - 40); g.stroke(); }
    g.save(); g.translate(158, 500); g.scale(0.3, 0.3); g.translate(-532, -512); g.fillStyle = "#1fae65"; g.fill(new Path2D(LEAF)); g.restore();
    g.fillStyle = "#17324a"; g.textAlign = "center"; g.font = "700 92px Inter, Arial, sans-serif";
    if (number) g.fillText("JPN", 196, 706); if (number) g.fillText("2508", 206, 796);
  });
  const cloth = clothOf(true), blank = clothOf(false);
  const plain = canvasTexture(64, 64, (g) => { g.fillStyle = "#f6f4ec"; g.fillRect(0, 0, 64, 64); });
  const main = sail([0.15, 0.3], [-0.65, 0.3], [0.155, 1.98], 0.1, cloth);
  // The water must not give away the number that the mask hides.
  group.userData.number = (on) => (main.material.map = on ? cloth : blank);
  sail([0.72, 0.2], [0.2, 0.32], [0.18, 1.72], 0.09, plain);
  return group;
}

export class Film {
  constructor(canvas, { lite = false, still = false } = {}) {
    this.canvas = canvas; this.lite = lite; this.still = still;
    const r = this.renderer = new THREE.WebGLRenderer({ canvas, antialias: false, alpha: false, powerPreference: "high-performance" });
    r.autoClear = false; r.toneMapping = THREE.NoToneMapping;
    this.quality = 1;
    this.mouse = { x: 0, y: 0 };
    this.rings = Array.from({ length: 5 }, () => new THREE.Vector4(0, 0, -99, 0));
    this.edit = { mode: 1, warmth: 0 };
    this.filter = "all"; this.open = -1; this.hover = -1;
    this.plates = PLATES.map((p) => ({ ...p, tex: null, depth: null }));
    this.black = new THREE.DataTexture(new Uint8Array([0, 0, 255, 255]), 1, 1); this.black.needsUpdate = true;

    const quad = new THREE.PlaneGeometry(2, 2);
    this.quadScene = new THREE.Scene(); this.quadCam = new THREE.Camera();
    this.quad = new THREE.Mesh(quad); this.quad.frustumCulled = false; this.quadScene.add(this.quad);
    const U = (o) => Object.fromEntries(Object.entries(o).map(([k, value]) => [k, { value }]));
    const pass = (fragmentShader, uniforms) => new THREE.ShaderMaterial({ vertexShader: VERT, fragmentShader, uniforms: U(uniforms), depthTest: false, depthWrite: false });
    this.mComp = pass(PLATE_GLSL + COMPOSITE, {
      tA: null, dA: null, tB: null, dB: null, pA: new THREE.Vector4(), pB: new THREE.Vector4(), cA: new THREE.Vector4(), cB: new THREE.Vector4(),
      uMix: 0, uTime: 0, uShift: new THREE.Vector2(), uLeak: new THREE.Vector3(), t3D: null, tRefl: null, uRefl: 0, uRings: this.rings, uLamp: 0, uPx: new THREE.Vector2(),
    });
    this.mBright = pass(BRIGHT, { t: null, uPx: new THREE.Vector2() });
    this.mBlur = pass(BLUR, { t: null, uDir: new THREE.Vector2() });
    this.mFinal = pass(FINAL, {
      t: null, tB1: null, tB2: null, uTime: 0, uRes: new THREE.Vector2(), uMask: new THREE.Vector4(), uMode: 0, uWarm: 0, uScrim: new THREE.Vector4(), uFade: 0, uBloom: 0.6,
    });

    this.scene = new THREE.Scene();
    this.cam = new THREE.PerspectiveCamera(32, 1, 0.1, 100);
    this.world = new THREE.Group(); this.scene.add(this.world);
    this.sun = new THREE.DirectionalLight(0xfff0d8, 2.2); this.sun.position.set(-4, 5, 4); this.scene.add(this.sun);
    this.sky = new THREE.HemisphereLight(0xbfd8ff, 0x3a4a3c, 0.9); this.scene.add(this.sky);

    const { map, bump } = leafTextures();
    this.leaf = new THREE.Mesh(leafGeometry(), new THREE.MeshPhysicalMaterial({ map, bumpMap: bump, bumpScale: 3, roughness: 0.3, clearcoat: 1, clearcoatRoughness: 0.02, envMapIntensity: 1.9 }));
    // Light that comes through the leaf: brighter towards the outline, like a leaf held to the sun.
    this.leaf.material.onBeforeCompile = (m) => { m.fragmentShader = m.fragmentShader.replace("#include <opaque_fragment>", `
      float rim = pow(1. - abs(dot(normalize(vViewPosition), normal)), 2.2);
      outgoingLight += diffuseColor.rgb * vec3(.75, 1.25, .7) * rim * 1.1 + diffuseColor.rgb * .10;
      #include <opaque_fragment>`); };
    this.world.add(this.leaf);
    this.boat = boat(); this.world.add(this.boat);
    this._leaves(); this._cards();
    this.env = {};
    this.resize();
  }

  _leaves() {
    const n = this.lite ? 45 : 90, g = new THREE.InstancedBufferGeometry().copy(new THREE.PlaneGeometry(1, 1));
    const seed = new Float32Array(n * 4); let s = 7;
    const rnd = () => (s = (s * 16807) % 2147483647) / 2147483647;
    for (let i = 0; i < n * 4; i++) seed[i] = rnd();
    g.setAttribute("seed", new THREE.InstancedBufferAttribute(seed, 4)); g.instanceCount = n;
    this.leavesMat = new THREE.ShaderMaterial({ vertexShader: LEAF_VERT, fragmentShader: LEAF_FRAG, transparent: true, depthWrite: false, side: THREE.DoubleSide, premultipliedAlpha: true,
      uniforms: { uTime: { value: 0 }, uFly: { value: 0 }, uAmount: { value: 1 }, uAutumn: { value: 0 }, uLight: { value: 1 }, uAspect: { value: 1 } } });
    this.leaves = new THREE.Mesh(g, this.leavesMat); this.leaves.frustumCulled = false; this.leaves.renderOrder = 5;
    this.scene.add(this.leaves);
  }

  _cards() {
    const n = this.nCards = 20, g = new THREE.InstancedBufferGeometry().copy(new THREE.PlaneGeometry(1, 1, 8, 8));
    this.cards = Array.from({ length: n }, (_, i) => ({ i, tag: 1, lift: 0, big: 0, x: 0, y: 0, hw: 0, hh: 0, ndc: null }));
    const attr = (k) => { const a = new THREE.InstancedBufferAttribute(new Float32Array(n * k), k); a.setUsage(THREE.DynamicDrawUsage); return a; };
    this.cA = attr(4); this.cB = attr(4);
    g.setAttribute("aPos", this.cA); g.setAttribute("aSt", this.cB);
    this.cI = attr(1); g.setAttribute("aId", this.cI); g.instanceCount = n;
    this.cardMat = new THREE.ShaderMaterial({ vertexShader: CARD_VERT, fragmentShader: CARD_FRAG, transparent: true, side: THREE.DoubleSide, premultipliedAlpha: true, depthWrite: false,
      uniforms: { uTime: { value: 0 }, tAtlas: { value: this.black } } });
    this.cardMesh = new THREE.Mesh(g, this.cardMat); this.cardMesh.frustumCulled = false; this.cardMesh.renderOrder = 6;
    this.scene.add(this.cardMesh);
  }

  setTags(tags) { this.tags = tags; }

  // ---- loading
  async load(base, size, onProgress) {
    const L = new THREE.TextureLoader();
    const get = async (url) => { const t = await L.loadAsync(url); t.generateMipmaps = false; t.minFilter = THREE.LinearFilter; return t; };
    const plate = async (i) => {
      const p = this.plates[i];
      [p.tex, p.depth] = await Promise.all([get(`${base}${p.id}-${size}.webp`), get(`${base}${p.id}-depth.png`)]);
      this.renderer.initTexture(p.tex); this.renderer.initTexture(p.depth);
      if (i === 0 || i === 3 || i === 6) this._environment(i);
    };
    await plate(0); onProgress?.(1);
    const rest = (async () => {
      const atlas = await L.loadAsync(`${base}cards.webp`);
      atlas.anisotropy = 4; this.cardMat.uniforms.tAtlas.value = atlas;
      for (const i of [1, 2, 3, 4, 5, 6]) await plate(i);
    })();
    return { rest };
  }

  // The leaf and the boat mirror the landscape they float in.
  _environment(i) {
    const src = this.plates[i].tex, eq = src.clone();
    eq.mapping = THREE.EquirectangularReflectionMapping; eq.colorSpace = THREE.SRGBColorSpace; eq.needsUpdate = true;
    this.pmrem ??= new THREE.PMREMGenerator(this.renderer);
    this.env[i] = this.pmrem.fromEquirectangular(eq).texture; eq.dispose();
  }

  // ---- size
  resize(w = innerWidth, h = innerHeight, dpr = Math.min(devicePixelRatio || 1, this.lite ? 1.5 : 1.75)) {
    this.w = w; this.h = h; this.aspect = w / h; this.tall = this.aspect < 0.85;
    const W = Math.max(2, Math.round(w * dpr * this.quality)), H = Math.max(2, Math.round(h * dpr * this.quality));
    this.dpr = dpr * this.quality;
    this.renderer.setPixelRatio(1); this.renderer.setSize(W, H, false);
    for (const k of ["rt3", "rtR", "rtC", "b1", "b1b", "b2", "b2b"]) this[k]?.dispose();
    const rt = (w, h, o = {}) => new THREE.WebGLRenderTarget(Math.max(1, w | 0), Math.max(1, h | 0), { type: THREE.HalfFloatType, depthBuffer: false, ...o });
    this.rt3 = rt(W, H, { depthBuffer: true, samples: this.lite ? 2 : 4 });
    this.rtR = rt(W / 2, H / 2, { depthBuffer: true });
    this.rtC = rt(W, H);
    this.b1 = rt(W / 4, H / 4); this.b1b = rt(W / 4, H / 4); this.b2 = rt(W / 12, H / 12); this.b2b = rt(W / 12, H / 12);
    this.W = W; this.H = H;
  }

  // Maps the screen onto a plate the way `object-fit: cover` does, with a little to spare.
  _cover(p, pan) {
    if (this.tall) { // A phone: closer, with the horizon in the upper half, above the words.
      const sy = 0.74, sx = (sy * this.aspect) / (16 / 9);
      return new THREE.Vector4(sx, sy, clamp(lerp(p.pan[0], p.pan[1], pan), sx / 2 + 0.03, 1 - sx / 2 - 0.03), clamp(p.horizon - 0.12 * sy, sy / 2 + 0.03, 1 - sy / 2 - 0.03));
    }
    const a = this.aspect / (16 / 9), k = 0.93;
    const sx = a >= 1 ? k : a * k, sy = a >= 1 ? k / a : k;
    const fx = lerp(0.5, lerp(p.pan[0], p.pan[1], pan), clamp((1 - a) * 2.2));
    return new THREE.Vector4(sx, sy, clamp(fx, sx / 2 + 0.03, 1 - sx / 2 - 0.03), 0.5);
  }

  _run(mat, target) { this.quad.material = mat; this.renderer.setRenderTarget(target); this.renderer.render(this.quadScene, this.quadCam); }

  // World position at distance z in front of the camera for a point on the screen (0..1, y down).
  at(sx, sy, z) {
    const hh = Math.tan((this.cam.fov * Math.PI) / 360) * z, nx = sx * 2 - 1, ny = 1 - sy * 2;
    return new THREE.Vector3(nx * hh * this.aspect, (ny - this.hN) * hh, -z);
  }
  screen(v) {
    const p = v.clone().applyMatrix4(this.cam.projectionMatrix);
    return { x: p.x * 0.5 + 0.5, y: 0.5 - p.y * 0.5 };
  }

  ring(x, z) { const r = this.rings.pop(); r.set(x, z, this.time, 1); this.rings.unshift(r); }

  // ---- one frame. s: { t, chapter, p (0..1 in the chapter), near (-1..1 seconds share of a cut), knob }
  draw(s, dt = 1 / 60, target = null) {
    this.time = s.clock;
    const time = s.clock, r = this.renderer;
    // Which plates, and how far into the cut.
    let ia = CHAPTER_PLATE[s.chapter], ib = ia, mix = 0, pa = s.p, pb = 0;
    if (s.cut) { ia = CHAPTER_PLATE[s.cut.from]; ib = CHAPTER_PLATE[s.cut.to]; mix = s.cut.k; pa = s.cut.pFrom; pb = s.cut.pTo; }
    if (ia === ib) { mix = 0; if (ia === 6) pa = clamp((s.t - s.auroraFrom) / s.auroraLen); }
    const ready = (i) => this.plates[i].tex;
    if (!ready(ib)) { ib = ia; mix = 0; }
    if (!ready(ia)) { if (ready(ib)) { ia = ib; mix = 0; } else ia = ib = 0; }
    const A = this.plates[ia], B = this.plates[ib], u = this.mComp.uniforms;
    if (!A.tex) return;
    u.tA.value = A.tex; u.dA.value = A.depth; u.tB.value = B.tex; u.dB.value = B.depth;
    const push = mix * mix;
    u.pA.value.set(A.horizon, 0.02 + pa * 0.13 + push * 0.5, A.sea, A.night); u.pB.value.set(B.horizon, 0.02 + pb * 0.13 - (1 - mix) * 0.05, B.sea, B.night);
    const ca = this._cover(A, pa), cb = this._cover(B, pb); u.cA.value.copy(ca); u.cB.value.copy(cb);
    u.uMix.value = mix; u.uTime.value = time;
    u.uShift.value.set(this.mouse.x * 0.02, this.mouse.y * 0.009);
    u.uLeak.value.fromArray(B.leak); u.uLamp.value = s.lamp; u.uPx.value.set(1 / this.W, 1 / this.H);

    // The camera's horizon follows the plate's.
    const hs = (P, c) => ((P.horizon - c.w) / c.y) * 2;
    this.hN = lerp(hs(A, ca), hs(B, cb), smooth(0.3, 0.7, mix));
    this.cam.aspect = this.aspect; this.cam.updateProjectionMatrix();
    this.cam.projectionMatrix.elements[9] = -this.hN; this.cam.projectionMatrixInverse.copy(this.cam.projectionMatrix).invert();
    const ei = ia === 6 || s.chapter >= 6 ? 6 : s.chapter === 3 || (s.cut && (s.cut.from === 3 || s.cut.to === 3)) ? 3 : 0;
    this.scene.environment = this.env[ei] ?? this.env[0] ?? null;
    const night = ei === 6;
    this.scene.environmentIntensity = night ? 2.2 : 1;
    this.sun.intensity = night ? 0.9 : 1.5; this.sun.color.set(night ? 0xa8ffd0 : 0xfff0d8);
    this.sky.intensity = night ? 0.7 : 0.9;
    this._leafState(s, time); this._boatState(s, time); this._cardState(s, time, dt);

    const L = this.leavesMat.uniforms;
    L.uTime.value = time; L.uFly.value = s.fly; L.uAmount.value = s.leaves; L.uAutumn.value = s.autumn; L.uLight.value = s.light; L.uAspect.value = this.aspect;

    r.setClearColor(0, 0);
    r.setRenderTarget(this.rt3); r.clear(); r.render(this.scene, this.cam);
    const refl = (this.leaf.visible && s.leafLake) || this.boat.visible;
    if (refl) {
      const keepL = this.leaves.visible, keepC = this.cardMesh.visible; this.leaves.visible = this.cardMesh.visible = false;
      this.boat.userData.number(false); this.world.scale.y = -1; this.world.position.y = -2;
      r.setRenderTarget(this.rtR); r.clear(); r.render(this.scene, this.cam);
      this.boat.userData.number(true); this.world.scale.y = 1; this.world.position.y = 0; this.leaves.visible = keepL; this.cardMesh.visible = keepC;
    }
    u.t3D.value = this.rt3.texture; u.tRefl.value = this.rtR.texture; u.uRefl.value = refl ? 1 : 0;
    this._run(this.mComp, this.rtC);
    this.mBright.uniforms.t.value = this.rtC.texture; this.mBright.uniforms.uPx.value.set(1 / this.W, 1 / this.H); this._run(this.mBright, this.b1);
    const blur = (src, tmp) => {
      const d = this.mBlur.uniforms;
      d.t.value = src.texture; d.uDir.value.set(1 / src.width, 0); this._run(this.mBlur, tmp);
      d.t.value = tmp.texture; d.uDir.value.set(0, 1 / src.height); this._run(this.mBlur, src);
    };
    blur(this.b1, this.b1b);
    this.mBlur.uniforms.t.value = this.b1.texture; this.mBlur.uniforms.uDir.value.set(0, 0); this._run(this.mBlur, this.b2); blur(this.b2, this.b2b);
    const f = this.mFinal.uniforms;
    f.t.value = this.rtC.texture; f.tB1.value = this.b1.texture; f.tB2.value = this.b2.texture; f.uTime.value = time; f.uRes.value.set(this.W, this.H);
    f.uWarm.value = this.edit.warmth * s.editing; f.uFade.value = s.fade; f.uBloom.value = night ? 0.8 : 0.32;
    const tall = this.tall; f.uScrim.value.set(tall ? 0 : s.scrim, tall ? s.scrim * 1.25 : 0, s.dim, s.high);
    this.track = null; f.uMode.value = 0;
    if (this.boat.visible && s.editing > 0.02) {
      const c = this.boat.localToWorld(new THREE.Vector3(-0.142, 0.752, 0.05)), e = this.boat.localToWorld(new THREE.Vector3(-0.142, 0.92, 0.05)), q = this.screen(c), z = this.screen(e);
      const hh = Math.abs(z.y - q.y) * 1.02, hw = (hh / this.aspect) * 1.2;
      this.track = { x: q.x, y: q.y, hw, hh };
      f.uMask.value.set(q.x, 1 - q.y, hw, hh); f.uMode.value = s.editing > 0.5 ? this.edit.mode : 0;
    }
    this._run(this.mFinal, target);
    r.setRenderTarget(null);
  }

  _leafState(s, time) {
    const m = this.leaf, tall = this.tall;
    m.visible = s.hero > 0.001 || s.finale > 0.001;
    if (!m.visible) return;
    const Z = 12, home = tall ? [0.5, 0.29] : [0.69, 0.405], end = tall ? [0.5, 0.27] : [0.7, 0.42];
    const fin = s.finale > 0.001, h = fin ? end : home, k = fin ? s.finale : s.hero;
    // k = 1: floating over the lake. k -> 0: it shrinks into the knob of the seek bar.
    const e = smooth(0, 1, k), hp = this.at(h[0], h[1], Z), kp = this.at(s.knob.x, s.knob.y, Z);
    m.position.lerpVectors(kp, hp, e);
    m.position.x += Math.sin(e * Math.PI) * (tall ? 0.3 : 1) * (fin ? -1 : 1); m.position.y += Math.sin(time * 0.8) * 0.07 * e;
    const unit = 2 * Math.tan((this.cam.fov * Math.PI) / 360) * Z, big = tall ? Math.min(0.27, 0.62 * this.aspect) : Math.min(0.47, 0.34 * this.aspect);
    m.scale.setScalar(lerp((20 / this.h) * unit, big * unit, e * e * (3 - 2 * e)) * lerp(0.86, 1, s.intro));
    const spin = (1 - e) * Math.PI * 2 + (1 - s.intro) * 1.6;
    m.rotation.set(-0.06 + Math.sin(time * 0.6) * 0.05 - this.mouse.y * 0.16, -0.34 * e + Math.sin(time * 0.45) * 0.13 * e + spin + this.mouse.x * 0.3, Math.sin(time * 0.5 + 1) * 0.03);
    m.userData.r = big * e;
    s.leafLake = !fin || true;
  }
  hitLeaf(x, y) {
    if (!this.leaf.visible || (this.leaf.userData.r ?? 0) < 0.12) return false;
    const p = this.screen(this.leaf.position), r = this.leaf.userData.r * 0.46;
    return Math.hypot((p.x - x) * this.aspect, p.y - y) < r;
  }

  _boatState(s, time) {
    const b = this.boat; b.visible = s.sail > 0 && s.sail < 1; if (!b.visible) return;
    const tall = this.tall, Z = tall ? 14 : 6.6, half = Math.tan((this.cam.fov * Math.PI) / 360) * Z * this.aspect;
    const x = tall ? lerp(half + 1.2, -half - 1.4, s.sail) : lerp(half + 1.4, -half * 0.35, s.sail);
    b.position.set(x, -1 + 0.012 * Math.sin(time * 1.3), -Z);
    b.rotation.set(0.05 + 0.02 * Math.sin(time * 0.9), Math.PI + 0.38, 0.018 * Math.sin(time * 1.1));
  }

  _cardState(s, time, dt) {
    this.cardMesh.visible = s.gather > 0.001 && s.gather < 1.999; this.cardMat.uniforms.uTime.value = time;
    if (!this.cardMesh.visible) return;
    const tall = this.tall, cols = tall ? 3 : 4, rows = 5, Z = 7;
    const box = tall ? { x0: 0.05, x1: 0.95, y0: 0.435, y1: 0.835 } : this.aspect < 1.2 ? { x0: 0.5, x1: 0.97, y0: 0.16, y1: 0.82 } : { x0: 0.47, x1: 0.95, y0: 0.13, y1: 0.83 };
    const unit = 2 * Math.tan((this.cam.fov * Math.PI) / 360) * Z, shown = this.cards.filter((c) => this.filter === "all" || this.tags[c.i].includes(this.filter));
    const cw = (box.x1 - box.x0) / cols, chMax = (box.y1 - box.y0) / rows, hN = cw * this.aspect * 0.5625, ch = Math.min(chMax, hN * 1.06), w = Math.min(cw * this.aspect, ch / 0.5625) * 0.94 * unit;
    const usedW = ch / 0.5625 / this.aspect, stepX = Math.min(cw, usedW * 1.0), cx0 = (box.x0 + box.x1) / 2, usedRows = Math.min(rows, Math.ceil(shown.length / cols)), cy0 = (box.y0 + box.y1) / 2;
    const ease = 1 - Math.exp(-dt * 7);
    // The raised card is drawn last, over the others.
    const top = this.open >= 0 ? this.open : this.hover >= 0 ? this.hover : this.lastTop ?? 0; this.lastTop = top;
    this.cards.forEach((c) => {
      const n = c.i === top ? this.nCards - 1 : c.i > top ? c.i - 1 : c.i; this.cI.setX(n, c.i);
      const slot = shown.indexOf(c), fits = slot >= 0 && slot < cols * rows, row = Math.floor(slot / cols), col = slot % cols;
      c.tag += ((fits ? 1 : 0) - c.tag) * ease;
      const f = Math.sin(c.i * 78.2) * 0.5 + 0.5, delay = f * 0.45;
      const inn = smooth(delay, delay + 0.55, Math.min(s.gather, 1)), out = smooth(1 + delay * 0.8, 1 + delay * 0.8 + 0.5, s.gather);
      const m = inn * (1 - out) * smooth(0, 1, c.tag);
      if (fits) { c.gx = c.gx === undefined || this.still ? cx0 + (col - (cols - 1) / 2) * stepX : c.gx + (cx0 + (col - (cols - 1) / 2) * stepX - c.gx) * ease;
        const gy = cy0 + (row - (usedRows - 1) / 2) * ch; c.gy = c.gy === undefined || this.still ? gy : c.gy + (gy - c.gy) * ease; }
      c.gx ??= 0.7; c.gy ??= 0.5;
      c.lift += ((this.hover === c.i && m > 0.9 ? 1 : 0) - c.lift) * ease; c.big += ((this.open === c.i && m > 0.6 ? 1 : 0) - c.big) * ease * 0.8;
      const g = this.at(c.gx, c.gy, Z), b = this.at(tall ? 0.5 : 0.56, tall ? 0.52 : 0.46, Z * 0.72);
      const bigW = Math.min(0.62 * unit * 0.72 / 0.5625, unit * 0.72 * this.aspect * (tall ? 0.94 : 0.72));
      // Before and after, it is one more leaf in the wind.
      const ph = time * 0.35 + c.i * 2.4, fly = out * 3.4;
      const lx = Math.sin(ph) * 1.4 + (f - 0.5) * unit * this.aspect * 1.1 - fly * 1.7 + (1 - inn) * 1.2, ly = (Math.cos(c.i * 1.7) * 0.42 + 0.12) * unit * 0.8 + (1 - Math.min(1, s.gather * 2)) * unit * 0.8 + Math.sin(ph * 1.3) * 0.2 + fly * 0.35;
      const arc = Math.sin(m * Math.PI) * 0.5;
      let x = lerp(lx, g.x, m), y = lerp(ly, g.y, m) + arc * 0.4, z = lerp(-Z - Math.cos(c.i * 3.1) * 1.8, g.z, m) + arc + c.lift * 0.35;
      x = lerp(x, b.x, c.big); y = lerp(y, b.y, c.big); z = lerp(z, b.z, c.big);
      const size = lerp(lerp(0.34, w, m), bigW, c.big), gone = c.tag < 0.02 && s.gather > 0.98 ? 1 : 0;
      this.cA.setXYZW(n, x, y, z, size);
      this.cB.setXYZW(n, m, Math.max(c.lift, c.big), (1 - m) * (1 + f) * (time * 0.9 + c.i) + (1 - c.big) * m * (tall ? 0 : -0.1), lerp(1, 0.55, gone) * (this.open >= 0 && this.open !== c.i ? 0.35 : 1) * (1 - smooth(1.8, 2, s.gather)));
      const q = this.screen(new THREE.Vector3(x, y, z)); const hh = (size * 0.5625) / (2 * Math.tan((this.cam.fov * Math.PI) / 360) * -z);
      c.sx = q.x; c.sy = q.y; c.hh = hh; c.hw = (hh / 0.5625) / this.aspect; c.m = m;
    });
    this.cA.needsUpdate = this.cB.needsUpdate = this.cI.needsUpdate = true;
  }
  hitCard(x, y) {
    if (!this.cardMesh.visible) return -1;
    if (this.open >= 0) return this.open;
    const c = this.cards.find((c) => c.m > 0.9 && Math.abs(c.sx - x) < c.hw / 2 * 1.0 && Math.abs(c.sy - y) < c.hh / 2);
    return c ? c.i : -1;
  }
}
