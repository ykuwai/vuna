// The sample of the player: chapters, a seek bar with a picture of each moment, and YouTube's keys.
const deck = document.querySelector(".deck"), $ = (s) => deck.querySelector(s), $$ = (s) => [...deck.querySelectorAll(s)];
const LONG = 152, chapters = $$(".chapters button").map((el, i, all) => ({ el, t: +el.dataset.t, end: +(all[i + 1]?.dataset.t ?? LONG), src: `img/photos/${el.dataset.photo}.webp` }));
const seek = $(".seek"), peek = $(".peek"), shots = $$(".shot"), calm = matchMedia("(prefers-reduced-motion: reduce)");
let time = 45, on = !calm.matches, now = -1, front = 0, seen = false, last = 0, frame = 0;

const clock = (t) => `${Math.floor(t / 60)}:${String(Math.floor(t % 60)).padStart(2, "0")}`, at = (t) => chapters.findIndex((c) => t < c.end);
const parts = chapters.map((c) => { const i = document.createElement("i"); i.style.flexGrow = c.end - c.t; i.append(document.createElement("b")); seek.append(i); return i.firstChild; });
const knob = document.createElement("u"); seek.append(knob);

function show() {
  const c = at(time);
  if (c !== now) {
    now = c; front ^= 1; shots[front].src = chapters[c].src; shots.forEach((s, i) => s.classList.toggle("on", i === front));
    chapters.forEach((o, i) => o.el.toggleAttribute("aria-current", i === c));
  }
  const k = (time - chapters[c].t) / (chapters[c].end - chapters[c].t); shots[front].style.transform = `scale(${(1.02 + k * 0.10).toFixed(4)}) translateX(${((k - 0.5) * 2.4).toFixed(3)}%)`;
  parts.forEach((b, i) => (b.style.transform = `scaleX(${Math.max(0, Math.min(1, (time - chapters[i].t) / (chapters[i].end - chapters[i].t)))})`));
  knob.style.left = `${(time / LONG) * 100}%`; $(".time").textContent = `${clock(time)} / ${clock(LONG)}`; const name = chapters[c].el.querySelector("b").textContent; if ($(".now").textContent !== name) $(".now").textContent = name;
  seek.setAttribute("aria-valuenow", Math.floor(time)); seek.setAttribute("aria-valuetext", `${clock(time)} ${name}`);
}
const tick = (t) => { frame = 0; if (!seen || !on || document.hidden) return; time = (time + Math.min(0.1, (t - last) / 1000)) % LONG; last = t; show(); frame = requestAnimationFrame(tick); };
const run = () => { deck.classList.toggle("on", on); if (seen && on && !frame) { last = performance.now(); frame = requestAnimationFrame(tick); } };
const go = (t) => { time = Math.max(0, Math.min(LONG - 0.01, t)); show(); };

function flash(key) { for (const b of document.querySelectorAll(`.keys [data-key="${key}"]`)) { b.classList.add("hit"); setTimeout(() => b.classList.remove("hit"), 180); } }
function press(key) {
  if (key === "k") { on = !on; run(); } else if (key === "j") go(time - 10); else if (key === "l") go(time + 10); else if (key === "f") deck.classList.toggle("full");
  else if (key === "b") { const s = document.createElement("s"); s.style.left = `${(time / LONG) * 100}%`; seek.append(s); const all = seek.querySelectorAll("s"); if (all.length > 8) all[0].remove(); }
  else return false;
  flash(key); return true;
}
for (const b of document.querySelectorAll("[data-key]")) b.addEventListener("click", () => press(b.dataset.key));
addEventListener("keydown", (e) => { if (!seen || e.metaKey || e.ctrlKey || e.altKey || e.repeat && "kfb".includes(e.key) || e.target.closest("input, textarea, video")) return; if (press(e.key.toLowerCase())) e.preventDefault(); });
chapters.forEach((c) => c.el.addEventListener("click", () => go(c.t)));
deck.addEventListener("click", (e) => { if (e.target === deck) press("k"); }); // a click on the picture, as on YouTube

// The seek bar: point at it for a picture of that moment, press or drag to go there.
const where = (e) => { const r = seek.getBoundingClientRect(); return Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)); };
const look = (e) => { const k = where(e), t = k * (LONG - 0.01), c = chapters[at(t)]; peek.classList.add("on"); peek.style.setProperty("--k", k); const im = peek.querySelector("img"); if (!im.src.endsWith(c.src)) im.src = c.src; peek.querySelector("span").textContent = clock(t); if (e.buttons) go(t); };
seek.addEventListener("pointerdown", (e) => { seek.setPointerCapture(e.pointerId); look(e); go(where(e) * LONG); }); seek.addEventListener("pointermove", look);
for (const k of ["pointerleave", "pointerup", "pointercancel"]) seek.addEventListener(k, (e) => { if (k !== "pointerup" || e.pointerType === "touch") peek.classList.remove("on"); });
seek.addEventListener("keydown", (e) => { const d = { ArrowLeft: -5, ArrowRight: 5 }[e.key]; if (d) { go(time + d); e.preventDefault(); } });

const near = new IntersectionObserver(([e]) => { if (e.isIntersecting) { near.disconnect(); show(); } }, { rootMargin: "600px" }); near.observe(deck);
new IntersectionObserver(([e]) => { seen = e.isIntersecting; if (seen) show(); run(); }, { threshold: 0.35 }).observe(deck);
document.addEventListener("visibilitychange", run); document.querySelector("#lang").addEventListener("click", () => queueMicrotask(show));
