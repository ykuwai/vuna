use super::*;
use crate::edl::EditList;
use crate::sidecar::EditState;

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
    let mut list = Vec::new();
    let mut audio = AudioTimeline::default();
    let id = add(&mut list, &mut audio, overlay(5.0, true), true);
    let o = get(&list, id).unwrap().clone();
    let cid = o.audio.expect("linked");
    let c = audio.clip(cid).unwrap();
    assert_eq!(
        c.mode,
        ClipMode::Mix,
        "added to the original, never replacing it"
    );
    assert_eq!((c.at, c.source_in, c.source_out), (5.0, 0.0, 30.0));
    assert!(audio.track(c.track).is_some());
    // Moved: the sound goes with it.
    assert!(move_to(&mut list, &mut audio, id, 8.0));
    assert_eq!(audio.clip(cid).unwrap().at, 8.0);
    assert_eq!(get(&list, id).unwrap().keyframes[0].t, 8.0);
    // Trimmed at both ends.
    assert!(trim_start(&mut list, &mut audio, id, 10.0));
    assert!(trim_end(&mut list, &mut audio, id, 20.0));
    let o = get(&list, id).unwrap();
    assert_eq!((o.at, o.source_in, o.source_out), (10.0, 2.0, 12.0));
    let c = audio.clip(cid).unwrap();
    assert_eq!((c.at, c.source_in, c.source_out), (10.0, 2.0, 12.0));
    // Trims stay inside the file.
    assert!(trim_end(&mut list, &mut audio, id, 500.0));
    assert_eq!(get(&list, id).unwrap().source_out, 30.0);
    assert!(trim_start(&mut list, &mut audio, id, -50.0));
    assert_eq!(get(&list, id).unwrap().source_in, 0.0);
    assert_eq!(get(&list, id).unwrap().at, 8.0);
    // Sound off and on again.
    assert!(set_sound(&mut list, &mut audio, id, false));
    assert!(audio.clips.is_empty());
    assert!(!set_sound(&mut list, &mut audio, id, false));
    assert!(set_sound(&mut list, &mut audio, id, true));
    assert_eq!(audio.clips.len(), 1);
    // Removed: its sound goes with it.
    assert!(remove(&mut list, &mut audio, id));
    assert!(list.is_empty() && audio.clips.is_empty());
}

#[test]
fn a_file_without_sound_or_with_a_late_sound() {
    let mut list = Vec::new();
    let mut audio = AudioTimeline::default();
    let id = add(&mut list, &mut audio, overlay(5.0, false), true);
    assert!(get(&list, id).unwrap().audio.is_none());
    assert!(!set_sound(&mut list, &mut audio, id, true));
    // Its sound starts 0.5 s into the file: the clip starts 0.5 s later on the timeline.
    let mut o = overlay(2.0, true);
    o.media.audio_offset = 0.5;
    let id = add(&mut list, &mut audio, o, true);
    let cid = get(&list, id).unwrap().audio.unwrap();
    let c = audio.clip(cid).unwrap();
    assert_eq!((c.at, c.source_in, c.source_out), (2.5, 0.0, 29.5));
    // Trimmed past that point, both start at the same moment again.
    trim_start(&mut list, &mut audio, id, 4.0);
    let c = audio.clip(cid).unwrap();
    assert_eq!((c.at, c.source_in), (4.0, 1.5));
}

#[test]
fn a_deleted_sound_clip_only_unlinks() {
    let mut list = Vec::new();
    let mut audio = AudioTimeline::default();
    let id = add(&mut list, &mut audio, overlay(5.0, true), true);
    let cid = get(&list, id).unwrap().audio.unwrap();
    audio.remove(cid);
    assert!(!has_sound(get(&list, id).unwrap(), &audio));
    assert!(drop_dead_links(&mut list, &audio));
    assert!(!drop_dead_links(&mut list, &audio));
    // Moving it does not bring anything back.
    assert!(move_to(&mut list, &mut audio, id, 7.0));
    assert!(audio.clips.is_empty());
}

#[test]
fn overlays_at_the_same_time_go_on_lanes_above_each_other() {
    let mut list = Vec::new();
    let mut audio = AudioTimeline::default();
    let a = add(&mut list, &mut audio, overlay(0.0, false), false);
    let b = add(&mut list, &mut audio, overlay(10.0, false), false);
    let c = add(&mut list, &mut audio, overlay(40.0, false), false);
    assert_eq!(get(&list, a).unwrap().lane, 0);
    assert_eq!(get(&list, b).unwrap().lane, 1);
    assert_eq!(
        get(&list, c).unwrap().lane,
        0,
        "after the first, lane 0 is free"
    );
    assert_eq!(lane_count(&list), 2);
    // Drawn lowest lane first.
    let order: Vec<u64> = drawing_order(&list).iter().map(|o| o.id).collect();
    assert_eq!(order, vec![a, c, b]);
    assert!(set_lane(&mut list, a, 3));
    assert!(!set_lane(&mut list, a, 3));
    assert_eq!(drawing_order(&list).last().unwrap().id, a);
    assert_eq!(free_lane(&list, 0.0, 5.0, None), 0);
    assert_eq!(free_lane(&list, 0.0, 5.0, Some(a)), 0);
    assert_eq!(next_id(&list), 4);
    assert!((picture_end(&list) - 70.0).abs() < 1e-9);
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
    assert!(e.edit_overlays(|ov, audio| {
        add(ov, audio, overlay(5.0, true), true);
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
    none.edit_overlays(|ov, audio| {
        let id = ov[0].id;
        remove(ov, audio, id)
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
    e.edit_overlays(|ov, audio| {
        id = add(ov, audio, overlay(5.0, true), true);
        true
    });
    assert!(e.has_work() && e.has_changes());
    e.edit_overlays(|ov, audio| move_to(ov, audio, id, 9.0));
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
    assert!(!e.edit_overlays(|ov, audio| move_to(ov, audio, id, 9.0)));
    assert_eq!(e.undo_steps(), steps);
}

#[test]
fn an_overlay_past_the_end_gives_the_edit_a_tail() {
    let mut e = EditList::new(60.0);
    e.edit_overlays(|ov, audio| {
        // 30 s from 50 s: 20 s after the end of the video, with no sound at all.
        add(ov, audio, overlay(50.0, false), false);
        true
    });
    assert!((e.tail() - 20.0).abs() < 1e-9);
    assert!((e.output_duration() - 80.0).abs() < 1e-9);
    let sc = Sidecar::new(&e, EditState::Editing);
    assert!((sc.kept_secs() - 80.0).abs() < 1e-9);
}
