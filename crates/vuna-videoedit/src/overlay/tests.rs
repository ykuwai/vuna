use super::*;
use crate::edl::EditList;
use crate::sidecar::{EditState, Sidecar};

fn media(audio: bool) -> OverlayMedia {
    OverlayMedia {
        width: 886,
        height: 1920,
        rotation: 0.0,
        duration: 30.0,
        start: 0.0,
        has_audio: audio,
        audio_offset: 0.0,
    }
}

fn overlay(at: f64, audio: bool) -> OverlayClip {
    let m = media(audio);
    OverlayClip::new(
        "/rec/screen.mov",
        m,
        at,
        30.0,
        default_rect(16.0 / 9.0, m.aspect()),
    )
}

#[test]
fn a_new_overlay_sits_in_the_bottom_right_corner_in_its_own_proportions() {
    // A 16:9 picture and a wide overlay: 35 % of the width.
    let r = default_rect(16.0 / 9.0, 16.0 / 9.0);
    assert!((r.w - DEFAULT_WIDTH).abs() < 1e-9);
    assert!(
        (r.h - DEFAULT_WIDTH).abs() < 1e-9,
        "same proportions: {r:?}"
    );
    assert!((r.x + r.w - (1.0 - MARGIN)).abs() < 1e-9);
    // The same number of pixels of margin under it as beside it.
    let px = |f: f64, size: f64| f * size;
    let right = px(1.0 - r.x - r.w, 1920.0);
    let below = px(1.0 - r.y - r.h, 1080.0);
    assert!((right - below).abs() < 0.5, "{right} {below}");
    // A tall phone recording would not fit at 35 %: it takes most of the height instead.
    let tall = default_rect(16.0 / 9.0, 886.0 / 1920.0);
    assert!(tall.h < 1.0 && tall.h > 0.85, "{tall:?}");
    let shown = (tall.w * 1920.0) / (tall.h * 1080.0);
    assert!(
        (shown - 886.0 / 1920.0).abs() < 1e-6,
        "its own proportions: {shown}"
    );
    // The other corners and the fixed places.
    let tl = preset_rect(Preset::TopLeft, 16.0 / 9.0, 1.0);
    assert!((tl.x - MARGIN).abs() < 1e-9 && tl.y > 0.0);
    assert_eq!(
        preset_rect(Preset::Full, 1.0, 3.0),
        Rect::new(0.0, 0.0, 1.0, 1.0)
    );
    assert_eq!(
        preset_rect(Preset::RightHalf, 1.0, 3.0),
        Rect::new(0.5, 0.0, 0.5, 1.0)
    );
    assert_eq!(Preset::from_code(4), Some(Preset::BottomLeft));
    assert_eq!(Preset::from_code(9), None);
}

#[test]
fn an_overlays_sound_is_a_mixed_clip_that_follows_it() {
    let mut l = Layers::default();
    let id = add(&mut l, overlay(5.0, true), true);
    let o = get(&l.overlays, id).unwrap().clone();
    let cid = o.audio.expect("linked");
    let c = l.audio.clip(cid).unwrap();
    assert_eq!(
        c.mode,
        ClipMode::Mix,
        "added to the original, never replacing it"
    );
    assert_eq!((c.at, c.source_in, c.source_out), (5.0, 0.0, 30.0));
    assert!(l.audio.track(c.track).is_some());
    // Moved: the sound goes with it.
    assert!(move_to(&mut l, id, 8.0));
    assert_eq!(l.audio.clip(cid).unwrap().at, 8.0);
    assert_eq!(get(&l.overlays, id).unwrap().keyframes[0].t, 8.0);
    // Trimmed at both ends.
    assert!(trim(&mut l, id, 10.0, 20.0));
    let o = get(&l.overlays, id).unwrap();
    assert_eq!((o.at, o.source_in, o.source_out), (10.0, 2.0, 12.0));
    let c = l.audio.clip(cid).unwrap();
    assert_eq!((c.at, c.source_in, c.source_out), (10.0, 2.0, 12.0));
    // Trims stay inside the file.
    assert!(trim(&mut l, id, -50.0, 500.0));
    assert_eq!(get(&l.overlays, id).unwrap().source_out, 30.0);
    assert_eq!(get(&l.overlays, id).unwrap().source_in, 0.0);
    assert_eq!(get(&l.overlays, id).unwrap().at, 8.0);
    // Sound off and on again.
    assert!(set_sound(&mut l, id, false));
    assert!(l.audio.clips.is_empty());
    assert!(!set_sound(&mut l, id, false));
    assert!(set_sound(&mut l, id, true));
    assert_eq!(l.audio.clips.len(), 1);
    // Removed: its sound goes with it.
    assert!(remove(&mut l, id));
    assert!(l.overlays.is_empty() && l.audio.clips.is_empty());
}

