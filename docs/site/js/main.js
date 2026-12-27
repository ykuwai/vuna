// Language, the copy button, and what moves: the 3D scenes and the tilting screenshots.
const $ = (s, el = document) => el.querySelector(s), $$ = (s, el = document) => [...el.querySelectorAll(s)];
const root = document.documentElement;

// ---- language: English is in the HTML, Japanese in data-ja
const text = $$("[data-ja]").map((el) => [el, el.innerHTML, el.dataset.ja]);
const labels = $$("[data-ja-label]").map((el) => { const k = el.hasAttribute("alt") ? "alt" : "aria-label"; return [el, k, el.getAttribute(k), el.dataset.jaLabel]; });
function language(l) {
  const ja = l === "ja"; root.lang = l;
  for (const [el, en, jp] of text) el.innerHTML = ja ? jp : en;
  for (const [el, k, en, jp] of labels) el.setAttribute(k, ja ? jp : en);
  $("#lang").textContent = ja ? "English" : "日本語"; $("#lang").lang = ja ? "en" : "ja";
}
language(root.lang);
$("#lang").addEventListener("click", () => {
  const l = root.lang === "ja" ? "en" : "ja";
  try { localStorage.setItem("vuna.lang", l); } catch {}
  language(l);
});

$("#copy").addEventListener("click", async (e) => {
  const b = e.currentTarget, said = root.lang === "ja" ? ["コピーしました", "コピーできませんでした", "コピー"] : ["Copied", "Could not copy", "Copy"];
  let ok = true; try { await navigator.clipboard.writeText($("#command").textContent); } catch { ok = false; }
  b.textContent = said[ok ? 0 : 1]; setTimeout(() => (b.textContent = said[2]), 1800);
});

// ---- the pointer tilts the screenshots a little
const calm = matchMedia("(prefers-reduced-motion: reduce)"), lite = matchMedia("(pointer: coarse)").matches || innerWidth < 800;
const tilts = $$(".deck, .tilt").map((el) => ({ el, x: 0, y: 0, tx: 0, ty: 0, seen: false }));
let tilting = 0;
const tilt = () => {
  tilting = 0;
  for (const t of tilts) {
    if (!t.seen) continue;
    t.x += (t.tx - t.x) * 0.09; t.y += (t.ty - t.y) * 0.09;
    t.el.style.setProperty("--px", t.x.toFixed(4)); t.el.style.setProperty("--py", t.y.toFixed(4));
    if (Math.abs(t.tx - t.x) + Math.abs(t.ty - t.y) > 0.002) tilting ||= requestAnimationFrame(tilt);
  }
};
const inSight = new IntersectionObserver((list) => { for (const e of list) tilts.find((t) => t.el === e.target).seen = e.isIntersecting; });
tilts.forEach((t) => inSight.observe(t.el));
addEventListener("pointermove", (e) => {
  if (e.pointerType === "touch" || calm.matches) return;
  for (const t of tilts) if (t.seen) { const r = t.el.getBoundingClientRect(); t.tx = clamp((e.clientX - r.left - r.width / 2) / (innerWidth / 2)); t.ty = clamp((e.clientY - r.top - r.height / 2) / (innerHeight / 2)); }
  tilting ||= requestAnimationFrame(tilt);
}, { passive: true });
function clamp(x) { return Math.max(-1, Math.min(1, x)); }

// ---- 3D scenes: each one loads shortly before it is seen and draws only while it is on the screen
async function start(canvas) {
  const { default: Scene } = await import(`./${canvas.dataset.scene}.js`);
  const scene = new Scene(canvas, { lite });
  await scene.load?.(); scene.resize();
  const P = scene.pointer, words = canvas.parentElement.matches(".hero") ? canvas.parentElement : canvas;
  let seen = false, frame = 0, last = 0, clock = 20, slow = 0, from = null;

  const still = () => { for (let i = 0; i < 8; i++) scene.draw(clock, 0.001); };
  const tick = (now) => {
    frame = 0; if (!seen || document.hidden || calm.matches) return;
    const dt = Math.min(0.05, (now - last) / 1000 || 0.016), real = now - last; last = now; clock += dt;
    scene.draw(clock, dt);
    // A slow computer gets fewer pixels, not fewer frames.
    slow = real > 24 ? slow + 1 : Math.max(0, slow - 0.5);
    if (slow > 30 && scene.quality > 0.4) { scene.quality *= 0.8; slow = 0; scene.resize(); }
    frame = requestAnimationFrame(tick);
  };
  const wake = () => { if (frame || !seen) return; last = performance.now(); if (calm.matches) still(); else frame = requestAnimationFrame(tick); };
  still(); canvas.classList.add("ready");

  const inView = new IntersectionObserver(([e]) => { seen = e.isIntersecting; wake(); }); inView.observe(canvas);
  const sized = new ResizeObserver(() => { if (canvas.clientWidth === scene.w && canvas.clientHeight === scene.h) return; scene.resize(); still(); }); sized.observe(canvas);
  document.addEventListener("visibilitychange", wake); calm.addEventListener("change", wake);

  const place = (e) => { const r = canvas.getBoundingClientRect(); return [((e.clientX - r.left) / r.width) * 2 - 1, 1 - ((e.clientY - r.top) / r.height) * 2]; };
  addEventListener("pointermove", (e) => {
    if (!seen || calm.matches) return;
    const [x, y] = place(e), out = Math.abs(x) > 1 || Math.abs(y) > 1;
    if (e.pointerType !== "touch") { P.x = clamp(x); P.y = clamp(y); }
    if (out) { from = null; scene.leave?.(); return; }
    if (from) scene.hover(x, y, x - from[0], y - from[1]);
    from = [x, y];
    if (scene.overMark) words.style.cursor = scene.overMark(x, y) ? "pointer" : "";
  }, { passive: true });
  words.addEventListener("click", (e) => { if (!calm.matches && !e.target.closest("a, button")) scene.press(...place(e)); });
  canvas.addEventListener("webglcontextlost", () => { seen = false; canvas.classList.remove("ready"); });
}

// Without WebGL the page keeps its plain backgrounds.
const near = new IntersectionObserver((list) => {
  for (const e of list) if (e.isIntersecting) { near.unobserve(e.target); start(e.target).catch((why) => { e.target.hidden = true; console.warn(why); }); }
}, { rootMargin: "500px" });
$$(".scene").forEach((c) => near.observe(c));
