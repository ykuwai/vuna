//! The assistant's way into the editor (the `edit_*` tools of the MCP server): the same
//! operations as the editor's keys and panels, on the video in front, one step at a time. The
//! video file is never touched; what is exported is a new file, and an export started here moves
//! or trashes nothing and opens nothing (the user did not ask the assistant for that).

use super::sound::FxOf;
use super::*;
use serde_json::{Value, json};
use vuna_videoedit::mask;

/// Runs `op` for the assistant. Called on the UI thread.
pub(crate) fn run(
    app: &mut App,
    tab: Option<TabId>,
    op: &str,
    args: &Value,
) -> Result<Value, String> {
    if op == "open" {
        // A song to trim, named or the music player's: it opens in a tab of its own.
        let song = args
            .get("path")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .or_else(|| {
                (!app.has_media() || app.showing_home)
                    .then(|| app.music_tab().and_then(|t| t.path.clone()))
                    .flatten()
            });
        if let Some(path) = song {
            if !crate::folder::is_audio_file(&path) {
                return Err("`path` is not a song, podcast or audiobook; open a video with open, then call edit_open".into());
            }
            if !path.is_file() {
                return Err(format!("{} is not there", path.display()));
            }
            app.audio_edit_open(&path);
            app.video_edit_sync();
            return Ok(json!({
                "ok": true,
                "note": "the song opens in a tab of its own with its editor; call edit_status until `ready` is true"
            }));
        }
        if app.front_editor().is_some() {
            return Ok(json!({ "ok": true, "note": "the editor is open already" }));
        }
        app.video_edit_toggle();
        app.video_edit_sync();
        return Ok(json!({
            "ok": app.front_editor().is_some(),
            "note": "the editor reads the video first; call edit_status until `ready` is true"
        }));
    }
    let Some(e) = app.front_editor_mut() else {
        return Err("the editor is not open on the video in front; call edit_open first".into());
    };
    if let Some(id) = tab
        && e.tab != id
    {
        return Err(format!("the editor is not open on tab {id}"));
    }
    if op == "status" {
        return Ok(status(e));
    }
    if e.index.is_none() {
        return Err(
            "the editor is still reading the video; call edit_status until `ready` is true".into(),
        );
    }
    if e.exporting() {
        return Err("an export is running; wait for it to end (edit_status)".into());
    }
    // A song is only trimmed: its sound is copied as it is.
    if e.audio
        && matches!(
            op,
            "set_sound" | "transition" | "speed" | "sound_fix" | "add_mask"
        )
    {
        return Err("a song, podcast or audiobook is only cut (edit_cut, edit_keep_only, edit_split) and exported as it is".into());
    }
    let result = match op {
        "cut" => cut(e, args),
        "keep_only" => keep_only(e, args),
        "split" => split(e, args),
        "undo" => Ok(json!({ "ok": e.undo_step() })),
        "redo" => Ok(json!({ "ok": e.redo_step() })),
        "set_sound" => set_sound(e, args),
        "transition" => transition(e, args),
        "speed" => speed(e, args),
        "sound_fix" => sound_fix(e, args),
        "add_mask" => add_mask(e, args),
        "export" => return export(app, args),
        other => Err(format!("unknown editor operation `{other}`")),
    };
    e.pushed.forget();
    app.video_edit_sync();
    result
}

fn time(v: &Value, key: &str) -> Result<f64, String> {
    let t = v
        .get(key)
        .and_then(Value::as_f64)
        .filter(|t| t.is_finite() && *t >= 0.0)
        .ok_or_else(|| format!("`{key}` must be a time in seconds, 0 or more"))?;
    Ok(t)
}

fn ranges(e: &Editor) -> Value {
    e.edl
        .kept_ranges()
        .iter()
        .map(|(a, b)| json!([round(*a), round(*b)]))
        .collect()
}

fn round(t: f64) -> f64 {
    (t * 1000.0).round() / 1000.0
}

