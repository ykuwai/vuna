//! The mood of a song, from its tags: two hues, an energy, a seed and a visual style. Pure
//! Rust, no Slint. The same tags always give the same mood, so an album keeps one look.
//!
//! Also the loudness smoother that turns mpv's RMS readings into the `level` the visual draws.

/// Slow clouds of colour (pop, hip hop, ambient, soundtracks, unknown music).
pub const STYLE_AURORA: u8 = 0;
/// Rings spreading from the centre (classical, jazz, blues).
pub const STYLE_RIPPLE: u8 = 1;
/// Motes of light on tilted orbits (electronic, dance, funk, R&B).
pub const STYLE_ORBIT: u8 = 2;
/// Layered waves under a low sun (rock, folk, acoustic, latin, world).
pub const STYLE_TIDE: u8 = 3;
/// One quiet line that moves with a voice (podcasts, audiobooks, talk).
pub const STYLE_VOICE: u8 = 4;
/// How many styles there are; `style` is always below this.
pub const STYLE_COUNT: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mood {
    /// Main hue, degrees 0..360.
    pub hue: f32,
    /// Second hue, degrees 0..360.
    pub hue2: f32,
    /// How lively the picture is, 0..1.
    pub energy: f32,
    /// Places and phases the picture; fits a Slint `int` (31 bits).
    pub seed: i32,
    /// One of the `STYLE_*` constants.
    pub style: u8,
}

/// What a genre word tells us.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Family {
    Spoken,
    Rock,
    Electronic,
    HipHop,
    Classical,
    Jazz,
    Ambient,
    Acoustic,
    Soundtrack,
    Pop,
    Groove,
    World,
}

impl Family {
    /// The family's base energy, its hue range (start, span; wrapping past 360) and the hue
    /// distance to the second hue.
    fn traits(self) -> (f32, (f32, f32), f32, u8) {
        match self {
            // energy, (hue start, span), hue2 offset, style
            Family::Spoken => (0.2, (20.0, 40.0), 160.0, STYLE_VOICE),
            Family::Rock => (0.85, (340.0, 60.0), 50.0, STYLE_TIDE),
            Family::Electronic => (0.8, (260.0, 80.0), 120.0, STYLE_ORBIT),
            Family::HipHop => (0.65, (270.0, 60.0), 90.0, STYLE_AURORA),
            Family::Classical => (0.25, (200.0, 50.0), 160.0, STYLE_RIPPLE),
            Family::Jazz => (0.4, (25.0, 30.0), 165.0, STYLE_RIPPLE),
            Family::Ambient => (0.2, (170.0, 70.0), 60.0, STYLE_AURORA),
            Family::Acoustic => (0.4, (20.0, 40.0), 140.0, STYLE_TIDE),
            Family::Soundtrack => (0.45, (210.0, 90.0), 70.0, STYLE_AURORA),
            Family::Pop => (0.6, (300.0, 120.0), 80.0, STYLE_AURORA),
            Family::Groove => (0.6, (300.0, 60.0), 150.0, STYLE_ORBIT),
            Family::World => (0.55, (40.0, 60.0), 150.0, STYLE_TIDE),
        }
    }
}

