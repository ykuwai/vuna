import { Film, PLATES, smooth } from "./film.js";
import { Sound } from "./sound.js";

const $ = (s, r = document) => r.querySelector(s), $$ = (s, r = document) => [...r.querySelectorAll(s)], root = document.documentElement, body = document.body;
const still = matchMedia("(prefers-reduced-motion: reduce)").matches, params = new URLSearchParams(location.search);
const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x)), fmt = (t) => `${Math.floor(t / 60)}:${String(Math.floor(t % 60)).padStart(2, "0")}`;
const store = { get(k) { try { return localStorage.getItem(k); } catch { return null; } }, set(k, v) { try { localStorage.setItem(k, v); } catch {} } };

// ---- language
const JA = $$("[data-ja]"), LAB = $$("[data-ja-label]");
JA.forEach((e) => (e.dataset.en = e.innerHTML.trim())); LAB.forEach((e) => (e.dataset.enLabel = e.getAttribute("aria-label")));
let lang = root.lang;
const L = (en, ja) => (lang === "ja" ? ja : en);
const NAMES = [["Opening", "はじまり"], ["Watch", "見る"], ["Find", "探す"], ["Edit", "編集する"], ["Listen", "聴く"], ["Yours", "手元にある"], ["Ask", "頼む"], ["Get it", "手に入れる"]];
function setLang(l) {
  lang = root.lang = l; store.set("vuna.lang", l);
  JA.forEach((e) => (e.innerHTML = l === "ja" ? e.dataset.ja : e.dataset.en)); LAB.forEach((e) => { const t = l === "ja" ? e.dataset.jaLabel : e.dataset.enLabel; e.setAttribute("aria-label", t); e.title = t; });
  $("#lang").textContent = L("日本語", "English"); $("#lang").lang = L("ja", "en"); $("#q").placeholder = L("Type a chapter or an action", "チャプターや操作を入力");
  soundLabel(); panel(); keyboard(); lastNow = ""; $("#typed").textContent = ""; strip();
}

// ---- the film's clock: the scroll position is the time
const scenes = $$(".scene"), LEN = scenes.map((s) => +s.dataset.len), START = LEN.map((_, i) => LEN.slice(0, i).reduce((a, b) => a + b, 0)), TOTAL = LEN.reduce((a, b) => a + b, 0);
scenes.forEach((s) => s.style.setProperty("--len", s.dataset.len));
const reel = $("#reel"); let span = 1;
const measure = () => (span = Math.max(1, reel.offsetHeight - innerHeight));
const timeNow = () => clamp((scrollY / span) * TOTAL, 0, TOTAL);
let T = 0, playing = false, rate = 1, tween = null, acc = 0, mini = false, miniT = 0, closed = false, pointer = 0;
const chapterAt = (t) => { let i = LEN.length - 1; while (i > 0 && t < START[i]) i--; return i; };
function seek(t, soft = true) { t = clamp(t, 0, TOTAL); const y = Math.min(span, Math.ceil((t / TOTAL) * span)); if (soft && !still) tween = { a: scrollY, b: y, t0: performance.now(), d: 500 + Math.min(900, Math.abs(y - scrollY) / 9) }; else { tween = null; scrollTo(0, y); } }
function play(v = !playing) { if (v && timeNow() > TOTAL - 0.3) seek(0, false); playing = v; acc = scrollY; body.classList.toggle("playing", v); }
const jump = (d) => { seek((tween ? (tween.b / span) * TOTAL : timeNow()) + d); toast(d > 0 ? L(`Forward ${d} s`, `${d}秒進む`) : L(`Back ${-d} s`, `${-d}秒戻る`)); };
const chapter = (d) => { const t = timeNow(), i = chapterAt(t + 0.01); seek(d < 0 ? START[t - START[i] > 3 ? i : Math.max(0, i - 1)] + 0.01 : i + 1 < LEN.length ? START[i + 1] + 3 : TOTAL); };
const goto = (i) => seek(i ? START[i] + Math.min(6, LEN[i] * 0.42) : 0);
const RATES = [0.5, 1, 1.5, 2]; const speed = (d) => { rate = RATES[clamp(RATES.indexOf(rate) + d, 0, 3)]; $("#rate").textContent = rate + "x"; toast(L(`Speed ${rate}x`, `速度 ${rate}倍`)); };
for (const e of ["wheel", "touchstart"]) addEventListener(e, (ev) => { if (ev.target.closest?.("#player,#panel,dialog,.cta,.chips,.keys,#strip,#asks")) return; tween = null; if (e === "wheel" && playing) play(false); }, { passive: true });

