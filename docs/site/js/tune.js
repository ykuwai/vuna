// A quiet tune made on the spot, so that the page needs no recording: soft chords, plucked notes
// and a low pulse. Every record has its own key, speed and pattern.
const CHORDS = [[0, 7, 14, 16], [-4, 3, 10, 15], [-9, 3, 7, 14], [-2, 5, 12, 14]], SCALE = [0, 3, 5, 7, 10, 12, 15, 17];

export default class Tune {
  constructor() { this.on = false; }
  _open() {
    const a = (this.ctx = new (window.AudioContext || window.webkitAudioContext)());
    this.out = a.createGain(); this.out.gain.value = 0; const press = a.createDynamicsCompressor(); this.ear = a.createAnalyser(); this.ear.fftSize = 512; this.ear.smoothingTimeConstant = 0.72; this.data = new Uint8Array(this.ear.frequencyBinCount);
    // A room: noise that dies away.
    const room = a.createConvolver(), len = a.sampleRate * 2.6, buf = a.createBuffer(2, len, a.sampleRate); for (let c = 0; c < 2; c++) { const d = buf.getChannelData(c); for (let i = 0; i < len; i++) d[i] = (Math.random() * 2 - 1) * (1 - i / len) ** 2.6; } room.buffer = buf;
    this.wet = a.createGain(); this.wet.gain.value = 0.5; this.bus = a.createGain(); this.bus.connect(press); this.bus.connect(this.wet).connect(room).connect(press); press.connect(this.ear); this.ear.connect(this.out).connect(a.destination);
  }
  _note(type, hz, t, long, loud, cut, soft = 0.005) {
    const a = this.ctx, o = a.createOscillator(), g = a.createGain(), f = a.createBiquadFilter(); o.type = type; o.frequency.value = hz; f.type = "lowpass"; f.frequency.setValueAtTime(cut, t); f.frequency.exponentialRampToValueAtTime(Math.max(120, cut * 0.35), t + long);
    g.gain.setValueAtTime(0.0001, t); g.gain.linearRampToValueAtTime(loud, t + soft); g.gain.exponentialRampToValueAtTime(0.0001, t + long); o.connect(f).connect(g).connect(this.bus); o.start(t); o.stop(t + long + 0.05); return o;
  }
  _step(n, t) {
    const r = this.root, bar = Math.floor(n / 16), ch = CHORDS[(bar + this.song) % 4], hz = (s) => r * 2 ** (s / 12), i = n % 16;
    if (i === 0) for (const s of ch) for (const d of [-4, 5]) this._note("sawtooth", hz(s), t, this.beat * 17, 0.028, 1100, this.beat * 3).detune.value = d;
    if (i % 8 === 0) this._note("sine", hz(ch[0] - 12), t, this.beat * 6, 0.32, 400);
    if (i % 4 === 0) { const o = this._note("sine", 120, t, 0.22, 0.38, 900); o.frequency.exponentialRampToValueAtTime(42, t + 0.12); }
    if (i % 4 === 2) this._note("square", 5200 + this.rnd() * 900, t, 0.04, 0.012, 9000);
    if (this.rnd() < [0.8, 0.35, 0.6, 0.45][i % 4]) this._note("triangle", hz(12 + SCALE[Math.floor(this.rnd() * 8)] + (this.rnd() < 0.2 ? 12 : 0)), t, 0.9, 0.13, 3600);
  }
  play(on, song = 0) {
    try { if (on && !this.ctx) this._open(); } catch { return; }
    if (!this.ctx) return; const a = this.ctx, now = a.currentTime; clearInterval(this.timer); this.out.gain.cancelScheduledValues(now); this.out.gain.setTargetAtTime(on ? 0.55 : 0, now, on ? 0.08 : 0.12); this.on = on;
    if (!on) { clearTimeout(this.rest); this.rest = setTimeout(() => !this.on && a.suspend(), 900); return; }
    a.resume(); let seed = 7 + song * 131; this.rnd = () => (seed = (seed * 16807) % 2147483647) / 2147483647; this.song = song; this.root = 110 * 2 ** ([0, 3, -2, 5, 1, -4, 2, 7, -1][song] / 12); this.beat = 60 / [84, 92, 72, 88, 80, 68, 100, 96, 76][song] / 4;
    let n = 0, t = now + 0.08; const ahead = () => { while (t < a.currentTime + 0.25) { this._step(n++, Math.max(t, a.currentTime)); t += this.beat; } }; ahead(); this.timer = setInterval(ahead, 60);
  }
  levels() { if (!this.on) return null; this.ear.getByteFrequencyData(this.data); return this.data; }
}
