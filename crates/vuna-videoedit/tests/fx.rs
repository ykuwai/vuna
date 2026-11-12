//! The sound fixes with a real ffmpeg: signals made here in Rust (a voice, hiss, a low thump, a
//! flattened peak) go through the filter graphs of [`vuna_videoedit::fx`] and the mix, and what
//! comes out is measured. A test skips itself when ffmpeg is missing.

mod common;

use common::*;
use std::path::{Path, PathBuf};
use vuna_videoedit::fx::{AudioFx, Compressor, Declip, Denoise, FxContext, PopFix, Span};
use vuna_videoedit::plan::preview_mix_to;
use vuna_videoedit::{AudioTimeline, CancelFlag, Ffmpeg};

const SR: usize = 48_000;

fn noise(state: &mut u32) -> f32 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*state >> 8) as f32 / (1u32 << 23) as f32 - 1.0
}

/// `secs` of a voice-like sound (200 Hz and its harmonics) at `amp`, over `hiss`.
fn voice(secs: f64, amp: f32, hiss: f32, seed: u32) -> Vec<f32> {
    let mut st = seed;
    (0..(secs * SR as f64) as usize)
        .map(|i| {
            let t = i as f32 / SR as f32;
            let tone: f32 = (1..=12)
                .map(|h| (2.0 * std::f32::consts::PI * 200.0 * h as f32 * t).sin() / h as f32)
                .sum::<f32>()
                * 0.25;
            amp * tone + hiss * noise(&mut st)
        })
        .collect()
}

/// A 16-bit stereo WAV of `x` (both sides the same).
fn wav(dir: &Path, name: &str, x: &[f32]) -> PathBuf {
    let path = dir.join(name);
    let data: Vec<u8> = x
        .iter()
        .flat_map(|v| {
            let s = (v.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            let b = s.to_le_bytes();
            [b[0], b[1], b[0], b[1]]
        })
        .collect();
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&(SR as u32).to_le_bytes());
    out.extend_from_slice(&(SR as u32 * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(&path, out).unwrap();
    path
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

fn db(v: f64) -> f64 {
    20.0 * v.max(1e-9).log10()
}

/// `fx` run over `file` with ffmpeg directly, as 32-bit float (left side).
fn run_fx(ff: &Ffmpeg, file: &Path, fx: &AudioFx, latency: u32, len: usize) -> Vec<f32> {
    let ctx = FxContext {
        rate: SR as u32,
        channels: 2,
        offset_secs: 0.0,
        denoise_latency: latency,
    };
    let g = fx.graph("src", "out", &ctx, "t").expect("a graph");
    let graph = format!(
        "[0:a]aresample={SR},aformat=sample_fmts=fltp:sample_rates={SR}:channel_layouts=stereo[src];{g}[out]atrim=start=0,asetpts=PTS-STARTPTS,apad=whole_len={len},pan=mono|c0=c0[final]"
    );
    floats(&ffmpeg_out(
        ff,
        &[
            "-i",
            s(file),
            "-filter_complex",
            &graph,
            "-map",
            "[final]",
            "-ar",
            &SR.to_string(),
            "-f",
            "f32le",
            "-",
        ],
    ))
}

fn segment(x: &[f32], from: f64, to: f64) -> &[f32] {
    &x[(from * SR as f64) as usize..(to * SR as f64) as usize]
}

#[test]
fn a_compressor_evens_out_a_loud_and_a_soft_part() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut x = voice(2.0, 0.08, 0.0, 1);
    x.extend(voice(2.0, 0.6, 0.0, 2));
    let f = wav(dir.path(), "v.wav", &x);
    let before = db(rms(segment(&x, 2.5, 3.5))) - db(rms(segment(&x, 0.5, 1.5)));
    let fx = AudioFx {
        compressor: Some(Compressor {
            limiter: false,
            makeup_db: 0.0,
            ..vuna_videoedit::fx::CompressorPreset::Strong.compressor()
        }),
        ..AudioFx::default()
    };
    let y = run_fx(&ff, &f, &fx, 0, x.len());
    assert_eq!(y.len(), x.len());
    let after = db(rms(segment(&y, 2.5, 3.5))) - db(rms(segment(&y, 0.5, 1.5)));
    assert!(
        after < before - 6.0,
        "the gap between loud and soft was {before:.1} dB, is {after:.1} dB"
    );
}

#[test]
fn the_limiter_keeps_the_peaks_under_the_ceiling() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let x = voice(2.0, 3.0, 0.0, 3);
    let f = wav(dir.path(), "loud.wav", &x);
    let fx = AudioFx {
        compressor: Some(Compressor {
            threshold_db: -8.0,
            ratio: 20.0,
            attack_ms: 1.0,
            release_ms: 80.0,
            makeup_db: 0.0,
            limiter: true,
        }),
        ..AudioFx::default()
    };
    let y = run_fx(&ff, &f, &fx, 0, x.len());
    let peak = y.iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!(peak < 0.91, "peak {peak}");
}

#[test]
fn a_plosive_loses_its_low_end_inside_its_span_and_nothing_outside_it() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut x = voice(4.0, 0.3, 0.001, 4);
    // A 70 Hz thump of 80 ms at 2.0 s.
    for i in 0..3840 {
        let env = (std::f32::consts::PI * i as f32 / 3840.0).sin();
        x[2 * SR + i] +=
            0.6 * env * (2.0 * std::f32::consts::PI * 70.0 * i as f32 / SR as f32).sin();
    }
    let f = wav(dir.path(), "pop.wav", &x);
    let fx = AudioFx {
        pops: Some(PopFix {
            spans: vec![Span::new(1.985, 2.095)],
            ..PopFix::default()
        }),
        ..AudioFx::default()
    };
    let y = run_fx(&ff, &f, &fx, 0, x.len());
    assert_eq!(y.len(), x.len());
    // The low end of the span: the energy near 70 Hz (a long window over its peak).
    let low = |v: &[f32]| {
        let w = segment(v, 2.0, 2.08);
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, s) in w.iter().enumerate() {
            let a = 2.0 * std::f64::consts::PI * 70.0 * i as f64 / SR as f64;
            re += f64::from(*s) * a.cos();
            im += f64::from(*s) * a.sin();
        }
        (re * re + im * im).sqrt() / w.len() as f64
    };
    let (a, b) = (db(low(&x)), db(low(&y)));
    assert!(b < a - 15.0, "70 Hz was {a:.1} dB, is {b:.1} dB");
    // Outside the span (and a margin for its soft edges) the sound is exactly the same.
    for (from, to) in [(0.0, 1.95), (2.15, 4.0)] {
        let (p, q) = (segment(&x, from, to), segment(&y, from, to));
        let worst = p.iter().zip(q).fold(0f32, |m, (u, v)| m.max((u - v).abs()));
        assert!(worst < 2e-3, "{from}..{to}: differs by {worst}");
    }
}