let toastT; const toast = (m) => { const e = $("#toast"); e.textContent = m; e.classList.add("on"); clearTimeout(toastT); toastT = setTimeout(() => e.classList.remove("on"), 1500); };

// ---- seek bar
const bar = $("#bar"), segs = $(".segs"), knob = $(".knob"), peek = $("#peek");
segs.innerHTML = LEN.map((l) => `<i style="flex:${l}"><b></b></i>`).join(""); const segB = $$("b", segs), segI = $$("i", segs);
const COLS = 8, ROWS = 5, EVERY = 4, frame = (t) => { const i = clamp(Math.round(t / EVERY), 0, COLS * ROWS - 1); return `${((i % COLS) / (COLS - 1)) * 100}% ${(Math.floor(i / COLS) / (ROWS - 1)) * 100}%`; };
const sheet = "url(img/preview.webp)"; $(".pic").style.backgroundImage = sheet;
let bw = 1, bl = 0; const barTime = (x) => clamp((x - bl) / bw) * TOTAL;
const xOf = (t) => (t / TOTAL) * bw;
let stars = []; try { stars = JSON.parse(store.get("vuna.stars") || "[]").filter((n) => typeof n === "number"); } catch {}
const drawStars = () => ($(".stars").innerHTML = stars.map((t) => `<i style="left:${(clamp(+t, 0, TOTAL) / TOTAL) * 100}%"></i>`).join(""));
function mark() { const t = Math.round(timeNow() * 10) / 10; if (!stars.some((s) => Math.abs(s - t) < 1)) stars.push(t); store.set("vuna.stars", JSON.stringify(stars)); drawStars(); toast(L("Scene marked", "この場面に印を付けました")); }
drawStars();
function peekAt(x) { const t = barTime(x), w = peek.offsetWidth; peek.style.transform = `translateX(${clamp(xOf(t) - w / 2, 0, bw - w)}px)`; $(".pic").style.backgroundPosition = frame(t); $("span", peek).textContent = `${fmt(t)}  ${NAMES[chapterAt(t)][+(lang === "ja")]}`; peek.classList.add("on"); }
let drag = false;
bar.addEventListener("pointerdown", (e) => { drag = true; bar.setPointerCapture(e.pointerId); tween = null; scrollTo(0, (barTime(e.clientX) / TOTAL) * span); acc = scrollY; peekAt(e.clientX); });
bar.addEventListener("pointermove", (e) => { peekAt(e.clientX); if (drag) { scrollTo(0, (barTime(e.clientX) / TOTAL) * span); acc = scrollY; } });
for (const n of ["pointerup", "pointercancel"]) bar.addEventListener(n, (e) => { drag = false; if (e.pointerType !== "mouse") peek.classList.remove("on"); });
bar.addEventListener("pointerleave", () => drag || peek.classList.remove("on"));