/// Genre words, English and Japanese, lowercase. Longer or more specific words come first,
/// since the first match wins ("hard rock" is Rock, "post-rock" would be too).
const GENRE_WORDS: &[(&str, Family)] = &[
    // spoken
    ("podcast", Family::Spoken),
    ("spoken", Family::Spoken),
    ("speech", Family::Spoken),
    ("audiobook", Family::Spoken),
    ("audio book", Family::Spoken),
    ("lecture", Family::Spoken),
    ("talk", Family::Spoken),
    ("radio", Family::Spoken),
    ("comedy", Family::Spoken),
    ("ポッドキャスト", Family::Spoken),
    ("朗読", Family::Spoken),
    ("トーク", Family::Spoken),
    ("講演", Family::Spoken),
    ("講義", Family::Spoken),
    ("ラジオ", Family::Spoken),
    ("落語", Family::Spoken),
    ("オーディオブック", Family::Spoken),
    // electronic (before "dance" and "pop" so "dance pop" lands here)
    ("edm", Family::Electronic),
    ("electro", Family::Electronic),
    ("techno", Family::Electronic),
    ("house", Family::Electronic),
    ("trance", Family::Electronic),
    ("dubstep", Family::Electronic),
    ("drum and bass", Family::Electronic),
    ("drum & bass", Family::Electronic),
    ("dnb", Family::Electronic),
    ("synth", Family::Electronic),
    ("dance", Family::Electronic),
    ("club", Family::Electronic),
    ("エレクトロ", Family::Electronic),
    ("テクノ", Family::Electronic),
    ("ハウス", Family::Electronic),
    ("トランス", Family::Electronic),
    ("ダンス", Family::Electronic),
    ("クラブ", Family::Electronic),
    // rock
    ("metal", Family::Rock),
    ("punk", Family::Rock),
    ("hardcore", Family::Rock),
    ("grunge", Family::Rock),
    ("rock", Family::Rock),
    ("emo", Family::Rock),
    ("メタル", Family::Rock),
    ("パンク", Family::Rock),
    ("ロック", Family::Rock),
    ("ヴィジュアル系", Family::Rock),
    ("v系", Family::Rock),
    // hip hop
    ("hip hop", Family::HipHop),
    ("hip-hop", Family::HipHop),
    ("hiphop", Family::HipHop),
    ("rap", Family::HipHop),
    ("trap", Family::HipHop),
    ("grime", Family::HipHop),
    ("ヒップホップ", Family::HipHop),
    ("ラップ", Family::HipHop),
    // classical
    ("classical", Family::Classical),
    ("classic", Family::Classical),
    ("orchestra", Family::Classical),
    ("symphon", Family::Classical),
    ("chamber", Family::Classical),
    ("baroque", Family::Classical),
    ("opera", Family::Classical),
    ("choral", Family::Classical),
    ("concerto", Family::Classical),
    ("sonata", Family::Classical),
    ("piano", Family::Classical),
    ("クラシック", Family::Classical),
    ("交響", Family::Classical),
    ("管弦", Family::Classical),
    ("室内楽", Family::Classical),
    ("オペラ", Family::Classical),
    ("ピアノ", Family::Classical),
    // jazz and blues
    ("jazz", Family::Jazz),
    ("blues", Family::Jazz),
    ("bossa", Family::Jazz),
    ("swing", Family::Jazz),
    ("lounge", Family::Jazz),
    ("bebop", Family::Jazz),
    ("ジャズ", Family::Jazz),
    ("ブルース", Family::Jazz),
    ("ボサノバ", Family::Jazz),
    // ambient
    ("ambient", Family::Ambient),
    ("chill", Family::Ambient),
    ("lo-fi", Family::Ambient),
    ("lofi", Family::Ambient),
    ("drone", Family::Ambient),
    ("new age", Family::Ambient),
    ("meditation", Family::Ambient),
    ("sleep", Family::Ambient),
    ("relax", Family::Ambient),
    ("nature", Family::Ambient),
    ("アンビエント", Family::Ambient),
    ("ヒーリング", Family::Ambient),
    ("環境音楽", Family::Ambient),
    ("瞑想", Family::Ambient),
    ("睡眠", Family::Ambient),
    ("癒し", Family::Ambient),
    // acoustic
    ("acoustic", Family::Acoustic),
    ("folk", Family::Acoustic),
    ("singer-songwriter", Family::Acoustic),
    ("singer/songwriter", Family::Acoustic),
    ("country", Family::Acoustic),
    ("bluegrass", Family::Acoustic),
    ("unplugged", Family::Acoustic),
    ("アコースティック", Family::Acoustic),
    ("フォーク", Family::Acoustic),
    ("カントリー", Family::Acoustic),
    ("弾き語り", Family::Acoustic),
    // soundtracks
    ("soundtrack", Family::Soundtrack),
    ("score", Family::Soundtrack),
    ("ost", Family::Soundtrack),
    ("film", Family::Soundtrack),
    ("game", Family::Soundtrack),
    ("サウンドトラック", Family::Soundtrack),
    ("サントラ", Family::Soundtrack),
    ("ゲーム音楽", Family::Soundtrack),
    ("劇伴", Family::Soundtrack),
    ("映画音楽", Family::Soundtrack),
    // groove
    ("r&b", Family::Groove),
    ("rnb", Family::Groove),
    ("r and b", Family::Groove),
    ("funk", Family::Groove),
    ("disco", Family::Groove),
    ("soul", Family::Groove),
    ("ファンク", Family::Groove),
    ("ディスコ", Family::Groove),
    ("ソウル", Family::Groove),
    // world
    ("reggae", Family::World),
    ("latin", Family::World),
    ("salsa", Family::World),
    ("afro", Family::World),
    ("world", Family::World),
    ("flamenco", Family::World),
    ("enka", Family::World),
    ("民謡", Family::World),
    ("演歌", Family::World),
    ("ラテン", Family::World),
    ("レゲエ", Family::World),
    ("ワールド", Family::World),
    // pop (last: many genre strings end in "pop")
    ("anison", Family::Pop),
    ("anime", Family::Pop),
    ("idol", Family::Pop),
    ("pop", Family::Pop),
    ("アニソン", Family::Pop),
    ("アニメ", Family::Pop),
    ("アイドル", Family::Pop),
    ("ポップ", Family::Pop),
    ("歌謡", Family::Pop),
    ("ボカロ", Family::Pop),
    ("vocaloid", Family::Pop),
];