fn cut(e: &mut Editor, args: &Value) -> Result<Value, String> {
    let list = args
        .get("ranges")
        .and_then(Value::as_array)
        .ok_or("give `ranges`")?;
    let mut changed = 0;
    for r in list {
        let (a, b) = (time(r, "start")?, time(r, "end")?);
        if b <= a {
            return Err(format!("a range must end after it starts ({a} to {b})"));
        }
        if e.edl.remove_range(a, b).is_some() {
            changed += 1;
        }
    }
    if changed > 0 {
        e.changed();
    }
    Ok(json!({ "ok": true, "ranges_cut": changed, "kept_ranges": ranges(e) }))
}

fn keep_only(e: &mut Editor, args: &Value) -> Result<Value, String> {
    let (a, b) = (time(args, "start")?, time(args, "end")?);
    if b <= a {
        return Err(format!("the part must end after it starts ({a} to {b})"));
    }
    let done = e.edl.keep_range(a, b, false).is_some();
    if done {
        e.changed();
    }
    Ok(json!({ "ok": true, "changed": done, "kept_ranges": ranges(e) }))
}

fn split(e: &mut Editor, args: &Value) -> Result<Value, String> {
    let t = time(args, "time")?;
    let done = e.edl.split(t).is_some();
    if done {
        e.changed();
    }
    Ok(
        json!({ "ok": true, "changed": done, "cut_points": e.edl.cut_points().iter().map(|t| round(*t)).collect::<Vec<_>>() }),
    )
}

/// `original` or a clip's id.
fn target(args: &Value) -> Result<FxOf, String> {
    match args.get("target").and_then(Value::as_str).map(str::trim) {
        Some("original") => Ok(FxOf::Original),
        Some(id) => id
            .parse::<u64>()
            .map(FxOf::Clip)
            .map_err(|_| "`target` is `original` or a clip id (from edit_status)".to_string()),
        None => Err("give `target`: `original` or a clip id".into()),
    }
}

fn set_sound(e: &mut Editor, args: &Value) -> Result<Value, String> {
    let t = target(args)?;
    if let FxOf::Clip(id) = t
        && e.edl.audio().clip(id).is_none()
    {
        return Err(format!("there is no clip {id}"));
    }
    let volume = args.get("volume_db").and_then(Value::as_f64);
    let muted = args.get("muted").and_then(Value::as_bool);
    if let Some(v) = volume
        && !v.is_finite()
    {
        return Err("`volume_db` must be a number".into());
    }
    let secs = |k: &str| args.get(k).and_then(Value::as_f64);
    if let Some(v) = secs("fade_in")
        .into_iter()
        .chain(secs("fade_out"))
        .find(|v| !v.is_finite() || *v < 0.0)
    {
        return Err(format!("a fade must be 0 or more seconds, not {v}"));
    }
    let (fade_in, fade_out) = (secs("fade_in"), secs("fade_out"));
    let done = e.edl.edit_audio(|a| {
        let mut any = false;
        if fade_in.is_some() || fade_out.is_some() {
            let (i, o) = match t {
                FxOf::Original => (a.original.fade_in, a.original.fade_out),
                FxOf::Clip(id) => a.clip(id).map_or((0.0, 0.0), |c| (c.fade_in, c.fade_out)),
            };
            let (i, o) = (fade_in.unwrap_or(i), fade_out.unwrap_or(o));
            any |= match t {
                FxOf::Original => a.set_original_fades(i, o),
                FxOf::Clip(id) => a.set_clip_fades(id, i, o),
            };
        }
        match t {
            FxOf::Original => {
                if let Some(v) = volume {
                    any |= a.set_original_gain(v);
                }
                if let Some(m) = muted {
                    any |= a.set_original_muted(m);
                }
            }
            FxOf::Clip(id) => {
                if let Some(v) = volume {
                    any |= a.set_gain(id, v);
                }
                if let Some(m) = muted {
                    any |= a.set_muted(id, m);
                }
            }
        }
        any
    });
    if done {
        e.changed_keeping_range();
    }
    Ok(json!({ "ok": true, "changed": done }))
}