// ---- controls
const muteB = $("#mute"), sound = new Sound();
function soundLabel() { muteB.setAttribute("aria-pressed", sound.on); const s = $("#sound span"); s.textContent = sound.on ? L(s.dataset.on, s.dataset.jaOn) : L(s.dataset.en, s.dataset.ja); }
const setSound = () => { sound.toggle(); soundLabel(); toast(sound.on ? L("Sound on", "音を出しています") : L("Sound off", "音を消しました")); };
$("#play").onclick = () => play(); $("#start").onclick = () => play(true); $("#prev").onclick = () => chapter(-1); $("#next").onclick = () => chapter(1);
muteB.onclick = $("#sound").onclick = setSound; $("#again").onclick = () => { seek(0); setTimeout(() => play(true), 1500); };
$("#rate").onclick = () => { rate = RATES[(RATES.indexOf(rate) + 1) % 4]; $("#rate").textContent = rate + "x"; };
const full = () => (document.fullscreenElement ? document.exitFullscreen() : root.requestFullscreen?.())?.catch?.(() => {}); $("#full").onclick = full;
$("#lang").onclick = () => setLang(lang === "ja" ? "en" : "ja");
const pan = $("#panel"); const showPanel = (v = pan.hidden) => { pan.hidden = !v; $("#list").setAttribute("aria-expanded", v); }; $("#list").onclick = $("#now").onclick = () => showPanel(); $("header button", pan).onclick = () => showPanel(false);
function panel() { $("ol", pan).innerHTML = NAMES.map((n, i) => `<li><button data-i="${i}"><i style='background-image:${sheet};background-position:${frame(START[i] + LEN[i] * 0.5)}'></i>${n[+(lang === "ja")]}<time>${fmt(START[i])}</time></button></li>`).join(""); lastCh = -1; }
pan.addEventListener("click", (e) => { const b = e.target.closest("[data-i]"); if (b) { goto(+b.dataset.i); showPanel(false); } });
$(".logo").onclick = (e) => { e.preventDefault(); seek(0); };
$$('a[href="#details"],a[href="#get"]').forEach((a) => (a.onclick = (e) => { e.preventDefault(); play(false); tween = null; $(a.getAttribute("href")).scrollIntoView({ behavior: "instant" }); }));
$("#mini-back").onclick = () => { const t = miniT; seek(t, false); play(true); }; $("#mini-close").onclick = () => { closed = true; body.classList.add("nomini"); };