#[test]
fn a_file_without_sound_or_with_a_late_sound() {
    let mut l = Layers::default();
    let id = add(&mut l, overlay(5.0, false), true);
    assert!(get(&l.overlays, id).unwrap().audio.is_none());
    assert!(!set_sound(&mut l, id, true));
    // Its sound starts 0.5 s into the file: the clip starts 0.5 s later on the timeline.
    let mut o = overlay(2.0, true);
    o.media.audio_offset = 0.5;
    let id = add(&mut l, o, true);
    let cid = get(&l.overlays, id).unwrap().audio.unwrap();
    let c = l.audio.clip(cid).unwrap();
    assert_eq!((c.at, c.source_in, c.source_out), (2.5, 0.0, 29.5));
    // Trimmed past that point, both start at the same moment again.
    let end = get(&l.overlays, id).unwrap().end();
    trim(&mut l, id, 4.0, end);
    let c = l.audio.clip(cid).unwrap();
    assert_eq!((c.at, c.source_in), (4.0, 1.5));
}

#[test]
fn a_deleted_sound_clip_only_unlinks() {
    let mut l = Layers::default();
    let id = add(&mut l, overlay(5.0, true), true);
    let cid = get(&l.overlays, id).unwrap().audio.unwrap();
    l.audio.remove(cid);
    assert!(!has_sound(get(&l.overlays, id).unwrap(), &l.audio));
    assert!(drop_dead_links(&mut l.overlays, &l.audio));
    assert!(!drop_dead_links(&mut l.overlays, &l.audio));
    // Moving it does not bring anything back.
    assert!(move_to(&mut l, id, 7.0));
    assert!(l.audio.clips.is_empty());
}

#[test]
fn overlays_at_the_same_time_go_on_lanes_above_each_other() {
    let mut l = Layers::default();
    let a = add(&mut l, overlay(0.0, false), false);
    let b = add(&mut l, overlay(10.0, false), false);
    let c = add(&mut l, overlay(40.0, false), false);
    assert_eq!(get(&l.overlays, a).unwrap().lane, 0);
    assert_eq!(get(&l.overlays, b).unwrap().lane, 1);
    assert_eq!(
        get(&l.overlays, c).unwrap().lane,
        0,
        "after the first, lane 0 is free"
    );
    assert_eq!(lane::lane_count(&l.overlays), 2);
    // Drawn lowest lane first.
    let order: Vec<u64> = drawing_order(&l.overlays).iter().map(|o| o.id).collect();
    assert_eq!(order, vec![a, c, b]);
    get_mut(&mut l.overlays, a).unwrap().lane = 3;
    assert_eq!(drawing_order(&l.overlays).last().unwrap().id, a);
    assert!((picture_end(&l.overlays) - 70.0).abs() < 1e-9);
}

#[test]
fn still_or_moving() {
    let mut o = overlay(5.0, false);
    o.id = 1;
    let r0 = o.rect_at(5.0);
    let elsewhere = Rect::new(0.1, 0.1, 0.2, 0.2);
    // Without motion a drag at another moment moves it all along.
    assert!(o.set_rect(9.0, elsewhere, 0.01));
    assert_eq!(o.keyframes.len(), 1);
    assert_eq!(o.rect_at(5.0), elsewhere.clamped());
    assert!(!o.moves());
    // With motion it is a keyframe there.
    o.motion = true;
    o.keyframes = vec![MaskKey::at(5.0, r0)];
    assert!(o.set_rect(9.0, elsewhere, 0.01));
    assert_eq!(o.keyframes.len(), 2);
    assert!(o.moves());
    let mid = o.rect_at(7.0);
    assert!((mid.x - (r0.x + elsewhere.x) / 2.0).abs() < 1e-9);
    // Switched off again, the first place is where it stays.
    o.motion = false;
    assert_eq!(o.rect_at(9.0), r0.clamped());
}

#[test]
fn overlays_are_remembered_with_unknown_items_and_fields_kept() {
    let mut e = EditList::new(60.0);
    assert!(e.edit(|l| {
        add(l, overlay(5.0, true), true);
        true
    }));
    let sc = Sidecar::new(&e, EditState::Editing);
    let mut v = serde_json::to_value(&sc).unwrap();
    assert_eq!(v[KEY]["version"], 1);
    let items = v[KEY]["items"].as_array_mut().unwrap();
    items[0]["glow"] = Value::from(3);
    items.push(serde_json::json!({"id": 9, "kind": "hologram"}));
    let back: Sidecar = serde_json::from_value(v).unwrap();
    let list = back.edit_list().unwrap();
    assert_eq!(list.overlays().len(), 1);
    assert_eq!(list.overlays()[0].extra["glow"], 3);
    assert_eq!(list.audio().clips.len(), 1, "its sound came back too");
    // Written again: the field and the item this build does not know survive.
    let again = serde_json::to_value(back.updated(&list, EditState::Editing)).unwrap();
    let items = again[KEY]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["glow"], 3);
    assert_eq!(items[1]["kind"], "hologram");
    // None left: the key goes (the unknown item keeps it).
    let mut none = list.clone();
    none.edit(|l| {
        let id = l.overlays[0].id;
        remove(l, id)
    });
    let v = serde_json::to_value(back.updated(&none, EditState::Editing)).unwrap();
    assert_eq!(v[KEY]["items"].as_array().unwrap().len(), 1);
    let fresh = serde_json::to_value(Sidecar::new(&none, EditState::Editing)).unwrap();
    assert!(fresh.get(KEY).is_none());
}

