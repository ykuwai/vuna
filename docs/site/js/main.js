// Language, the copy button, and what moves: the 3D scenes, the player and the samples.
import "./deck.js";
const $ = (s, el = document) => el.querySelector(s), $$ = (s, el = document) => [...el.querySelectorAll(s)];
const root = document.documentElement;

// ---- language: English is in the HTML, Japanese in data-ja
const text = $$("[data-ja]").map((el) => [el, el.innerHTML, el.dataset.ja]);
const labels = $$("[data-ja-label]").map((el) => { const k = el.hasAttribute("alt") ? "alt" : "aria-label"; return [el, k, el.getAttribute(k), el.dataset.jaLabel]; });
// Browsers without auto-phrase would break Japanese in the middle of a word: mark where a line
// may end, after a word and the particles that belong to it.
const phrases = CSS.supports("word-break", "auto-phrase"), cutter = !phrases && window.Intl?.Segmenter && new Intl.Segmenter("ja", { granularity: "word" });
function keepWords(el) {
  if (!cutter) return; const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT), nodes = []; while (walk.nextNode()) nodes.push(walk.currentNode);
  for (const n of nodes) { const out = []; let open = false; for (const { segment: s } of cutter.segment(n.data)) { if (out.length && !open && !/^[\p{sc=Hiragana}ー、。！？」）・\s]+$/u.test(s)) out.push(document.createElement("wbr")); out.push(s); open = /[「（\s]$/.test(s); } n.replaceWith(...out); }
  el.classList.add("words-kept");
}
function language(l) {
  const ja = l === "ja"; root.lang = l;
  for (const [el, en, jp] of text) { el.innerHTML = ja ? jp : en; if (ja && !phrases) keepWords(el); }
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

// ---- the pointer tilts the windows a little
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
  let seen = false, frame = 0, last = 0, clock = 20, from = null;

  const settle = (n = 8, dt = 0.001) => { for (let i = 0; i < n; i++) scene.draw(clock, dt); };
  // A slow computer gets a few pixels less, but never a coarse picture. A phone that saves power
  // draws 30 times a second whatever the size, so a step that does not help is taken back.
  let sum = 0, count = 0, before = 0, fixed = false;
  const pace = (ms) => {
    if (fixed) return; sum += ms; if (++count < 60) return; const mean = sum / count; sum = count = 0;
    if (before && mean > before * 0.88) { scene.quality = Math.min(1, scene.quality + 0.15); fixed = true; scene.resize(); }
    else if (mean > 38 && scene.quality > 0.75) { before = mean; scene.quality -= 0.15; scene.resize(); }
    else before = 0;
  };
  const tick = (now) => {
    frame = 0; if (!seen || document.hidden || calm.matches) return;
    const dt = Math.min(0.05, (now - last) / 1000 || 0.016), real = now - last; last = now; clock += dt;
    scene.draw(clock, dt);
    if (real < 250) pace(real);
    frame = requestAnimationFrame(tick);
  };
  const wake = () => { if (!seen) { scene.hide?.(); if (!calm.matches) scene.rest(); return; } if (frame) return; last = performance.now(); if (calm.matches) settle(); else frame = requestAnimationFrame(tick); };
  settle(); canvas.classList.add("ready");

  const inView = new IntersectionObserver(([e]) => { seen = e.isIntersecting; wake(); }); inView.observe(canvas);
  const sized = new ResizeObserver(() => { if (canvas.clientWidth === scene.w && canvas.clientHeight === scene.h) return; scene.resize(); settle(); }); sized.observe(canvas);
  document.addEventListener("visibilitychange", () => { if (document.hidden) scene.hide?.(); else wake(); }); calm.addEventListener("change", wake);

  // ---- the pointer: it moves over, it drags and lets go, or it presses
  const place = (x, y) => { const r = canvas.getBoundingClientRect(); return [((x - r.left) / r.width) * 2 - 1, 1 - ((y - r.top) / r.height) * 2]; };
  let hold = null, moved = false;
  addEventListener("pointermove", (e) => {
    if (!seen || calm.matches) return;
    const [x, y] = place(e.clientX, e.clientY);
    if (hold) {
      if (e.pointerId !== hold.id) return;
      if (!hold.on && Math.hypot(e.clientX - hold.x, e.clientY - hold.y) > 6) { hold.on = moved = true; words.classList.add("held"); try { words.setPointerCapture(hold.id); } catch {} }
      if (hold.on) { scene.drag(x - hold.at[0], y - hold.at[1], (e.timeStamp - hold.t) / 1000); hold.at = [x, y]; hold.t = e.timeStamp; }
    }
    const out = Math.abs(x) > 1 || Math.abs(y) > 1;
    if (e.pointerType !== "touch" && !hold && !out) { P.x = x; P.y = y; }
    if (out && !hold) { from = null; scene.leave?.(); return; }
    if (scene.overMark && !hold && e.pointerType !== "touch") words.classList.toggle("over", scene.overMark(x, y));
    if (from) scene.hover(x, y, x - from[0], y - from[1]);
    from = [x, y];
  }, { passive: true });
  const free = (e) => e.target.closest("a, button") || calm.matches;
  words.addEventListener("pointerdown", (e) => { moved = false; if (e.button || free(e) || hold) return; const at = place(e.clientX, e.clientY); if (scene.grab?.(...at)) hold = { id: e.pointerId, x: e.clientX, y: e.clientY, at, t: e.timeStamp, on: false }; });
  const drop = (e) => { if (!hold || e.pointerId !== hold.id) return; scene.release(hold.on && e.type === "pointerup" ? (e.timeStamp - hold.t) / 1000 : 0); if (hold.on) words.classList.add("known"); words.classList.remove("held"); hold = from = null; };
  addEventListener("pointerup", drop); addEventListener("pointercancel", drop);
  words.addEventListener("click", (e) => { if (!free(e) && !moved) scene.press(...place(e.clientX, e.clientY)); });
  canvas.addEventListener("webglcontextlost", () => { seen = false; scene.hide?.(); canvas.classList.remove("ready"); });

  // ---- the buttons below a scene change what it shows
  const acts = $(`.acts[data-for="${canvas.dataset.scene}"]`); if (!acts) return;
  const all = $$("button", acts);
  acts.addEventListener("click", (e) => {
    const b = e.target.closest("button"); if (!b) return; let mode = b.dataset.act;
    if (b.hasAttribute("aria-pressed")) { if (b.getAttribute("aria-pressed") === "true") mode = null; all.forEach((o) => o.setAttribute("aria-pressed", o === b && !!mode)); }
    scene.act(mode); if (calm.matches) settle(50, 0.05);
    if (canvas.dataset.scene === "wall") ask(mode === "search");
  });
  canvas.addEventListener("playing", (e) => acts.classList.toggle("on", e.detail));
}