// ---- keys
const KEYS = { q: 0, k: ["Play or pause", "再生と停止"], j: ["Back 10 seconds", "10秒戻る"], l: ["Forward 10 seconds", "10秒進む"], b: ["Mark a favorite scene", "お気に入りの場面に印を付ける"], e: ["Open the editor", "編集を開く"], f: ["Full screen", "全画面"], i: ["Small player and back", "小さな再生画面との行き来"], ",": ["Previous frame", "前のコマ"], ".": ["Next frame", "次のコマ"], n: ["Next video, with Shift", "Shift と一緒に押して次の動画"], p: ["Previous video, with Shift", "Shift と一緒に押して前の動画"], " ": ["Play or pause", "再生と停止"] };
delete KEYS.q;
function keyboard() {
  $("#kbd").innerHTML = ["qwertyuiop", "asdfghjkl", "zxcvbnm,."].map((r, i) => `<div style="padding:0 ${i * 2.6}%">${[...r].map((c) => `<kbd data-k="${c}" class="${KEYS[c] ? "has" : ""}">${c.toUpperCase()}</kbd>`).join("")}</div>`).join("") + `<div style="padding:0 22%"><kbd data-k=" " class="has">Space</kbd></div>`;
  $("#kbd-out").textContent = L("K plays and pauses, J and L jump 10 seconds", "K で再生と停止、J と L で10秒ずつ移動");
}
$("#kbd").addEventListener("pointerover", (e) => { const k = e.target.dataset.k; if (KEYS[k]) $("#kbd-out").textContent = KEYS[k][+(lang === "ja")]; });
const press = (k, on) => $$(`[data-k="${CSS.escape(k)}"],[data-key="${CSS.escape(k)}"]`).forEach((e) => e.classList.toggle("down", on));
const inFilm = () => scrollY < span + innerHeight * 0.4;
function act(k, shift) {
  switch (k) {
    case " ": case "k": play(); break;
    case "j": jump(-10); break; case "l": jump(10); break; case "arrowleft": jump(-5); break; case "arrowright": jump(5); break;
    case ",": seek(timeNow() - 0.1, false); break; case ".": seek(timeNow() + 0.1, false); break;
    case "<": speed(-1); break; case ">": speed(1); break;
    case "b": mark(); break; case "m": setSound(); break; case "f": full(); break; case "c": $("#lang").click(); break; case "e": goto(3); break;
    case "i": if (inFilm()) { play(false); $("#details").scrollIntoView({ behavior: "instant" }); } else $("#mini-back").click(); break;
    case "n": if (shift) chapter(1); break; case "p": if (shift) chapter(-1); break;
    case "home": seek(0); break; case "escape": showPanel(false); film && (film.open = -1); break;
    default: if (/^[0-9]$/.test(k)) seek((TOTAL * +k) / 10); else return false;
  }
  return true;
}
addEventListener("keydown", (e) => {
  const k = e.key.toLowerCase();
  if ((e.ctrlKey || e.metaKey) && k === "k") { e.preventDefault(); openPalette(); return; }
  if (e.ctrlKey || e.metaKey || e.altKey || $("#palette").open || (e.target.matches("input") && k !== "escape")) return;
  press(k, true); if (KEYS[k]) $("#kbd-out").textContent = KEYS[k][+(lang === "ja")];
  if (!inFilm()) { if (k === "i") act(k); return; }
  if (k === " " && e.target.closest("button,a")) return;
  if (e.target === $(".rail")) return;
  if (act(k, e.shiftKey)) e.preventDefault();
});
addEventListener("keyup", (e) => press(e.key.toLowerCase(), false));
$(".keys").addEventListener("click", (e) => { const b = e.target.closest("[data-key]"); if (b) act(b.dataset.key); });

// ---- command palette
const pal = $("#palette"), qi = $("#q"); let items = [], sel = 0;
function commands() { return [...NAMES.map((n, i) => ({ t: n[+(lang === "ja")], k: fmt(START[i]), f: () => goto(i), s: n.join(" ") })),
  { t: L("Play or pause", "再生と停止"), k: "K", f: () => play() }, { t: L("Mark this scene", "この場面に印を付ける"), k: "B", f: mark }, { t: L("Sound", "音を切り替える"), k: "M", f: setSound }, { t: L("日本語に切り替える", "Switch to English"), k: "C", f: () => $("#lang").click() }, { t: L("Full screen", "全画面"), k: "F", f: full },
  { t: L("Download", "ダウンロード"), k: "", f: () => $("#get").scrollIntoView({ behavior: "instant" }) }]; }
function drawPal() { const q = qi.value.trim().toLowerCase(); items = commands().filter((c) => (c.t + " " + (c.s || "")).toLowerCase().includes(q)); sel = clamp(sel, 0, Math.max(0, items.length - 1)); $("ul", pal).innerHTML = items.map((c, i) => `<li data-n="${i}" aria-selected="${i === sel}">${c.t}<small>${c.k}</small></li>`).join(""); }
function openPalette() { if (pal.open) return pal.close(); qi.value = ""; sel = 0; drawPal(); pal.showModal(); qi.focus(); }
const run = (i) => { const c = items[i]; pal.close(); c?.f(); };
qi.oninput = () => { sel = 0; drawPal(); }; qi.onkeydown = (e) => { if (e.isComposing) return; const d = { ArrowDown: 1, ArrowUp: -1 }[e.key]; if (d) { e.preventDefault(); sel = (sel + d + items.length) % items.length; drawPal(); } else if (e.key === "Enter") { e.preventDefault(); run(sel); } };
pal.onclick = (e) => { if (e.target === pal) return pal.close(); const li = e.target.closest("li"); if (li) run(+li.dataset.n); };

