//! Whole takes on the fake backend, in real time (a few hundred milliseconds each).
//!
//! Timing. The fake device stamps its blocks with their due times (a device clock), so a late
//! thread does not move the take; what can still flake on a loaded machine (a Windows CI runner
//! wakes sleeping threads 15 ms late by default) are the asserts that `start` returns before the
//! first beep (the count-in's lead is 250 ms for that), that nothing was dropped, and the stall
//! test's deadline (`STALL` plus 2 s). If one flakes there, lengthen the margin, not the rule.

use std::time::{Duration, Instant};

use crate::fake::{FakeBackend, FakeInput, FakeOutput};
use crate::wav::read_mono16;
use crate::*;

fn quick_count_in() -> CountIn {
    CountIn {
        beats: 3,
        interval: Duration::from_millis(60),
        // Long enough for the asserts that start() returns before the first beep, on a busy
        // CI machine too.
        lead: Duration::from_millis(250),
        beep: Beep {
            duration: Duration::from_millis(20),
            ..Beep::default()
        },
        last_beep_hz: None,
    }
}

fn request(dir: &std::path::Path) -> TakeRequest {
    TakeRequest {
        count_in: quick_count_in(),
        ..TakeRequest::new(dir.join("take.wav"))
    }
}

fn sleep_until(t: Instant) {
    if let Some(d) = t.checked_duration_since(Instant::now()) {
        std::thread::sleep(d);
    }
}

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn a_take_at_44_1_khz_stereo_becomes_48_khz_mono_from_the_record_start() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend {
        input: FakeInput {
            rate: 44_100,
            channels: 2,
            block: 441,
            latency: Some(Duration::from_millis(7)),
            ..FakeInput::default()
        },
        ..FakeBackend::default()
    };
    let rec = Recorder::new(backend);
    let take = rec.start(request(dir.path())).unwrap();
    let tl = take.timeline().clone();
    assert!(tl.audible);
    assert_eq!(tl.beats.len(), 3);
    assert_eq!(tl.beats[1] - tl.beats[0], Duration::from_millis(60));
    assert_eq!(tl.record_start - tl.beats[2], Duration::from_millis(60));
    assert!(
        tl.beats[0] > Instant::now(),
        "start returns before the first beep"
    );
    assert_eq!(take.state(), TakeState::CountingIn);
    assert_eq!(take.input_format().sample_rate, 44_100);

    sleep_until(tl.record_start + Duration::from_millis(400));
    assert_eq!(take.state(), TakeState::Recording);
    assert!(take.level().take_peak() > 0.4);
    let s = take.stop().unwrap();

    // The first sample is the first one captured at or after the record start.
    assert!(s.start >= tl.record_start);
    assert!(
        s.start - tl.record_start
            <= Duration::from_secs_f64(1.0 / 44_100.0) + Duration::from_micros(1)
    );
    assert_eq!(s.input_latency, Duration::from_millis(7));
    assert!(!s.latency_estimated);
    assert_eq!((s.sample_rate, s.device_rate), (48_000, 44_100));
    assert!(s.duration >= Duration::from_millis(350), "{:?}", s.duration);
    assert_eq!(s.dropped_frames, 0);
    assert!(!s.silent);
    assert!((s.max_peak - 0.5).abs() < 0.01);

    let bytes = std::fs::read(&s.path).unwrap();
    let (rate, samples) = read_mono16(&bytes).unwrap();
    assert_eq!(rate, 48_000);
    assert_eq!(samples.len() as u64, s.frames);
    // A 440 Hz tone at half scale.
    let mid = &samples[samples.len() / 4..samples.len() * 3 / 4];
    let crossings = mid.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
    let hz = crossings as f64 * 48_000.0 / mid.len() as f64;
    assert!((hz - 440.0).abs() < 10.0, "{hz}");
    let peak = mid.iter().map(|v| v.unsigned_abs()).max().unwrap();
    assert!((16_000..=16_500).contains(&peak), "{peak}");
    // No temporary file is left.
    assert_eq!(names(dir.path()), ["take.wav"]);
}

#[test]
fn at_48_khz_the_file_holds_the_device_samples_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let input = FakeInput::default();
    let rec = Recorder::new(FakeBackend {
        input: input.clone(),
        ..FakeBackend::default()
    });
    let take = rec.start(request(dir.path())).unwrap();
    let epoch = take.epoch();
    sleep_until(take.timeline().record_start + Duration::from_millis(200));
    let s = take.stop().unwrap();
    let (_, samples) = read_mono16(&std::fs::read(&s.path).unwrap()).unwrap();
    // The fake delivers its blocks on a schedule, so the device frame of the first sample is
    // not known here; find it by matching the tone, then check every sample.
    let first = (0..48_000u64)
        .find(|f| (0..64).all(|i| samples[i] == wav::to_i16(input.sample(f + i as u64))))
        .expect("the tone lines up with some frame");
    assert!(
        samples
            .iter()
            .enumerate()
            .all(|(i, v)| *v == wav::to_i16(input.sample(first + i as u64)))
    );
    assert!(s.start > epoch);
}