// The search box types its word.
let typing = 0;
function ask(on) {
  const box = $(".query"), word = root.lang === "ja" ? "山" : "mountain"; clearInterval(typing); box.classList.toggle("on", on); if (!on) return;
  let n = 0; const next = () => { $("span", box).textContent = word.slice(0, ++n); if (n >= word.length) clearInterval(typing); }; $("span", box).textContent = ""; typing = setInterval(next, 70);
}

// ---- the assistant's sample: each request shows its result
const asks = $$(".asks button"), demo = $(".demo .body");
const answer = (i) => { asks.forEach((b, j) => b.setAttribute("aria-pressed", i === j)); demo.dataset.do = i; $(".say", demo).textContent = asks[i].textContent; $(".time", demo).textContent = ["12:34", "12:34", "0:30"][i]; demo.classList.remove("go"); void demo.offsetWidth; demo.classList.add("go"); };
asks.forEach((b, i) => b.addEventListener("click", () => answer(i))); answer(0);
$("#lang").addEventListener("click", () => answer(+demo.dataset.do));

// Without WebGL the page keeps its plain backgrounds.
const near = new IntersectionObserver((list) => {
  for (const e of list) if (e.isIntersecting) { near.unobserve(e.target); start(e.target).catch((why) => { e.target.hidden = true; console.warn(why); }); }
}, { rootMargin: "500px" });
$$(".scene").forEach((c) => near.observe(c));