// ---- chapters that you can touch
const TAGS = ["mountain water", "", "mountain water", "mountain forest", "night water", "water", "forest", "mountain", "night mountain water", "mountain water", "mountain", "mountain forest", "forest", "", "mountain", "forest mountain", "mountain water", "night", "water", "forest"];
const group = (id, f) => $(id).addEventListener("click", (e) => { const b = e.target.closest("button"); if (!b) return; $$("button", $(id)).forEach((x) => x.setAttribute("aria-pressed", x === b)); f(b.dataset); });
group("#tags", (d) => { if (film) { film.filter = d.tag; film.open = -1; } }); group("#mask", (d) => film && (film.edit.mode = +d.mode));
$("#warmth").oninput = (e) => film && (film.edit.warmth = e.target.value / 100);
const PARTS = [6, 22, 34, 58, 76, 98, 116, 136], DUR = [18, 24, 22, 20, 21, 17, 16, 14], used = PARTS.map(() => true);
function strip() {
  const c = $(".cells"); if (!c.children.length) c.innerHTML = PARTS.map((t, i) => `<button style='background-image:${sheet};background-position:${frame(t)}' data-p="${i}"></button>`).join("") + "<i></i>";
  $$("button", c).forEach((b, i) => { b.classList.toggle("off", !used[i]); b.setAttribute("aria-pressed", used[i]); b.setAttribute("aria-label", L(`Part ${i + 1}`, `部分 ${i + 1}`)); });
  const s = DUR.reduce((a, d, i) => a + (used[i] ? d : 0), 0); $("#total").textContent = `${fmt(s)} / ${fmt(DUR.reduce((a, b) => a + b))}`;
}
$(".cells").addEventListener("click", (e) => { const b = e.target.closest("button"); if (!b) return; const i = +b.dataset.p; if (used[i] && used.filter(Boolean).length === 1) return; used[i] = !used[i]; strip(); });
let typing = 0;
$("#asks").addEventListener("click", async (e) => {
  const b = e.target.closest("button"); if (!b) return; const me = ++typing, text = b.textContent, out = $("#typed"); $("#answer").textContent = "";
  for (let i = 1; i <= text.length; i++) { if (me !== typing) return; out.textContent = text.slice(0, i); await new Promise((r) => setTimeout(r, lang === "ja" ? 55 : 28)); }
  await new Promise((r) => setTimeout(r, 380)); if (me !== typing) return;
  const say = (en, ja) => ($("#answer").textContent = L(en, ja));
  if (b.dataset.do === "seek") { say(`Opened ${fmt(START[4] + 6)}.`, `${fmt(START[4] + 6)} を開きました。`); setTimeout(() => goto(4), 700); }
  if (b.dataset.do === "mark") { mark(); say("Done. It is on the seek bar.", "付けました。シークバーで見られます。"); }
  if (b.dataset.do === "lang") { setLang(lang === "ja" ? "en" : "ja"); say("Done.", "切り替えました。"); }
});
$("#copy").onclick = async (e) => { try { await navigator.clipboard.writeText($(".cmd code").textContent); e.target.textContent = L("Copied", "コピーしました"); } catch { getSelection().selectAllChildren($(".cmd code")); } setTimeout(() => (e.target.textContent = L("Copy", "コピー")), 1600); };

