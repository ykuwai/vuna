//! Transitions at the joins of kept parts, exported with a real ffmpeg on a clip made here with
//! lavfi. A test skips itself when ffmpeg is missing.

mod common;

use common::*;
use vuna_videoedit::transition::{Kind, Transition};
use vuna_videoedit::{Precision, StreamKind};

#[test]
fn every_kind_joins_two_parts_into_a_shorter_clean_file() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "320x180", 6, "mp4", true);
    for kind in Kind::ALL {
        let out = tempfile::tempdir().unwrap();
        let case = export_with(
            &ff,
            &src,
            out.path(),
            &[(0.0, 2.0), (4.0, 6.0)],
            Precision::Fast,
            &[],
            |opt| opt.transition = Some(Transition::new(kind, 0.5)),
        );
        let id = kind.id();
        assert_eq!(case.plan.precision, Precision::Exact, "{id}");
        assert_eq!(case.plan.joins.len(), 1, "{id}");
        assert!((case.plan.duration - 3.5).abs() < 1e-6, "{id}");
        assert!((case.plan.kept[1].out_start - 1.5).abs() < 1e-6, "{id}");
        assert!(
            case.result.report.ok(),
            "{id}: {:?}",
            case.result.report.problems
        );
        let v = span_of(&case.index, StreamKind::Video);
        assert!((v - 3.5).abs() < 0.1, "{id}: picture {v} s");
        let a = span_of(&case.index, StreamKind::Audio);
        assert!((a - v).abs() < 0.1, "{id}: sound {a} s, picture {v} s");
        assert_eq!(decode_errors(&ff, &case.result.path), "", "{id}");
    }
}

#[test]
fn a_part_too_short_for_the_effect_stays_a_cut() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "320x180", 6, "mp4", true);
    let out = tempfile::tempdir().unwrap();
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 2.0), (3.0, 3.1), (4.0, 6.0)],
        Precision::Fast,
        &[],
        |opt| opt.transition = Some(Transition::new(Kind::Fade, 1.0)),
    );
    assert_eq!(case.plan.joins.iter().flatten().count(), 0);
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    assert_eq!(decode_errors(&ff, &case.result.path), "");
}

#[test]
fn one_part_is_not_remade() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "320x180", 6, "mp4", true);
    let out = tempfile::tempdir().unwrap();
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 6.0)],
        Precision::Fast,
        &[],
        |opt| opt.transition = Some(Transition::new(Kind::Fade, 1.0)),
    );
    assert_ne!(case.plan.precision, Precision::Exact);
    assert!(case.plan.joins.is_empty());
}