fn sound_fix(e: &mut Editor, args: &Value) -> Result<Value, String> {
    let t = target(args)?;
    e.mcp_fix(t, args)
}

fn add_mask(e: &mut Editor, args: &Value) -> Result<Value, String> {
    let (start, end) = (time(args, "start")?, time(args, "end")?);
    if end <= start {
        return Err("the mask must end after it starts".into());
    }
    let n = |k: &str| {
        args.get(k)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("`{k}` must be a number between 0 and 1"))
    };
    let (x, y, w, h) = (n("x")?, n("y")?, n("width")?, n("height")?);
    if w <= 0.0 || h <= 0.0 {
        return Err("`width` and `height` must be above 0".into());
    }
    let blur = match args.get("kind").and_then(Value::as_str) {
        None | Some("mosaic") => false,
        Some("blur") => true,
        Some(other) => return Err(format!("`kind` is `mosaic` or `blur`, not `{other}`")),
    };
    let id = e.mcp_add_mask(start, end, mask::Rect::new(x, y, w, h), blur);
    e.changed();
    Ok(json!({ "ok": true, "id": id }))
}

fn export(app: &mut App, args: &Value) -> Result<Value, String> {
    let Some(e) = app.front_editor_mut() else {
        return Err("the editor is not open".into());
    };
    if !e.edl.has_changes() {
        return Err("there is nothing to export: no change was made".into());
    }
    if let Some(name) = args.get("name").and_then(Value::as_str) {
        let name = name.trim();
        if !name.is_empty() {
            e.export.typed = Some(name.to_string());
            e.export.out_name = None;
        }
    }
    // The picture's quality and size: as the arguments say, else as it is.
    let quality = match args.get("quality").and_then(Value::as_str) {
        None | Some("as_is") => 0,
        Some("high") => 1,
        Some("standard") => 2,
        Some("small") => 3,
        Some(other) => {
            return Err(format!(
                "`quality` is as_is, high, standard or small, not `{other}`"
            ));
        }
    };
    let height = args
        .get("max_height")
        .and_then(Value::as_u64)
        .map_or(0, |h| h.min(8640) as u32);
    if height == 1 {
        return Err("`max_height` is a height in pixels such as 1080, 720 or 480".into());
    }
    e.export.quality = quality;
    e.export.height = height;
    e.export.job = super::job::Job::Idle;
    e.pushed.forget();
    // An export the assistant starts leaves the original and the tabs alone.
    e.export.assistant = true;
    e.export.move_to = None;
    e.export.trash = false;
    e.export.open_result = None;
    app.video_edit_export();
    let running = app.front_editor().is_some_and(Editor::exporting);
    let state = app.front_editor().map_or(0, |e| e.export.job.state());
    if running || state == 1 {
        Ok(
            json!({ "ok": true, "note": "the export runs; call edit_status until export.state is done" }),
        )
    } else {
        Err(format!(
            "the export did not start (state {state}); edit_status says why, or the user must look at the export sheet"
        ))
    }
}

fn speed(e: &mut Editor, args: &Value) -> Result<Value, String> {
    let (a, b) = (time(args, "start")?, time(args, "end")?);
    if b <= a {
        return Err(format!("the part must end after it starts ({a} to {b})"));
    }
    let factor = args
        .get("factor")
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite() && *f > 0.0)
        .ok_or(
            "give `factor`: 2 is twice as fast, 0.5 half as fast, 1 puts the part back to normal",
        )?;
    let done = e.edl.set_speed(a, b, factor);
    if done {
        e.changed_keeping_range();
    }
    Ok(json!({
        "ok": true,
        "changed": done,
        "speeds": e.edl.speeds().iter().map(|s| json!({
            "start": round(s.start), "end": round(s.end), "factor": s.factor,
        })).collect::<Vec<_>>(),
        "result_duration": round(e.edl.output_duration()),
    }))
}