// ---- what the film shows at a time
const CUT = 2.6;
const AUTUMN = [0, 0, 0.85, 0.15, 0.6, 0, 0, 0], LEAVES = [0.5, 0.3, 0.9, 0.2, 0.35, 0.12, 0.2, 0.6], LIGHT = [1, 1, 1, 1, 0.85, 0.12, 0.35, 0.5], SCRIM = [0.45, 0.7, 0.62, 0.5, 0.5, 0.35, 0.5, 0.3];
let intro = 0;
export function stateAt(t, clock, knobAt) {
  const c = chapterAt(t), p = (t - START[c]) / LEN[c], e = t - START[c], s = { t, chapter: c, p, clock, cut: null, intro: still ? 1 : intro, fade: 0, dim: 0 };
  const cutTo = (to, k) => { const a = START[to], pr = (x, i) => (x - START[i]) / LEN[i]; s.cut = { from: to - 1, to, k, pFrom: Math.min(1.1, pr(t, to - 1)), pTo: Math.max(-0.1, pr(t, to)) }; };
  if (c < 7 && LEN[c] - e < CUT / 2) cutTo(c + 1, 0.5 - (LEN[c] - e) / CUT); else if (c > 0 && e < CUT / 2) cutTo(c, 0.5 + e / CUT);
  const k = s.cut ? s.cut.k : 0, mixv = (a) => (s.cut ? a[s.cut.from] + (a[s.cut.to] - a[s.cut.from]) * k : a[c]);
  s.autumn = mixv(AUTUMN); s.leaves = mixv(LEAVES); s.light = mixv(LIGHT); s.scrim = mixv(SCRIM); s.fly = t * 0.09; s.high = mixv([0, 0, 1.3, 0, 1, 1, 0, 0]);
  s.hero = 1 - smooth(5, 15.6, t); s.finale = smooth(START[7] - 1, START[7] + 5, t);
  s.knob = knobAt; s.gather = clamp((t - START[2] + 0.4) / 8) + clamp((t - START[3] + 5.5) / 5.5);
  s.sail = c === 3 || s.cut?.to === 3 || s.cut?.from === 3 ? clamp((t - START[3] + 1.5) / (LEN[3] + 5), 0.0001, 0.9999) * (t < START[3] - 0.2 || t > START[4] - 0.1 ? 0 : 1) : 0;
  s.editing = smooth(START[3] + 3, START[3] + 5, t) * (1 - smooth(START[4] - 3, START[4] - 1.6, t));
  s.lamp = smooth(START[5] + 1.5, START[5] + 5, t); s.auroraFrom = START[6]; s.auroraLen = LEN[6] + LEN[7];
  return s;
}