#[test]
fn a_strange_value_under_the_key_breaks_nothing() {
    let text = r#"{"duration": 10.0, "segments": [{"start": 0.0, "end": 10.0, "kept": true}],
        "overlays": [{"gain": 2}]}"#;
    let sc: Sidecar = serde_json::from_str(text).unwrap();
    let e = sc.edit_list().unwrap();
    assert!(e.overlays().is_empty());
    let v = serde_json::to_value(sc.updated(&e, EditState::Editing)).unwrap();
    assert_eq!(v[KEY][0]["gain"], 2, "left as it was");
    // A plain value too.
    let mut odd = sc.clone();
    odd.extra
        .insert(KEY.into(), serde_json::Value::String("?".into()));
    let e = odd.edit_list().unwrap();
    assert!(e.overlays().is_empty());
    let v = serde_json::to_value(odd.updated(&e, odd.state)).unwrap();
    assert_eq!(v[KEY], "?");
    // An item that is not valid is kept, not read.
    let text = r#"{"duration": 10.0, "segments": [{"start": 0.0, "end": 10.0, "kept": true}],
        "overlays": {"version": 4, "items": [{"id": 1, "file": "a.mov", "source_in": 0,
            "source_out": 0, "at": 1, "keyframes": []}]}}"#;
    let sc: Sidecar = serde_json::from_str(text).unwrap();
    let e = sc.edit_list().unwrap();
    assert!(e.overlays().is_empty());
    let v = serde_json::to_value(sc.updated(&e, EditState::Editing)).unwrap();
    assert_eq!(v[KEY]["version"], 4);
    assert_eq!(v[KEY]["items"][0]["file"], "a.mov");
}

#[test]
fn an_overlay_is_an_edit_undone_with_its_sound_in_one_step() {
    let mut e = EditList::new(60.0);
    assert!(!e.has_work() && !e.has_changes());
    let mut id = 0;
    e.edit(|l| {
        id = add(l, overlay(5.0, true), true);
        true
    });
    assert!(e.has_work() && e.has_changes());
    e.edit(|l| move_to(l, id, 9.0));
    assert_eq!(e.audio().clips[0].at, 9.0);
    // One undo brings both back.
    assert!(e.undo());
    assert_eq!(e.overlays()[0].at, 5.0);
    assert_eq!(e.audio().clips[0].at, 5.0);
    assert!(e.undo());
    assert!(e.overlays().is_empty() && e.audio().clips.is_empty());
    assert!(!e.has_work());
    assert!(e.redo() && e.redo());
    assert_eq!(e.overlays()[0].at, 9.0);
    // A change that changes nothing is no step.
    let steps = e.undo_steps();
    assert!(!e.edit(|l| move_to(l, id, 9.0)));
    assert_eq!(e.undo_steps(), steps);
}

#[test]
fn an_overlay_past_the_end_gives_the_edit_a_tail() {
    let mut e = EditList::new(60.0);
    e.edit(|l| {
        // 30 s from 50 s: 20 s after the end of the video, with no sound at all.
        add(l, overlay(50.0, false), false);
        true
    });
    assert!((e.tail() - 20.0).abs() < 1e-9);
    assert!((e.output_duration() - 80.0).abs() < 1e-9);
    let sc = Sidecar::new(&e, EditState::Editing);
    assert!((sc.kept_secs() - 80.0).abs() < 1e-9);
}