fn transition(e: &mut Editor, args: &Value) -> Result<Value, String> {
    use vuna_videoedit::transition::{DEFAULT_SECS, Kind, Transition};
    let id = args
        .get("kind")
        .and_then(Value::as_str)
        .ok_or("give `kind`")?;
    let t = if id == "none" {
        None
    } else {
        let kind = Kind::from_id(id).ok_or_else(|| {
            let all: Vec<&str> = Kind::ALL.iter().map(|k| k.id()).collect();
            format!(
                "unknown `kind` `{id}`; use none or one of {}",
                all.join(", ")
            )
        })?;
        let secs = args
            .get("seconds")
            .and_then(Value::as_f64)
            .or_else(|| e.edl.transition().map(|t| t.secs))
            .unwrap_or(DEFAULT_SECS);
        Some(Transition::new(kind, secs))
    };
    let done = e.edl.set_transition(t);
    if done {
        e.changed_keeping_range();
    }
    Ok(json!({
        "ok": true,
        "changed": done,
        "joins": e.edl.kept_ranges().len().saturating_sub(1),
        "result_duration": round(e.edl.output_duration()),
    }))
}

fn status(e: &Editor) -> Value {
    let a = e.edl.audio();
    let fx = |f: &vuna_videoedit::fx::AudioFx| serde_json::to_value(f).unwrap_or(Value::Null);
    let clips: Vec<Value> = a
        .clips
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "at": round(c.at),
                "length": round(c.len()),
                "volume_db": c.gain_db,
                "muted": c.muted,
                "fade_in": c.fade_in,
                "fade_out": c.fade_out,
                "file": c.file.file_name().map(|n| n.to_string_lossy().into_owned()),
                "fixes": fx(&c.fx),
            })
        })
        .collect();
    let masks: Vec<Value> = e
        .edl
        .masks()
        .iter()
        .map(|m| {
            let r = m.rect_at(m.start);
            json!({
                "id": m.id,
                "kind": match m.kind {
                    mask::MaskKind::Mosaic { .. } => "mosaic",
                    mask::MaskKind::Blur { .. } => "blur",
                    mask::MaskKind::Solid { .. } => "solid",
                    mask::MaskKind::Zoom => "zoom",
                },
                "start": round(m.start),
                "end": round(m.end),
                "rect": [round(r.x), round(r.y), round(r.w), round(r.h)],
            })
        })
        .collect();
    let (state, path, error) = match &e.export.job {
        Job::Idle => ("idle", None, None),
        Job::Running(_) => ("running", None, None),
        Job::Done(r) if r.report.ok() => ("done", Some(r.path.display().to_string()), None),
        Job::Done(r) => (
            "done_with_problems",
            Some(r.path.display().to_string()),
            Some(format!("{:?}", r.report.problems)),
        ),
        Job::Cancelled => ("cancelled", None, None),
        Job::Failed(err) => ("failed", None, Some(err.to_string())),
        Job::MissingClip(name) => (
            "failed",
            None,
            Some(format!("the sound file {name} is missing")),
        ),
        Job::UndrawableMasks(n) => (
            "failed",
            None,
            Some(format!("{n} masks cannot be drawn by this vuna")),
        ),
    };
    json!({
        "open": true,
        "ready": e.index.is_some(),
        "tab": e.tab,
        "path": e.path.display().to_string(),
        "audio": e.audio,
        "duration": round(e.edl.duration()),
        "kept_ranges": ranges(e),
        "kept_duration": round(e.edl.kept_duration()),
        "result_duration": round(e.edl.output_duration()),
        "speeds": e.edl.speeds().iter().map(|s| json!({ "start": round(s.start), "end": round(s.end), "factor": s.factor })).collect::<Vec<_>>(),
        "transition": e.edl.transition().map(|t| json!({ "kind": t.kind.id(), "seconds": t.secs })),
        "cut_points": e.edl.cut_points().iter().map(|t| round(*t)).collect::<Vec<_>>(),
        "has_changes": e.edl.has_changes(),
        "can_undo": e.edl.can_undo(),
        "can_redo": e.edl.can_redo(),
        "sound": {
            "original": {
                "volume_db": a.original.gain_db,
                "muted": a.original.muted,
                "fade_in": a.original.fade_in,
                "fade_out": a.original.fade_out,
                "fixes": fx(&a.original.fx),
            },
            "clips": clips,
        },
        "masks": masks,
        "overlays": e.edl.overlays().len(),
        "export": { "state": state, "path": path, "error": error },
    })
}