#[test]
fn the_beeps_are_played_on_their_frames() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend {
        output: Some(FakeOutput {
            rate: 48_000,
            block: 256,
            latency: Duration::from_millis(3),
        }),
        ..FakeBackend::default()
    };
    let played = backend.played.clone();
    let rec = Recorder::new(backend);
    let take = rec.start(request(dir.path())).unwrap();
    let tl = take.timeline().clone();
    sleep_until(tl.record_start + Duration::from_millis(50));
    take.stop().unwrap();
    let played = played.lock().unwrap().clone();
    let beep = quick_count_in().beep.synth(48_000);
    for start in [12_000, 12_000 + 2880, 12_000 + 5760] {
        assert!(played[start - 10..start].iter().all(|s| *s == 0.0));
        assert_eq!(played[start..start + beep.len()], beep[..]);
    }
}

#[test]
fn without_an_output_the_count_in_is_silent_but_timed() {
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(FakeBackend {
        output: None,
        ..FakeBackend::default()
    });
    let before = Instant::now();
    let take = rec.start(request(dir.path())).unwrap();
    let tl = take.timeline().clone();
    assert!(!tl.audible);
    assert!(take.output_error().is_some());
    assert!(tl.record_start >= before + Duration::from_millis(200));
    sleep_until(tl.record_start + Duration::from_millis(100));
    assert!(take.stop().unwrap().frames > 0);
}

#[test]
fn stopping_during_the_count_in_leaves_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(FakeBackend::default());
    let take = rec.start(request(dir.path())).unwrap();
    assert!(matches!(take.stop(), Err(RecordError::StoppedBeforeStart)));
    assert!(names(dir.path()).is_empty());

    let take = rec.start(request(dir.path())).unwrap();
    sleep_until(take.timeline().record_start + Duration::from_millis(50));
    take.cancel();
    assert!(names(dir.path()).is_empty());

    let take = rec.start(request(dir.path())).unwrap();
    drop(take);
    assert!(names(dir.path()).is_empty());
}

#[test]
fn an_existing_file_is_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("take.wav"), b"keep me").unwrap();
    let rec = Recorder::new(FakeBackend::default());
    assert!(matches!(
        rec.start(request(dir.path())),
        Err(RecordError::AlreadyExists(_))
    ));
    assert_eq!(
        std::fs::read(dir.path().join("take.wav")).unwrap(),
        b"keep me"
    );
    assert_eq!(names(dir.path()), ["take.wav"]);
}

#[test]
fn device_errors_reach_the_caller_and_leave_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(FakeBackend {
        input_error: Some(RecordError::PermissionDenied),
        ..FakeBackend::default()
    });
    let err = rec.start(request(dir.path())).err().unwrap();
    assert!(matches!(err, RecordError::PermissionDenied));
    assert!(err.to_string().contains("denied"));

    let rec = Recorder::new(FakeBackend {
        devices: Vec::new(),
        ..FakeBackend::default()
    });
    assert!(rec.input_devices().unwrap().is_empty());
    assert!(matches!(
        rec.start(request(dir.path())),
        Err(RecordError::NoInputDevice)
    ));

    let rec = Recorder::new(FakeBackend::default());
    let req = TakeRequest {
        device: DeviceChoice::Saved {
            id: "usb:3".into(),
            name: "USB Mic".into(),
        },
        ..request(dir.path())
    };
    assert!(matches!(rec.start(req), Err(RecordError::DeviceNotFound(n)) if n == "USB Mic"));
    assert!(names(dir.path()).is_empty());
}

#[test]
fn a_silent_input_is_flagged() {
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(FakeBackend {
        input: FakeInput {
            amplitude: 0.0,
            ..FakeInput::default()
        },
        ..FakeBackend::default()
    });
    let take = rec.start(request(dir.path())).unwrap();
    // The input opened about 0.43 s before the start; half a second of zeros is enough.
    sleep_until(take.timeline().record_start + Duration::from_millis(450));
    assert!(take.level().input_seems_silent());
    assert!(take.stop().unwrap().silent);
}

#[test]
fn no_reported_latency_is_estimated_as_one_block() {
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(FakeBackend {
        input: FakeInput {
            latency: None,
            ..FakeInput::default()
        },
        ..FakeBackend::default()
    });
    let take = rec.start(request(dir.path())).unwrap();
    sleep_until(take.timeline().record_start + Duration::from_millis(50));
    let s = take.stop().unwrap();
    assert!(s.latency_estimated);
    assert_eq!(s.input_latency, Duration::from_millis(10));
}

#[test]
fn the_cue_places_the_take_at_the_range_start() {
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(FakeBackend::default());
    let req = TakeRequest {
        count_in: quick_count_in()
            .lead_for_pre_roll(Duration::from_millis(300), Duration::from_millis(50)),
        ..request(dir.path())
    };
    let take = rec.start(req).unwrap();
    let cue = take.timeline().cue(42.0, 0.3);
    assert!((cue.media_pos - 41.7).abs() < 1e-9);
    assert!(cue.at >= Instant::now(), "the video can still start on cue");
    sleep_until(take.timeline().record_start + Duration::from_millis(50));
    let s = take.stop().unwrap();
    let at = cue.media_time_at(s.start);
    assert!((42.0..42.0 + 1.0 / 48_000.0 + 1e-6).contains(&at), "{at}");
}