#[test]
fn images_and_texts_are_remembered_with_their_look_and_old_files_read_as_videos() {
    let rect = Rect::new(0.2, 0.7, 0.6, 0.2);
    let mut img = OverlayClip::image(
        "/pics/logo.png",
        OverlayMedia {
            width: 400,
            height: 300,
            ..OverlayMedia::default()
        },
        3.0,
        5.0,
        rect,
    );
    img.crop = Crop {
        left: 0.1,
        ..Crop::default()
    };
    img.anim.enter = AnimKind::Fade;
    let mut txt = OverlayClip::text(TextSpec::subtitle("字幕\nこんにちは"), 4.0, 2.0, rect);
    txt.file = "/cache/text/abc.png".into();
    txt.media.width = 640;
    txt.media.height = 120;
    txt.anim = Anim {
        enter: AnimKind::Up,
        exit: AnimKind::Fade,
        enter_secs: 0.4,
        exit_secs: 0.6,
    };
    let mut edl = EditList::new(60.0);
    edl.edit(|l| {
        add(l, img.clone(), false);
        add(l, txt.clone(), false);
        true
    });
    let sc = Sidecar::new(&edl, EditState::Editing);
    let back: Sidecar = serde_json::from_str(&serde_json::to_string(&sc).unwrap()).unwrap();
    let list = back.edit_list().unwrap();
    let o = list.overlays();
    assert_eq!(o.len(), 2);
    assert_eq!(o[0].content, Content::Image);
    assert_eq!(o[0].crop.left, 0.1);
    assert_eq!(o[0].anim.enter, AnimKind::Fade);
    assert!(o[0].is_still() && o[0].media.duration == 0.0 && o[0].is_drawable());
    assert_eq!(o[1].content, Content::Text);
    assert_eq!(o[1].text, txt.text);
    assert_eq!(o[1].anim.exit_secs, 0.6);
    // An overlay from before images and texts has none of these fields: a video.
    let old = serde_json::to_value(overlay(1.0, false)).unwrap();
    let text = old.to_string();
    for key in ["content", "text", "crop", "anim"] {
        assert!(
            !text.contains(&format!("\"{key}\":")),
            "{key} is not written for a plain video: {text}"
        );
    }
    let parsed: OverlayClip = serde_json::from_value(old).unwrap();
    assert_eq!(parsed.content, Content::Video);
    assert!(parsed.crop.is_none() && parsed.anim.is_none() && parsed.text.is_none());
    // A kind this build does not know is a video; an unknown animation is none.
    let odd: OverlayClip = serde_json::from_value(serde_json::json!({
        "id": 1, "file": "/a.mp4", "source_in": 0.0, "source_out": 3.0, "at": 0.0,
        "keyframes": [{"t": 0.0, "x": 0.1, "y": 0.1, "w": 0.3, "h": 0.3}],
        "media": {"width": 10, "height": 10},
        "content": "hologram",
        "anim": {"enter": "spin"}
    }))
    .unwrap();
    assert_eq!(odd.content, Content::Video);
    assert_eq!(odd.anim.enter, AnimKind::None);
    assert_eq!(odd.anim.enter_secs, 0.5);
}

#[test]
fn a_crop_keeps_something_and_an_animation_fits_its_overlay() {
    let mut c = Crop {
        left: 0.7,
        right: 0.7,
        top: f64::NAN,
        bottom: 2.0,
    };
    c.normalise();
    assert!(c.left + c.right <= 1.0 - MIN_LEFT + 1e-9);
    assert_eq!(c.top, 0.0);
    assert_eq!(c.bottom, MAX_CROP);
    let (kw, kh) = c.kept();
    assert!(kw >= MIN_LEFT && kh >= MIN_LEFT);
    assert!(Crop::default().is_none() && !c.is_none());
    // The two ends of an animation never overlap, and are not shorter than a tenth of a second.
    let mut a = Anim {
        enter: AnimKind::Fade,
        exit: AnimKind::Zoom,
        enter_secs: 4.0,
        exit_secs: f64::NAN,
    };
    a.normalise(2.0);
    assert!((a.enter_secs - 1.0).abs() < 1e-9, "{a:?}");
    assert!(a.exit_secs >= MIN_ANIM_SECS && a.exit_secs <= 1.0);
    assert!(a.fades() && a.moves());
    assert!(Anim::default().is_none());
    assert_eq!(AnimKind::from_code(AnimKind::Zoom.code()), AnimKind::Zoom);
}

#[test]
fn a_text_without_its_picture_gives_no_tail_and_shows_nothing() {
    let rect = Rect::new(0.2, 0.7, 0.6, 0.2);
    let mut t = OverlayClip::text(TextSpec::title("Hi"), 50.0, 20.0, rect);
    assert!(t.is_valid() && !t.is_drawable());
    assert_eq!(picture_end(std::slice::from_ref(&t)), 0.0);
    t.file = "/cache/t.png".into();
    t.media.width = 100;
    t.media.height = 40;
    assert_eq!(picture_end(std::slice::from_ref(&t)), 70.0);
    // Nothing to see in it: a blank text is not drawn.
    t.text = Some(TextSpec {
        text: "  ".into(),
        ..TextSpec::default()
    });
    assert!(!t.is_drawable());
    assert!(drawing_order(std::slice::from_ref(&t)).is_empty());
}