// ---- the loop
let film = null, last = performance.now(), clock = 0, lastNow = "", lastCh = -1, slow = 0, frames = 0, smoothT = 0;
const ins = scenes.map((s) => $(".in", s)), lyr = $$("#lyrics li"), track = $("#track");
const opac = (i, t) => { const e = t - START[i], l = LEN[i]; return (i ? smooth(1.0, 3.0, e) : 1) * (i < LEN.length - 1 ? 1 - smooth(l - 2.6, l - 1.1, e) : 1); };
function ui(t) {
  const c = chapterAt(t), key = fmt(t) + c + lang;
  segB.forEach((b, i) => (b.style.width = clamp((t - START[i]) / LEN[i]) * 100 + "%")); const x = xOf(t); knob.style.transform = `translateX(${x}px)`;
  if (key !== lastNow) { lastNow = key; $("#now time").textContent = `${fmt(t)} / ${fmt(TOTAL)}`; $("#now span").textContent = NAMES[c][+(lang === "ja")]; bar.setAttribute("aria-valuenow", Math.round(t)); bar.setAttribute("aria-valuetext", `${fmt(t)} ${NAMES[c][+(lang === "ja")]}`); }
  if (c !== lastCh) { lastCh = c; segI.forEach((e, i) => e.classList.toggle("at", i === c)); $$("#panel [data-i]").forEach((b, i) => b.classList.toggle("at", i === c)); }
  if (!body.classList.contains("flat")) ins.forEach((n, i) => { const o = opac(i, t); n.style.opacity = o; n.style.visibility = o < 0.01 && !n.contains(document.activeElement) ? "hidden" : ""; scenes[i].classList.toggle("live", o > 0.5); });
  if (c === 4) { const li = clamp(Math.floor((t - START[4] - 2.5) / 3.6), -1, 3); lyr.forEach((l, i) => { l.className = i === li ? "on" : i < li ? "was" : ""; }); }
  if (c === 3) $(".cells i").style.left = clamp((t - START[3]) / LEN[3]) * 99.6 + "%";
}
function loop(now) {
  requestAnimationFrame(loop);
  const dt = Math.min(0.1, (now - last) / 1000); last = now; clock += dt;
  if (tween) { const k = clamp((now - tween.t0) / tween.d), e = 1 - Math.pow(1 - k, 3); scrollTo(0, tween.a + (tween.b - tween.a) * e); acc = scrollY; if (k >= 1) tween = null; }
  else if (playing && !drag && !document.hidden) { if (Math.abs(acc - scrollY) > 60) acc = scrollY; acc += (dt * rate * span) / TOTAL; if (acc >= span) { acc = span; play(false); } scrollTo(0, acc); }
  const t = playing ? clamp((acc / span) * TOTAL, 0, TOTAL) : timeNow(), past = scrollY > span + innerHeight * 0.55;
  if (past !== mini) { mini = past; body.classList.toggle("past", past); body.classList.toggle("mini", past); miniT = START[1]; showPanel(false); if (playing) play(false); film && size(); }
  if (!mini) closed && ((closed = false), body.classList.remove("nomini"));
  // The picture follows the scroll with a little weight.
  smoothT = still || Math.abs(t - smoothT) > 30 ? t : smoothT + (t - smoothT) * (1 - Math.exp(-dt * 11));
  ui(past ? TOTAL : t);
  sound.night = smoothT > START[5]; sound.tick(clock);
  if (!film?.plates[0].tex || document.hidden || (mini && closed)) return;
  intro = Math.min(1, intro + dt / 1.8);
  if (mini) miniT = still ? miniT : (miniT + dt) % TOTAL;
  const ft = mini ? miniT : smoothT, r = knob.getBoundingClientRect(), s = stateAt(ft, still ? 0 : clock, { x: (r.left + r.width / 2) / innerWidth, y: (r.top + r.height / 2) / innerHeight });
  s.intro = still ? 1 : 1 - Math.pow(1 - intro, 3);
  if (mini) s.scrim = 0;
  film.mouse.x += (mx - film.mouse.x) * Math.min(1, dt * 3); film.mouse.y += (my - film.mouse.y) * Math.min(1, dt * 3);
  if (chapterAt(smoothT) !== 2 && film.open >= 0) film.open = -1;
  body.classList.toggle("theater", film.open >= 0);
  film.draw(s, dt);
  knob.style.opacity = !mini && (s.hero > 0.02 || s.finale > 0.02) ? 0 : 1;
  const k = film.track, on = k && !mini && film.edit.mode; track.style.opacity = on ? s.editing : 0;
  if (on) { track.style.width = k.hw * 2 * innerWidth + "px"; track.style.height = k.hh * 2 * innerHeight + "px"; track.style.transform = `translate(${(k.x - k.hw) * innerWidth}px,${(k.y - k.hh) * innerHeight}px)`; }
  // Slow machines get fewer pixels.
  if (!still && !params.has("fixed")) { frames++; slow += dt; if (frames === 50) { const f = slow / 50; if (f > 1 / 38 && film.quality > 0.5) { film.quality = Math.max(0.5, film.quality * 0.82); size(); } frames = slow = 0; } }
}
sound.onNote = (strong) => { if (film && !still && chapterAt(smoothT) === 4) { const a = Math.random(); film.ring((a - 0.35) * 2.2, 3.2 + Math.random() * 4 + (strong ? 0 : 2)); } };

