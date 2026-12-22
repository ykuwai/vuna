// A small generative piece. Its clock always runs, so the rings on the water keep time
// even while the sound is off.
const CHORDS = { day: [[50, 57, 62, 66, 69, 73], [47, 54, 62, 66, 69, 74], [43, 55, 59, 62, 66, 71], [45, 57, 61, 64, 69, 71]], night: [[45, 52, 57, 60, 64, 71], [41, 53, 57, 60, 64, 67], [48, 55, 60, 64, 67, 71], [43, 55, 59, 62, 64, 69]] };
const hz = (m) => 440 * Math.pow(2, (m - 69) / 12);
export class Sound {
  constructor() { this.on = false; this.next = 0; this.step = 0; this.night = false; this.onNote = null; }
  toggle(v = !this.on) {
    this.on = v;
    if (v && !this.ctx) this._build();
    if (this.ctx) { this.ctx.resume(); this.out.gain.setTargetAtTime(v ? 0.55 : 0, this.ctx.currentTime, 0.4); }
    return v;
  }
  _build() {
    const c = this.ctx = new (window.AudioContext || window.webkitAudioContext)();
    this.out = c.createGain(); this.out.gain.value = 0; this.out.connect(c.destination);
    const len = c.sampleRate * 3.6, ir = c.createBuffer(2, len, c.sampleRate);
    for (let ch = 0; ch < 2; ch++) { const d = ir.getChannelData(ch); for (let i = 0; i < len; i++) d[i] = (Math.random() * 2 - 1) * Math.pow(1 - i / len, 2.8); }
    this.rev = c.createConvolver(); this.rev.buffer = ir; const wet = c.createGain(); wet.gain.value = 0.55; this.rev.connect(wet).connect(this.out);
    this.dry = c.createGain(); this.dry.gain.value = 0.7; this.dry.connect(this.out); this.dry.connect(this.rev);
  }
  _voice(m, dur, vol, type, cut) {
    const c = this.ctx, t = c.currentTime + 0.03, o = c.createOscillator(), g = c.createGain(), f = c.createBiquadFilter();
    o.type = type; o.frequency.value = hz(m); o.detune.value = Math.random() * 8 - 4; f.type = "lowpass"; f.frequency.value = cut;
    const att = dur > 3 ? 1.4 : 0.012; g.gain.setValueAtTime(0, t); g.gain.linearRampToValueAtTime(vol, t + att); g.gain.exponentialRampToValueAtTime(0.0005, t + dur);
    o.connect(f).connect(g).connect(this.dry); o.start(t); o.stop(t + dur + 0.1);
  }
  tick(now) {
    if (now < this.next) return; if (now - this.next > 1) this.next = now; this.next += 0.42;
    const set = CHORDS[this.night ? "night" : "day"], ch = set[Math.floor(this.step / 12) % 4], s = this.step % 12; this.step++;
    const hit = [0, 2, 3, 5, 7, 8, 10].includes(s), strong = s % 6 === 0;
    if (hit) this.onNote?.(strong);
    if (!this.on || !this.ctx) return;
    if (s === 0) { for (const m of ch.slice(0, 4)) this._voice(m, 7, 0.05, "triangle", 900); this._voice(ch[0] - 12, 6, 0.09, "sine", 400); }
    if (hit) { const m = ch[2 + ((this.step * 7) % 4)] + 12; this._voice(m, 2.6, 0.09, "sine", 3200); this._voice(m + 12, 1.1, 0.018, "sine", 5000); }
  }
}