#[cfg(test)]
mod tests {
    use super::super::testing::editor;
    use super::*;

    #[test]
    fn a_part_is_sped_up_and_the_result_gets_shorter() {
        let mut e = editor();
        let before = status(&e)["result_duration"].as_f64().unwrap();
        speed(
            &mut e,
            &json!({ "start": 10.0, "end": 20.0, "factor": 2.0 }),
        )
        .unwrap();
        let after = status(&e)["result_duration"].as_f64().unwrap();
        assert!((before - after - 5.0).abs() < 1e-6, "{before} {after}");
        assert_eq!(status(&e)["speeds"].as_array().unwrap().len(), 1);
        assert!(e.edl.has_changes());
        // Put back to normal, it is gone.
        speed(
            &mut e,
            &json!({ "start": 10.0, "end": 20.0, "factor": 1.0 }),
        )
        .unwrap();
        assert!(status(&e)["speeds"].as_array().unwrap().is_empty());
        assert!(speed(&mut e, &json!({ "start": 5.0, "end": 4.0, "factor": 2.0 })).is_err());
        assert!(speed(&mut e, &json!({ "start": 1.0, "end": 4.0 })).is_err());
    }

    #[test]
    fn a_transition_is_set_by_kind_and_length_and_taken_back() {
        let mut e = editor();
        cut(
            &mut e,
            &json!({ "ranges": [{ "start": 10.0, "end": 20.0 }] }),
        )
        .unwrap();
        let r = transition(&mut e, &json!({ "kind": "wipe_left", "seconds": 1.5 })).unwrap();
        assert_eq!(r["joins"], 1);
        assert_eq!(
            status(&e)["transition"],
            json!({ "kind": "wipe_left", "seconds": 1.5 })
        );
        // A kind alone keeps the length.
        transition(&mut e, &json!({ "kind": "fade" })).unwrap();
        assert_eq!(status(&e)["transition"]["seconds"], 1.5);
        assert!(transition(&mut e, &json!({ "kind": "swirl" })).is_err());
        transition(&mut e, &json!({ "kind": "none" })).unwrap();
        assert!(status(&e)["transition"].is_null());
    }

    #[test]
    fn cutting_ranges_changes_the_kept_parts_and_can_be_undone() {
        let mut e = editor();
        let r = cut(
            &mut e,
            &json!({ "ranges": [{ "start": 10.0, "end": 20.0 }, { "start": 30.0, "end": 31.0 }] }),
        )
        .unwrap();
        assert_eq!(r["ranges_cut"], 2);
        assert_eq!(
            r["kept_ranges"],
            json!([[0.0, 10.0], [20.0, 30.0], [31.0, 60.0]])
        );
        assert!(e.undo_step());
        assert_eq!(ranges(&e), json!([[0.0, 10.0], [20.0, 60.0]]));
    }

    #[test]
    fn a_range_that_ends_before_it_starts_is_refused() {
        let mut e = editor();
        assert!(cut(&mut e, &json!({ "ranges": [{ "start": 9.0, "end": 3.0 }] })).is_err());
        assert!(
            cut(
                &mut e,
                &json!({ "ranges": [{ "start": -1.0, "end": 3.0 }] })
            )
            .is_err()
        );
        assert!(cut(&mut e, &json!({})).is_err());
        assert!(!e.edl.has_changes());
    }

    #[test]
    fn keeping_only_a_part_removes_the_rest() {
        let mut e = editor();
        let r = keep_only(&mut e, &json!({ "start": 5.0, "end": 15.0 })).unwrap();
        assert_eq!(r["kept_ranges"], json!([[5.0, 15.0]]));
    }