#[test]
fn hiss_is_quieter_and_the_sound_stays_where_it_was() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let latency = ff.denoise_latency(SR as u32, &CancelFlag::new());
    assert!(latency > 0 && latency < SR as u32 / 4, "latency {latency}");
    // 1.5 s of hiss at about -42 dBFS, a voice burst from 1.5 s to 2.5 s over it, hiss again.
    let mut x = voice(1.5, 0.0, 0.0125, 5);
    let burst = voice(1.0, 0.3, 0.0125, 6);
    x.extend(burst);
    x.extend(voice(1.5, 0.0, 0.0125, 7));
    let f = wav(dir.path(), "hiss.wav", &x);
    let noise_db = db(rms(segment(&x, 0.2, 1.2)));
    let fx = AudioFx {
        denoise: Some(Denoise {
            amount_db: 20.0,
            floor_db: noise_db - 1.0,
            follow: false,
            sample: None,
        }),
        ..AudioFx::default()
    };
    let y = run_fx(&ff, &f, &fx, latency, x.len());
    let after = db(rms(segment(&y, 0.2, 1.2)));
    assert!(
        after < noise_db - 8.0,
        "hiss {noise_db:.1} dB -> {after:.1} dB"
    );
    // The burst starts where it did (within 3 ms): the onset of the voice's level.
    let onset = |v: &[f32]| {
        let w = SR / 200; // 5 ms
        (0..v.len() - w)
            .step_by(w / 2)
            .find(|&i| rms(&v[i..i + w]) > 0.04)
            .map(|i| i as f64 / SR as f64)
    };
    let (a, b) = (onset(&x).unwrap(), onset(&y).unwrap());
    assert!((a - b).abs() < 0.004, "burst at {a:.4} s, is at {b:.4} s");
}

#[test]
fn a_flattened_peak_is_rebuilt_above_the_flat_top() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    // A voice that was recorded too hot: 1.6 times full scale, clipped.
    let x: Vec<f32> = voice(2.0, 3.0, 0.0, 8)
        .iter()
        .map(|v| v.clamp(-1.0, 1.0))
        .collect();
    let f = wav(dir.path(), "clip.wav", &x);
    let spans: Vec<Span> = {
        let mut s = vuna_videoedit::scan::Scanner::new(SR as u32);
        let frames: Vec<[f32; 2]> = x.iter().map(|v| [*v, *v]).collect();
        s.push(&frames);
        s.finish().unwrap().clipped
    };
    assert!(!spans.is_empty());
    let fx = AudioFx {
        declip: Some(Declip { spans }),
        ..AudioFx::default()
    };
    let y = run_fx(&ff, &f, &fx, 0, x.len());
    let flat = |v: &[f32]| v.iter().filter(|s| s.abs() > 0.99).count();
    let peak = y.iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!(
        peak > 1.02,
        "the peaks are rebuilt above full scale: {peak}"
    );
    assert!(
        flat(&y) < flat(&x),
        "{} flat samples before, {} after",
        flat(&x),
        flat(&y)
    );
}