/// The family a genre string belongs to, if any word of it is known.
fn family_of(genre: &str) -> Option<Family> {
    let g = genre.trim().to_lowercase();
    if g.is_empty() {
        return None;
    }
    GENRE_WORDS
        .iter()
        .find(|(word, _)| g.contains(word))
        .map(|(_, family)| *family)
}

/// FNV-1a over the strings, so the same tags give the same number on every platform.
fn hash(parts: &[&str]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for b in part.trim().to_lowercase().bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= 0x1f;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Bits `lo..lo+bits` of `h` as a fraction 0..1.
fn frac(h: u64, lo: u32, bits: u32) -> f32 {
    let mask = (1u64 << bits) - 1;
    ((h >> lo) & mask) as f32 / (mask + 1) as f32
}

fn wrap_hue(h: f32) -> f32 {
    let w = h % 360.0;
    if w < 0.0 { w + 360.0 } else { w }
}

impl Mood {
    /// The mood for a track, from its tags. Empty strings are fine. `is_spoken` is what the
    /// file itself says (a podcast feed, an audiobook container): it always wins.
    ///
    /// The album decides the colours (an album has one cover), falling back to the artist and
    /// then the title; the genre decides the character; the year is a small nudge.
    pub fn from_tags(
        title: &str,
        artist: &str,
        album: &str,
        genre: &str,
        year: Option<i32>,
        is_spoken: bool,
    ) -> Mood {
        let key: &str = [album, artist, title]
            .iter()
            .copied()
            .find(|s| !s.trim().is_empty())
            .unwrap_or("");
        let secondary = if key == album { artist } else { "" };
        let h = hash(&[key, secondary]);
        let family = if is_spoken {
            Some(Family::Spoken)
        } else {
            family_of(genre)
        };

        let (energy, (hue_start, hue_span), hue2_offset, style) = match family {
            Some(f) => f.traits(),
            // Unknown: a musical style and the whole hue circle, both from the names.
            None => {
                let styles = [STYLE_AURORA, STYLE_RIPPLE, STYLE_ORBIT, STYLE_TIDE];
                let style = styles[((h >> 40) & 3) as usize];
                (0.5, (0.0, 360.0), 40.0 + 70.0 * frac(h, 44, 8), style)
            }
        };

        let hue = wrap_hue(hue_start + hue_span * frac(h, 0, 16));
        // The second hue leans one way or the other, by the names.
        let sign = if (h >> 20) & 1 == 0 { 1.0 } else { -1.0 };
        let hue2 = wrap_hue(hue + sign * hue2_offset);
        // A little spread within a family, so every album of a genre is not the same, and a
        // nudge from the year: newer music a touch livelier, old recordings a touch calmer.
        let spread = (frac(h, 24, 8) - 0.5) * 0.16;
        let year_nudge = match year {
            Some(y) if y > 0 => ((y - 1990) as f32 / 300.0).clamp(-0.08, 0.08),
            _ => 0.0,
        };
        let energy = if family == Some(Family::Spoken) {
            energy
        } else {
            (energy + spread + year_nudge).clamp(0.05, 1.0)
        };

        Mood {
            hue,
            hue2,
            energy,
            seed: (h & 0x7fff_ffff) as i32,
            style,
        }
    }

    /// Lets measured loudness nudge the energy. `mean_dbfs` is the mean RMS level of the
    /// track in dBFS (about -30 for quiet recordings, -8 for loud modern masters);
    /// `dynamics_db` is its dynamic range in dB (peak minus RMS, or the spread of RMS over
    /// time): a large range, as in classical music, calms the picture a little.
    pub fn with_loudness(self, mean_dbfs: f32, dynamics_db: f32) -> Mood {
        if !mean_dbfs.is_finite() || !dynamics_db.is_finite() {
            return self;
        }
        let loud = ((mean_dbfs + 22.0) / 14.0).clamp(-1.0, 1.0);
        let dynamic = ((dynamics_db - 10.0) / 8.0).clamp(-1.0, 1.0);
        let energy = (self.energy + 0.2 * loud - 0.1 * dynamic).clamp(0.05, 1.0);
        Mood { energy, ..self }
    }
}

/// Turns raw loudness readings into the 0..1 `level` the visual draws: a fast rise and a
/// slow fall, so beats show and the picture never flickers.
///
/// Input is RMS level in dBFS, as mpv's `astats` filter reports it (`-inf` for silence):
/// -50 dBFS and below is 0, -8 dBFS and above is 1, shaped so quiet passages keep some life.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelSmoother {
    /// Seconds to rise about two thirds of the way to a louder reading.
    pub attack: f32,
    /// Seconds to fall about two thirds of the way to a quieter reading.
    pub release: f32,
    value: f32,
}

