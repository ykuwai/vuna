//! Parts played faster, and the picture's size and quality, exported with a real ffmpeg on a clip
//! made here with lavfi (a 440 Hz tone under moving test pictures). A test skips itself when
//! ffmpeg is missing.

mod common;

use common::*;
use vuna_videoedit::speed::SpeedRange;
use vuna_videoedit::transition::{Kind, Transition};
use vuna_videoedit::{
    Backend, CancelFlag, ExportOptions, ExportRequest, Precision, Quality, StreamKind,
};

#[test]
fn a_part_played_twice_as_fast_is_half_as_long_with_the_pitch_kept() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "320x180", 12, "mp4", true);
    let out = tempfile::tempdir().unwrap();
    // 12 s, the part from 4 s to 8 s at 2x: 8 s long.
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 12.0)],
        Precision::Fast,
        &[],
        |opt| {
            opt.speeds = vec![SpeedRange {
                start: 4.0,
                end: 8.0,
                factor: 2.0,
            }]
        },
    );
    assert_eq!(case.plan.precision, Precision::Exact);
    assert!(
        (case.plan.duration - 10.0).abs() < 1e-6,
        "{}",
        case.plan.duration
    );
    assert_eq!(case.plan.kept.len(), 3);
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let v = span_of(&case.index, StreamKind::Video);
    let a = span_of(&case.index, StreamKind::Audio);
    assert!((v - 10.0).abs() < 0.1, "picture {v} s");
    assert!((a - v).abs() < 0.1, "sound {a} s, picture {v} s");
    assert_eq!(decode_errors(&ff, &case.result.path), "");
    // The tone is still 440 Hz inside the fast part (4 s to 6 s of the result).
    let x = samples(&ff, &case.result.path);
    let at = |hz: f64, t: f64| amplitude(&x, hz, t, 0.1);
    assert!(at(440.0, 5.0) > 0.1, "{}", at(440.0, 5.0));
    assert!(at(880.0, 5.0) < at(440.0, 5.0) * 0.3);
    // One more frame count check: 12 s at 30 fps, 4 s of it at half the frames.
    let frames = gray_frames(&ff, &case.result.path, &[]).2.len();
    assert!((frames as i64 - 300).abs() <= 3, "{frames} frames");
}

#[test]
fn speed_and_a_transition_make_one_clean_file() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "320x180", 12, "mp4", true);
    let out = tempfile::tempdir().unwrap();
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 4.0), (6.0, 12.0)],
        Precision::Fast,
        &[],
        |opt| {
            opt.transition = Some(Transition::new(Kind::Fade, 0.5));
            opt.speeds = vec![SpeedRange {
                start: 8.0,
                end: 12.0,
                factor: 4.0,
            }];
        },
    );
    // 4 s + 2 s + 4 s at 4x = 7 s, minus the one real join of 0.5 s.
    assert!(
        (case.plan.duration - 6.5).abs() < 1e-6,
        "{}",
        case.plan.duration
    );
    assert_eq!(case.plan.joins.iter().flatten().count(), 1);
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    assert_eq!(decode_errors(&ff, &case.result.path), "");
    let v = span_of(&case.index, StreamKind::Video);
    assert!((v - 6.5).abs() < 0.1, "picture {v} s");
}

fn export_options(ff: &vuna_videoedit::Ffmpeg, src: &std::path::Path, o: ExportOptions) -> Case {
    let index = probe(ff, src);
    let options = vuna_videoedit::PlanOptions {
        precision: Precision::Exact,
        ..Default::default()
    };
    let plan = vuna_videoedit::plan_with_masks(&index, &[(0.0, 5.0)], &options, &[]).unwrap();
    let out = tempfile::tempdir().unwrap();
    let request = ExportRequest {
        source: src.to_path_buf(),
        index,
        plan: plan.clone(),
        dest_dir: Some(out.path().to_path_buf()),
        dest_name: None,
        temps: Default::default(),
    };
    let result = ff
        .export_with(&request, &o, &mut |_| {}, &CancelFlag::new())
        .unwrap();
    let kept = out.keep();
    let _ = kept;
    let index = index_of(ff, &result.path);
    Case {
        plan,
        result,
        index,
    }
}

#[test]
fn a_height_scales_the_picture_down_and_a_lower_quality_makes_a_smaller_file() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 6, "mp4", true);
    let high = export_options(
        &ff,
        &src,
        ExportOptions {
            quality: Quality::High,
            ..Default::default()
        },
    );
    let small = export_options(
        &ff,
        &src,
        ExportOptions {
            quality: Quality::Small,
            max_height: 180,
            ..Default::default()
        },
    );
    let size = |c: &Case| std::fs::metadata(&c.result.path).unwrap().len();
    assert!(
        size(&small) < size(&high),
        "{} against {}",
        size(&small),
        size(&high)
    );
    let v = |c: &Case| {
        let i = c.index.main_video().unwrap();
        (
            c.index.streams[i].width.unwrap(),
            c.index.streams[i].height.unwrap(),
        )
    };
    assert_eq!(v(&high), (640, 360));
    assert_eq!(v(&small), (320, 180));
    // A height larger than the picture leaves it as it is.
    let same = export_options(
        &ff,
        &src,
        ExportOptions {
            max_height: 1080,
            ..Default::default()
        },
    );
    assert_eq!(v(&same), (640, 360));
    assert_eq!(decode_errors(&ff, &small.result.path), "");
}