#[test]
fn the_mix_applies_a_layers_fixes_and_stays_sample_exact() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut x = voice(2.0, 0.08, 0.0, 9);
    x.extend(voice(2.0, 0.6, 0.0, 10));
    let f = wav(dir.path(), "m.wav", &x);
    let index = index_of(&ff, &f);
    let mut t = AudioTimeline::default();
    let plain = {
        let out = dir.path().join("plain.wav");
        ff.render_mix(
            &f,
            &preview_mix_to(&index, &t, 0.0),
            &out,
            &CancelFlag::new(),
            &mut |_| {},
        )
        .unwrap();
        samples(&ff, &out)
    };
    t.set_original_fx(AudioFx {
        compressor: Some(vuna_videoedit::fx::CompressorPreset::Lecture.compressor()),
        denoise: Some(Denoise::default()),
        ..AudioFx::default()
    });
    assert!(t.changes_sound());
    let fixed = {
        let out = dir.path().join("fixed.wav");
        ff.render_mix(
            &f,
            &preview_mix_to(&index, &t, 0.0),
            &out,
            &CancelFlag::new(),
            &mut |_| {},
        )
        .unwrap();
        samples(&ff, &out)
    };
    assert_eq!(plain.len(), fixed.len(), "the mix is as long as it was");
    let gap = |v: &[f32]| db(rms(segment(v, 2.5, 3.5))) - db(rms(segment(v, 0.5, 1.5)));
    assert!(
        gap(&fixed) < gap(&plain) - 4.0,
        "{:.1} -> {:.1}",
        gap(&plain),
        gap(&fixed)
    );
}

#[test]
fn a_clip_with_noise_reduction_stays_where_it_was_put() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    // The video's own sound is silence; the clip is hiss with a voice burst from 1.0 s.
    let silence = vec![0.0f32; 4 * SR];
    let src = wav(dir.path(), "src.wav", &silence);
    let mut c = voice(1.0, 0.0, 0.0125, 11);
    c.extend(voice(1.0, 0.3, 0.0125, 12));
    c.extend(voice(1.0, 0.0, 0.0125, 13));
    let clip_file = wav(dir.path(), "clip.wav", &c);
    let index = index_of(&ff, &src);
    let onset = |v: &[f32]| {
        let w = SR / 200;
        (0..v.len() - w)
            .step_by(w / 2)
            .find(|&i| rms(&v[i..i + w]) > 0.04)
            .map(|i| i as f64 / SR as f64)
    };
    let render = |fx: Option<AudioFx>| {
        let mut t = AudioTimeline::default();
        let mut clip = vuna_videoedit::AudioClip::new(
            &clip_file,
            3.0,
            0.5,
            vuna_videoedit::ClipKind::Imported,
        );
        clip.mode = vuna_videoedit::ClipMode::Mix;
        let id = t.add(clip);
        if let Some(fx) = fx {
            assert!(t.set_clip_fx(id, fx));
        }
        let out = dir.path().join("out.wav");
        ff.render_mix(
            &src,
            &preview_mix_to(&index, &t, 0.0),
            &out,
            &CancelFlag::new(),
            &mut |_| {},
        )
        .unwrap();
        samples(&ff, &out)
    };
    let plain = render(None);
    let fixed = render(Some(AudioFx {
        denoise: Some(Denoise {
            amount_db: 20.0,
            floor_db: -43.0,
            follow: false,
            sample: None,
        }),
        ..AudioFx::default()
    }));
    let (a, b) = (onset(&plain).unwrap(), onset(&fixed).unwrap());
    assert!((a - 1.5).abs() < 0.02, "the burst is at 1.5 s: {a}");
    assert!(
        (a - b).abs() < 0.004,
        "with noise reduction it moved: {a} -> {b}"
    );
}

/// Reads a real file: `VUNA_SCAN_FILE=/path cargo test -p vuna-videoedit --test fx -- --ignored --nocapture`.
#[test]
#[ignore]
fn scan_a_file_given_by_the_environment() {
    let Some(ff) = tools() else { return };
    let Some(path) = std::env::var_os("VUNA_SCAN_FILE") else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    let scan = ff
        .scan_audio(&path, "0:a:0", None, &CancelFlag::new(), &mut |_| {})
        .unwrap()
        .expect("sound");
    eprintln!(
        "seconds {:.1} peak {:.1} dB voice {:.1} dB clipped {:?}\nnoise {:?}\npops {:?}",
        scan.seconds,
        scan.peak_db,
        scan.loud_db,
        scan.clipped,
        scan.noise,
        scan.pops(0.5)
    );
}