#[test]
fn a_take_can_move_to_another_thread() {
    fn send<T: Send>() {}
    send::<Take>();
    send::<TakeSummary>();
}

#[test]
fn a_device_error_during_the_count_in_is_returned() {
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(FakeBackend {
        input: FakeInput {
            fail_after: Some((2, RecordError::DeviceUnavailable)),
            ..FakeInput::default()
        },
        ..FakeBackend::default()
    });
    let take = rec.start(request(dir.path())).unwrap();
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(take.state(), TakeState::Failed);
    assert!(matches!(take.stop(), Err(RecordError::DeviceUnavailable)));
    assert!(names(dir.path()).is_empty());
}

#[test]
fn a_microphone_that_stops_without_a_word_fails_the_take() {
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(FakeBackend {
        input: FakeInput {
            // About 0.45 s: into the take, then nothing.
            stop_after: Some(45),
            ..FakeInput::default()
        },
        ..FakeBackend::default()
    });
    let take = rec.start(request(dir.path())).unwrap();
    let deadline = Instant::now() + STALL + Duration::from_secs(2);
    while take.state() != TakeState::Failed {
        assert!(Instant::now() < deadline, "the stall was not noticed");
        std::thread::sleep(Duration::from_millis(50));
    }
    let summary = take.stop().unwrap();
    assert!(matches!(
        summary.device_error,
        Some(RecordError::DeviceUnavailable)
    ));
    assert!(summary.path.exists(), "what came before is kept");
}

#[test]
fn frames_the_device_lost_become_silence_in_their_place() {
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(FakeBackend {
        input: FakeInput {
            // 100 ms lost about 0.2 s into the take.
            gap: Some((60, 10)),
            ..FakeInput::default()
        },
        ..FakeBackend::default()
    });
    let take = rec.start(request(dir.path())).unwrap();
    sleep_until(take.timeline().record_start + Duration::from_millis(600));
    let s = take.stop().unwrap();
    assert!(
        (4000..=5600).contains(&s.gap_frames),
        "about 4800 frames of silence: {}",
        s.gap_frames
    );
    assert!(s.dropped_frames >= s.gap_frames);
    // The file is as long as the time that passed.
    let (_, samples) = read_mono16(&std::fs::read(&s.path).unwrap()).unwrap();
    assert_eq!(samples.len() as u64, s.frames);
}

#[test]
fn a_taken_name_gets_the_next_one_and_the_output_closes_after_the_beeps() {
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(FakeBackend::default());
    let take = rec.start(request(dir.path())).unwrap();
    assert!(take.timeline().output_latency.is_some());
    sleep_until(take.timeline().record_start + Duration::from_millis(100));
    assert_eq!(take.state(), TakeState::Recording);
    // Someone made the name meanwhile.
    std::fs::write(dir.path().join("take.wav"), b"mine").unwrap();
    let s = take.stop().unwrap();
    assert_eq!(s.path, dir.path().join("take-2.wav"));
    assert_eq!(std::fs::read(dir.path().join("take.wav")).unwrap(), b"mine");
}

#[test]
fn the_meter_reads_what_goes_into_the_file() {
    use crate::level::LevelMeter;
    use crate::ring::{marker_ring, sample_ring};
    let (sp, _sc) = sample_ring(64);
    let (mp, _mc) = marker_ring(4);
    let level = std::sync::Arc::new(LevelMeter::new());
    let epoch = Instant::now();
    // A microphone on input 1, nothing on input 2.
    let block = [0.5f32, 0.0, -0.5, 0.0];
    let mut s = crate::rt::InputSink::new(sp, mp, level.clone(), epoch, Downmix::Average);
    s.prepare(2, 48_000);
    s.push(&block, epoch, None, |x| x);
    assert_eq!(level.take_peak(), 0.25, "the average, as the file has it");
    let (sp, mut sc) = sample_ring(64);
    let (mp, _mc) = marker_ring(4);
    let mut s = crate::rt::InputSink::new(sp, mp, level.clone(), epoch, Downmix::Loudest);
    s.prepare(2, 48_000);
    s.push(&[0.0f32, 0.5, 0.0, -0.5], epoch, None, |x| x);
    assert_eq!(level.take_peak(), 0.5);
    let mut out = Vec::new();
    sc.pop_into(10, &mut out);
    assert_eq!(out, [0.5, -0.5], "the loudest input");
}

#[test]
fn a_take_left_by_a_crash_is_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join(".take-1.wav.vuna-tmp-1-0");
    {
        let f = std::fs::File::create(&p).unwrap();
        let mut w = crate::wav::WavWriter::new(f, FILE_RATE).unwrap();
        w.write(&[0.1; 4800]).unwrap();
    }
    assert_eq!(recover(&p).unwrap(), Duration::from_millis(100));
    assert_eq!(
        read_mono16(&std::fs::read(&p).unwrap()).unwrap().1.len(),
        4800
    );
}