let mx = 0, my = 0;
addEventListener("pointermove", (e) => {
  if (e.pointerType !== "mouse" || !film) return; mx = (e.clientX / innerWidth) * 2 - 1; my = (e.clientY / innerHeight) * 2 - 1;
  const free = !e.target.closest("button,a,input,#player,#panel"), x = e.clientX / innerWidth, y = e.clientY / innerHeight; film.hover = free && !mini ? film.hitCard(x, y) : -1;
  body.style.cursor = !mini && free && (film.hover >= 0 || film.hitLeaf(x, y)) ? "pointer" : "";
}, { passive: true });
addEventListener("click", (e) => {
  if (!film || mini || e.target.closest("button,a,input,label,#player,#panel,dialog,#strip")) return; const x = e.clientX / innerWidth, y = e.clientY / innerHeight;
  if (film.hitLeaf(x, y)) return play(true); const c = film.hitCard(x, y); if (c >= 0) { film.open = film.open === c ? -1 : c; if (playing) play(false); }
});
function size() { const c = $("#stage"); if (mini) film.resize(c.clientWidth, c.clientHeight, Math.min(devicePixelRatio, 2)); else film.resize(innerWidth, c.clientHeight); }
let lw = 0; const layout = () => { const t = lw ? timeNow() : 0, was = lw && lw !== innerWidth && !mini; measure(); if (was) scrollTo(0, (t / TOTAL) * span); lw = innerWidth; const r = bar.getBoundingClientRect(); bw = r.width; bl = r.left; film && size(); };
addEventListener("resize", () => { if (innerWidth === lw && matchMedia("(pointer:coarse)").matches) return; layout(); });

setLang(lang); layout();
const hash = location.hash.slice(1); const at = scenes.findIndex((s) => s.id === hash); if (at > 0) { const go = () => seek(START[at] + 6, false); go(); addEventListener("load", () => setTimeout(go, 60)); } // after the browser's own jump to the anchor
if (params.has("t")) seek(+params.get("t"), false);
const lite = matchMedia("(pointer:coarse)").matches || innerWidth < 820;
function flat() { body.classList.add("flat"); film = null; const P = [0, 1, 2, 3, 4, 5, 6, 6]; scenes.forEach((s, i) => { $(".in", s).style.cssText = ""; s.style.backgroundImage = `url(img/${PLATES[P[i]].id}-1280.webp)`; }); measure(); }
try {
  film = new Film($("#film"), { lite, still }); film.setTags(TAGS); size();
  $("#film").addEventListener("webglcontextlost", (e) => { e.preventDefault(); flat(); });
  smoothT = timeNow();
  film.load("img/", lite || innerWidth * devicePixelRatio < 1500 ? 1920 : 2560).then(async ({ rest }) => { body.classList.add("ready"); await rest; body.dataset.loaded = 1; }).catch((e) => { console.error(e); flat(); });
} catch (e) { console.error(e); flat(); }
if (params.has("fixed")) window.vuna = { film, stateAt, size, START, LEN, TOTAL, stop: () => (window.vunaStop = true) };
else requestAnimationFrame(loop);
if (params.has("fixed")) window.vuna.step = (t, c, W, H) => { scrollTo(0, (t / TOTAL) * span); clock = c; smoothT = t; ui(t); const r = knob.getBoundingClientRect(); intro = 1; const s = stateAt(t, c, { x: (r.left + r.width / 2) / innerWidth, y: (r.top + r.height / 2) / innerHeight }); s.intro = 1; film.draw(s, 5); knob.style.opacity = s.hero > 0.02 || s.finale > 0.02 ? 0 : 1; const k = film.track; track.style.opacity = k && film.edit.mode ? s.editing : 0; if (k) { track.style.width = k.hw * 2 * innerWidth + "px"; track.style.height = k.hh * 2 * innerHeight + "px"; track.style.transform = `translate(${(k.x - k.hw) * innerWidth}px,${(k.y - k.hh) * innerHeight}px)`; } };
