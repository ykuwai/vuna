//! The JSON the tools answer with.

use crate::SearchHit;
use serde::Serialize;
use serde_json::{Value, json};
use vuna_core::{Bookmark, Chapter, Clock, MediaId, TabStatus, Track, TrackKind};

/// Seconds rounded to milliseconds, so the JSON stays short.
pub(super) fn secs(t: f64) -> f64 {
    (t * 1000.0).round() / 1000.0
}

#[derive(Serialize)]
pub(super) struct TrackJson<'a> {
    id: i64,
    language: Option<&'a str>,
    title: Option<&'a str>,
    selected: bool,
    external: bool,
}

pub(super) fn track_json(t: &Track) -> TrackJson<'_> {
    TrackJson {
        id: t.id,
        language: t.language.as_deref(),
        title: t.title.as_deref(),
        selected: t.selected,
        external: t.external,
    }
}

pub(super) fn chapter_json(c: &Chapter) -> Value {
    json!({ "time": secs(c.time), "time_text": Clock(c.time).to_string(), "title": c.title })
}

pub(super) fn tab_json(tab: &TabStatus) -> Value {
    let s = &tab.state;
    let media = s.media.as_ref();
    let duration = media.and_then(|m| m.duration);
    let tracks = |kind| -> Vec<TrackJson<'_>> { s.tracks_of(kind).map(track_json).collect() };
    json!({
        "tab": tab.tab,
        "window": tab.window,
        "kind": "video",
        "active": tab.active,
        "title": media.map(|m| m.title.as_str()),
        "path": media.map(|m| m.path.display().to_string()),
        "media_id": media.and_then(|m| m.id.as_ref()).map(MediaId::as_str),
        "position": secs(s.position),
        "position_text": Clock(s.position).to_string(),
        "duration": duration.map(secs),
        "duration_text": duration.map(|d| Clock(d).to_string()),
        "paused": s.paused,
        "ended": s.eof,
        "speed": s.speed,
        "volume": s.volume,
        "muted": s.muted,
        "subtitles": {
            "visible": s.subtitle_visible,
            "track": s.selected(TrackKind::Subtitle).map(track_json),
        },
        "audio_track": s.selected(TrackKind::Audio).map(track_json),
        "audio_tracks": tracks(TrackKind::Audio),
        "subtitle_tracks": tracks(TrackKind::Subtitle),
        "chapters": s.chapters.iter().map(chapter_json).collect::<Vec<_>>(),
    })
}

pub(super) fn bookmark_json(b: &Bookmark) -> Value {
    json!({
        "id": b.id,
        "time": secs(b.time),
        "time_text": Clock(b.time).to_string(),
        "title": b.title,
        "note": b.note,
    })
}

pub(super) fn hit_json(h: &SearchHit) -> Value {
    json!({
        "path": h.path.display().to_string(),
        "title": h.title,
        "media_id": h.media.as_ref().map(MediaId::as_str),
        "duration": h.duration.map(secs),
        "duration_text": h.duration.map(|d| Clock(d).to_string()),
        "not_interested": h.not_interested,
    })
}
