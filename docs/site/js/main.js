// Language, the copy button and the two living landscapes. The page itself is plain HTML.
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

// ---- landscapes: a still picture is there from the start; the canvas covers it once it can draw
const calm = matchMedia("(prefers-reduced-motion: reduce)"), touch = matchMedia("(pointer: coarse)").matches;
const lite = touch || innerWidth < 800;
let Scene;

async function start(box) {
  const canvas = $("canvas", box), { name, leaf, leaves, fade } = box.dataset;
  Scene ??= import("./scene.js").then((m) => m.Scene);
  const scene = new (await Scene)(canvas, { name, leaf: leaf !== undefined, leaves: +leaves, fade: +fade, lite });
  await scene.load("img/", lite ? 1920 : 2560);
  scene.resize();
  const target = { x: 0, y: 0 }; let seen = false, frame = 0, last = 0, clock = 20, slow = 0, from = null;

  const tick = (now) => {
    frame = 0; if (!seen || document.hidden || calm.matches) return;
    const dt = Math.min(0.1, (now - last) / 1000 || 0.016); last = now; clock += dt;
    const k = 1 - Math.exp(-dt * 3.5);
    scene.mouse.x += (target.x - scene.mouse.x) * k; scene.mouse.y += (target.y - scene.mouse.y) * k;
    scene.draw(clock);
    // A slow computer gets fewer pixels, not fewer frames.
    slow = dt > 0.028 ? slow + 1 : Math.max(0, slow - 0.5);
    if (slow > 40 && scene.quality > 0.45) { scene.quality *= 0.75; slow = 0; scene.resize(); }
    frame = requestAnimationFrame(tick);
  };
  const wake = () => { if (!frame && seen) { last = performance.now(); if (calm.matches) scene.draw(clock); else frame = requestAnimationFrame(tick); } };
  scene.draw(clock); box.classList.add("ready");

  const inView = new IntersectionObserver(([e]) => { seen = e.isIntersecting; wake(); }); inView.observe(box);
  const sized = new ResizeObserver(() => { scene.resize(); scene.draw(clock); }); sized.observe(canvas);
  document.addEventListener("visibilitychange", wake); calm.addEventListener("change", wake);

  const place = (e) => { const r = canvas.getBoundingClientRect(); return [(e.clientX - r.left) / r.width, (e.clientY - r.top) / r.height]; };
  addEventListener("pointermove", (e) => {
    if (!seen || e.pointerType === "touch") return;
    const [x, y] = place(e); target.x = Math.max(-1, Math.min(1, x * 2 - 1)); target.y = Math.max(-1, Math.min(1, y * 2 - 1));
    if (y < 0 || y > 1) return;
    if (!from || Math.hypot(e.clientX - from[0], e.clientY - from[1]) > 130) { from = [e.clientX, e.clientY]; scene.ripple(x, y, 0.45); }
  }, { passive: true });
  box.addEventListener("click", (e) => scene.ripple(...place(e), 1));
}

// Each one loads only when it is about to be seen. Without WebGL the still picture stays.
const near = new IntersectionObserver((list) => {
  for (const e of list) if (e.isIntersecting) { near.unobserve(e.target); start(e.target).catch(() => {}); }
}, { rootMargin: "300px" });
$$(".scene").forEach((b) => near.observe(b));