impl Default for LevelSmoother {
    fn default() -> Self {
        Self::new(0.08, 0.45)
    }
}

impl LevelSmoother {
    pub fn new(attack: f32, release: f32) -> Self {
        LevelSmoother {
            attack: attack.max(1e-3),
            release: release.max(1e-3),
            value: 0.0,
        }
    }

    /// The reading mapped to 0..1 before smoothing.
    pub fn normalize_dbfs(dbfs: f32) -> f32 {
        if dbfs.is_nan() {
            return 0.0;
        }
        let x = ((dbfs + 50.0) / 42.0).clamp(0.0, 1.0);
        x.powf(1.6)
    }

    /// Feeds one reading in dBFS taken `dt` seconds after the last and returns the level.
    pub fn push(&mut self, raw_dbfs: f32, dt: f32) -> f32 {
        let target = Self::normalize_dbfs(raw_dbfs);
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        let tau = if target > self.value {
            self.attack
        } else {
            self.release
        };
        let k = 1.0 - (-dt / tau).exp();
        self.value = (self.value + (target - self.value) * k).clamp(0.0, 1.0);
        self.value
    }

    /// The current level without a new reading.
    pub fn value(&self) -> f32 {
        self.value
    }

    /// Back to silence (a new track).
    pub fn reset(&mut self) {
        self.value = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(m: &Mood) {
        assert!((0.0..360.0).contains(&m.hue), "hue {}", m.hue);
        assert!((0.0..360.0).contains(&m.hue2), "hue2 {}", m.hue2);
        assert!((0.0..=1.0).contains(&m.energy), "energy {}", m.energy);
        assert!(m.style < STYLE_COUNT);
        assert!(m.seed >= 0);
    }

    #[test]
    fn deterministic() {
        let a = Mood::from_tags("Song", "Band", "Album", "Rock", Some(2001), false);
        let b = Mood::from_tags("Song", "Band", "Album", "Rock", Some(2001), false);
        assert_eq!(a, b);
        // Case and surrounding spaces do not change the look.
        let c = Mood::from_tags("song", " band ", "ALBUM", "rock", Some(2001), false);
        assert_eq!(a, c);
        // Two songs of one album share the look.
        let d = Mood::from_tags("Other song", "Band", "Album", "Rock", Some(2001), false);
        assert_eq!(a.seed, d.seed);
        assert_eq!(a.hue, d.hue);
        // Another album looks different.
        let e = Mood::from_tags("Song", "Band", "Second album", "Rock", Some(2001), false);
        assert_ne!(a.seed, e.seed);
    }

    #[test]
    fn ranges() {
        let inputs = [
            ("", "", "", "", None),
            ("タイトル", "アーティスト", "アルバム", "J-Pop", Some(2019)),
            ("x", "y", "z", "Death Metal", Some(1)),
            ("a", "b", "c", "Baroque", Some(1700)),
            ("a", "b", "c", "???", Some(9999)),
            ("a", "b", "c", "Soundtrack", Some(-5)),
        ];
        for (t, ar, al, g, y) in inputs {
            for spoken in [false, true] {
                let m = Mood::from_tags(t, ar, al, g, y, spoken);
                ok(&m);
            }
        }
        // Many unknown albums: every one in range, and the styles are spread out.
        let mut seen = [false; STYLE_COUNT as usize];
        for i in 0..200 {
            let m = Mood::from_tags("t", "artist", &format!("album {i}"), "", None, false);
            ok(&m);
            seen[m.style as usize] = true;
            assert_ne!(
                m.style, STYLE_VOICE,
                "unknown music is never the spoken style"
            );
        }
        assert!(seen[..4].iter().all(|s| *s));
    }

    #[test]
    fn genres_english() {
        let m = |g: &str| Mood::from_tags("t", "a", "al", g, None, false);
        assert_eq!(m("Rock").style, STYLE_TIDE);
        assert!(m("Hard Rock").energy > 0.7);
        assert!(m("Heavy Metal").energy > 0.7);
        assert_eq!(m("EDM").style, STYLE_ORBIT);
        assert_eq!(m("Dance Pop").style, STYLE_ORBIT);
        assert!(m("Techno").energy > 0.65);
        assert_eq!(m("Classical").style, STYLE_RIPPLE);
        assert!(m("Classical").energy < 0.4);
        assert_eq!(m("Jazz").style, STYLE_RIPPLE);
        assert!(m("Jazz").energy < 0.55);
        assert_eq!(m("Ambient").style, STYLE_AURORA);
        assert!(m("Ambient").energy < 0.35);
        assert_eq!(m("Acoustic").style, STYLE_TIDE);
        assert!(m("Acoustic").energy < 0.55);
        assert_eq!(m("Podcast").style, STYLE_VOICE);
        assert_eq!(m("Spoken Word").style, STYLE_VOICE);
        assert!(m("Podcast").energy < 0.3);
        assert_eq!(m("Pop").style, STYLE_AURORA);
        assert_eq!(m("Hip-Hop/Rap").style, STYLE_AURORA);
    }

    #[test]
    fn genres_japanese() {
        let m = |g: &str| Mood::from_tags("t", "a", "al", g, None, false);
        assert_eq!(m("ロック").style, STYLE_TIDE);
        assert!(m("メタル").energy > 0.7);
        assert_eq!(m("クラシック").style, STYLE_RIPPLE);
        assert!(m("クラシック").energy < 0.4);
        assert_eq!(m("ジャズ").style, STYLE_RIPPLE);
        assert_eq!(m("テクノ").style, STYLE_ORBIT);
        assert_eq!(m("ポッドキャスト").style, STYLE_VOICE);
        assert_eq!(m("朗読").style, STYLE_VOICE);
        assert_eq!(m("アンビエント").style, STYLE_AURORA);
        assert_eq!(m("J-ポップ").style, STYLE_AURORA);
        assert_eq!(m("アニソン").style, STYLE_AURORA);
    }

    #[test]
    fn warm_and_cool() {
        // Rock is warm (reds to oranges), classical cool (blues).
        let rock = Mood::from_tags("t", "a", "al", "Rock", None, false);
        assert!(
            rock.hue >= 340.0 || rock.hue <= 40.0,
            "rock hue {}",
            rock.hue
        );
        let classical = Mood::from_tags("t", "a", "al", "Classical", None, false);
        assert!(
            (200.0..=250.0).contains(&classical.hue),
            "classical hue {}",
            classical.hue
        );
        // The two hues are never the same.
        for g in ["Rock", "Jazz", "EDM", "Podcast", ""] {
            let m = Mood::from_tags("t", "a", "al", g, None, false);
            let d = (m.hue - m.hue2).abs();
            assert!(
                d.min(360.0 - d) > 30.0,
                "{g}: hues {} and {}",
                m.hue,
                m.hue2
            );
        }
    }

    #[test]
    fn spoken_flag_wins() {
        let m = Mood::from_tags("Ep. 12", "Host", "Show", "Rock", Some(2024), true);
        assert_eq!(m.style, STYLE_VOICE);
        assert!(m.energy < 0.3);
    }

    #[test]
    fn loudness_nudges_energy() {
        let base = Mood::from_tags("t", "a", "al", "Jazz", None, false);
        let loud = base.with_loudness(-8.0, 6.0);
        let quiet = base.with_loudness(-30.0, 18.0);
        assert!(loud.energy > base.energy);
        assert!(quiet.energy < base.energy);
        ok(&loud);
        ok(&quiet);
        // Only the energy changes, and bad numbers change nothing.
        assert_eq!(
            (loud.hue, loud.hue2, loud.seed, loud.style),
            (base.hue, base.hue2, base.seed, base.style)
        );
        assert_eq!(base.with_loudness(f32::NAN, 1.0), base);
        assert_eq!(base.with_loudness(-10.0, f32::INFINITY), base);
        // Clamped at the ends.
        let m = Mood {
            energy: 0.98,
            ..base
        }
        .with_loudness(0.0, 0.0);
        assert!(m.energy <= 1.0);
        let m = Mood {
            energy: 0.06,
            ..base
        }
        .with_loudness(-80.0, 40.0);
        assert!(m.energy >= 0.05);
    }

    #[test]
    fn smoother_rises_fast_and_falls_slow() {
        let mut s = LevelSmoother::default();
        assert_eq!(s.value(), 0.0);
        // Silence stays at zero.
        assert_eq!(s.push(f32::NEG_INFINITY, 0.05), 0.0);
        assert_eq!(s.push(-90.0, 0.05), 0.0);
        // A loud reading: most of the way up within two readings at 20 Hz.
        let up1 = s.push(-8.0, 0.05);
        let up2 = s.push(-8.0, 0.05);
        assert!(up1 > 0.4, "{up1}");
        assert!(up2 > up1);
        assert!(up2 > 0.7, "{up2}");
        // Holding loud converges to 1.
        for _ in 0..40 {
            s.push(-6.0, 0.05);
        }
        assert!(s.value() > 0.97);
        // Then silence: the fall is slower than the rise was.
        let down1 = s.push(-90.0, 0.05);
        assert!(down1 > 0.8, "{down1}");
        assert!(
            1.0 - down1 < up1,
            "fall per step {} should be less than rise {}",
            1.0 - down1,
            up1
        );
        for _ in 0..60 {
            s.push(-90.0, 0.05);
        }
        assert!(s.value() < 0.02);
    }

    #[test]
    fn smoother_stays_in_range() {
        let mut s = LevelSmoother::new(0.05, 0.3);
        for (db, dt) in [
            (20.0, 0.05),
            (-200.0, 0.05),
            (0.0, 10.0),
            (-100.0, 100.0),
            (-20.0, 0.0),
            (f32::NAN, 0.05),
            (-10.0, f32::NAN),
        ] {
            let v = s.push(db, dt);
            assert!((0.0..=1.0).contains(&v), "{db} dB over {dt} s gave {v}");
        }
        // A zero dt changes nothing.
        let before = s.value();
        assert_eq!(s.push(0.0, 0.0), before);
        s.reset();
        assert_eq!(s.value(), 0.0);
        // Quiet passages keep some life, loud ones saturate.
        assert!(LevelSmoother::normalize_dbfs(-30.0) > 0.1);
        assert!(LevelSmoother::normalize_dbfs(-30.0) < 0.5);
        assert_eq!(LevelSmoother::normalize_dbfs(-8.0), 1.0);
        assert_eq!(LevelSmoother::normalize_dbfs(-50.0), 0.0);
    }
}