    #[test]
    fn the_sound_is_set_for_the_original_and_for_a_clip_that_is_there() {
        let mut e = editor();
        let r = set_sound(
            &mut e,
            &json!({ "target": "original", "volume_db": -6.0, "muted": true }),
        )
        .unwrap();
        assert_eq!(r["changed"], true);
        assert_eq!(e.edl.audio().original.gain_db, -6.0);
        assert!(e.edl.audio().original.muted);
        assert!(set_sound(&mut e, &json!({ "target": "7", "volume_db": 1.0 })).is_err());
        assert!(set_sound(&mut e, &json!({ "target": "loud" })).is_err());
        assert!(set_sound(&mut e, &json!({})).is_err());
    }

    #[test]
    fn a_compressor_preset_and_the_off_list_are_applied_in_order() {
        let mut e = editor();
        let t = FxOf::Original;
        e.mcp_fix(
            t,
            &json!({ "compressor": { "preset": "lecture", "makeup_db": 4.0 } }),
        )
        .unwrap();
        let c = e.edl.audio().original.fx.compressor.unwrap();
        assert_eq!((c.ratio, c.makeup_db), (4.0, 4.0));
        e.mcp_fix(t, &json!({ "off": ["compressor"] })).unwrap();
        assert!(e.edl.audio().original.fx.compressor.is_none());
        assert!(
            e.mcp_fix(t, &json!({ "compressor": { "preset": "loud" } }))
                .is_err()
        );
        assert!(e.mcp_fix(t, &json!({ "off": ["hum"] })).is_err());
        assert!(e.mcp_fix(FxOf::Clip(5), &json!({})).is_err());
    }

    #[test]
    fn a_noise_level_given_by_hand_is_kept_when_the_sound_is_read_later() {
        let mut e = editor();
        e.mcp_fix(
            FxOf::Original,
            &json!({ "noise": { "amount_db": 20.0, "floor_db": -40.0 } }),
        )
        .unwrap();
        let n = e.edl.audio().original.fx.denoise.unwrap();
        assert_eq!((n.amount_db, n.floor_db), (20.0, -40.0));
        assert!(!e.sound.fx.waiting[2]);
    }

    #[test]
    fn a_mask_is_made_over_the_rectangle_for_the_stretch() {
        let mut e = editor();
        let r = add_mask(&mut e, &json!({ "start": 2.0, "end": 8.0, "x": 0.1, "y": 0.2, "width": 0.3, "height": 0.2, "kind": "blur" })).unwrap();
        assert_eq!(r["ok"], true);
        let m = &e.edl.masks()[0];
        assert!(matches!(m.kind, mask::MaskKind::Blur { .. }));
        assert_eq!((m.start, m.end), (2.0, 8.0));
        let rect = m.rect_at(3.0);
        assert!((rect.x - 0.1).abs() < 1e-9 && (rect.h - 0.2).abs() < 1e-9);
        assert!(add_mask(&mut e, &json!({ "start": 2.0, "end": 1.0, "x": 0.0, "y": 0.0, "width": 0.1, "height": 0.1 })).is_err());
        assert!(add_mask(&mut e, &json!({ "start": 1.0, "end": 2.0, "x": 0.0, "y": 0.0, "width": 0.0, "height": 0.1 })).is_err());
        assert!(add_mask(&mut e, &json!({ "start": 1.0, "end": 2.0, "x": 0.0, "y": 0.0, "width": 0.1, "height": 0.1, "kind": "paint" })).is_err());
    }

    #[test]
    fn the_status_tells_what_the_assistant_needs() {
        let mut e = editor();
        cut(
            &mut e,
            &json!({ "ranges": [{ "start": 10.0, "end": 20.0 }] }),
        )
        .unwrap();
        let s = status(&e);
        assert_eq!(s["duration"], 60.0);
        assert_eq!(s["has_changes"], true);
        assert_eq!(s["can_undo"], true);
        assert_eq!(s["export"]["state"], "idle");
        assert_eq!(s["sound"]["original"]["volume_db"], 0.0);
        assert!(s["sound"]["clips"].as_array().unwrap().is_empty());
    }
}
