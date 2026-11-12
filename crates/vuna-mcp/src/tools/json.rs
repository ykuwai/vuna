//! The JSON the tools answer with.

use crate::{SearchHit, SongHit, TagInfo, TaggedHit};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;
use vuna_core::{
    Bookmark, BrowseTabStatus, Chapter, Clock, MediaId, PhotoStatus, PlayItemKind, PlayItemStatus,
    TabHost, TabStatus, Track, TrackKind,
};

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

/// A photo in a viewer (a tab or the overlay): the file, its place in the list, the zoom, and the
/// slideshow when one is on. Nothing from inside the picture.
pub(super) fn photo_json(photo: &PhotoStatus) -> Value {
    let mut out = json!({
        "kind": if photo.video { "video" } else { "photo" },
        "path": photo.path.display().to_string(),
        "index": photo.index,
        "count": photo.count,
        "zoom": photo.zoom,
    });
    if let Some(show) = &photo.slideshow {
        out["slideshow"] = json!(show);
    }
    out
}

pub(super) fn tab_json(tab: &TabStatus) -> Value {
    if let Some(photo) = &tab.photo {
        let mut out = photo_json(photo);
        out["tab"] = json!(tab.tab);
        out["window"] = json!(tab.window);
        out["active"] = json!(tab.active);
        return out;
    }
    let s = &tab.state;
    let media = s.media.as_ref();
    let duration = media.and_then(|m| m.duration);
    let tracks = |kind| -> Vec<TrackJson<'_>> { s.tracks_of(kind).map(track_json).collect() };
    let mut video = json!({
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
    });
    // Music or spoken audio (D-083): the same fields, the kind, and what the tags say.
    if let Some(audio) = &tab.audio {
        video["kind"] = json!("audio");
        if let Some(artist) = &audio.artist {
            video["artist"] = json!(artist);
        }
        if let Some(album) = &audio.album {
            video["album"] = json!(album);
        }
        video["spoken"] = json!(audio.spoken);
    }
    // A video playing over a page is no tab of the strip; its id still names it for commands.
    match tab.host {
        TabHost::Overlay => video["host"] = json!("overlay"),
        // The music player is no tab of the strip either; its id names it for commands.
        TabHost::Music => video["host"] = json!("music"),
        TabHost::Strip => {}
    }
    // What next / previous and autoplay follow, when the tab was started from a list.
    if let Some(list) = &tab.list {
        video["queue_source"] = json!({
            "kind": list.kind,
            "name": list.name,
            "index": list.index,
            "count": list.count,
        });
    }
    video
}

/// A browse tab (a page), with the photo floating over it when there is one. Only where the
/// photo is in its list: nothing from inside the picture, and never where it was taken.
pub(super) fn browse_tab_json(b: &BrowseTabStatus) -> Value {
    let mut tab = json!({
        "tab": b.tab,
        "window": b.window,
        "kind": "browse",
        "active": b.active,
        "page": b.kind.as_str(),
        "location": b.location,
    });
    if b.selected > 0 {
        tab["selected"] = json!(b.selected);
    }
    if let Some(photo) = &b.overlay_photo {
        tab["overlay_photo"] = photo_json(photo);
    }
    if let Some(item) = &b.play_page {
        tab["play_page"] = play_item_json(item);
    }
    tab
}

/// The item of a play page or of the mini player.
pub(super) fn play_item_json(p: &PlayItemStatus) -> Value {
    json!({
        "kind": match p.kind {
            PlayItemKind::Video => "video",
            PlayItemKind::Photo => "photo",
            PlayItemKind::Audio => "audio",
        },
        "path": p.path.display().to_string(),
        "playing": p.playing,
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

pub(super) fn song_json(h: &SongHit) -> Value {
    let mut out = json!({
        "path": h.path.display().to_string(),
        "title": h.title,
        "spoken": h.spoken,
        "duration": h.duration.map(secs),
        "duration_text": h.duration.map(|d| Clock(d).to_string()),
    });
    if let Some(artist) = &h.artist {
        out["artist"] = json!(artist);
    }
    if let Some(album) = &h.album {
        out["album"] = json!(album);
    }
    out
}

pub(super) fn tag_json(t: &TagInfo) -> Value {
    json!({ "name": t.name, "count": t.count })
}

/// The answer of the tools that read or change the tags of a file.
pub(super) fn file_tags_json(path: &Path, tags: &[TagInfo]) -> Value {
    json!({
        "path": path.display().to_string(),
        "tags": tags.iter().map(tag_json).collect::<Vec<_>>(),
    })
}

pub(super) fn tagged_json(h: &TaggedHit) -> Value {
    json!({
        "path": h.path.display().to_string(),
        "title": h.title,
        "kind": h.kind.as_str(),
        "duration": h.duration.map(secs),
        "duration_text": h.duration.map(|d| Clock(d).to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_core::{PlayerState, SlideshowStatus};

    #[test]
    fn a_photo_tab_says_what_it_shows_and_nothing_from_inside_the_picture() {
        let tab = TabStatus {
            tab: 4,
            window: 1,
            active: true,
            state: PlayerState::default(),
            photo: Some(PhotoStatus {
                path: "/pics/a.jpg".into(),
                index: 2,
                count: 10,
                zoom: 100,
                video: false,
                slideshow: None,
            }),
            audio: None,
            list: None,
            host: vuna_core::TabHost::Strip,
        };
        let json = tab_json(&tab);
        assert_eq!(json["kind"], "photo");
        assert_eq!(json["path"], "/pics/a.jpg");
        assert_eq!(
            (json["index"].as_u64(), json["count"].as_u64()),
            (Some(2), Some(10))
        );
        assert_eq!(json["zoom"], 100);
        // No video fields, and no field at all that could carry where a photo was taken.
        let keys: Vec<&String> = json.as_object().expect("an object").keys().collect();
        assert!(
            keys.iter()
                .all(|k| !k.contains("gps") && !k.contains("location"))
        );
        assert!(json.get("position").is_none());
        assert!(json.get("slideshow").is_none());
        assert_eq!(
            (json["tab"].as_u64(), json["active"].as_bool()),
            (Some(4), Some(true))
        );
        // A slideshow is said as it is, and still nothing about where.
        let mut showing = tab.clone();
        if let Some(p) = showing.photo.as_mut() {
            p.slideshow = Some(SlideshowStatus {
                running: false,
                interval_secs: 8,
                index: 2,
                count: 10,
                shuffle: true,
                looping: false,
            });
        }
        let json = tab_json(&showing);
        let show = &json["slideshow"];
        assert_eq!(show["running"], false);
        assert_eq!(show["interval_secs"], 8);
        assert_eq!(
            (show["shuffle"].as_bool(), show["loop"].as_bool()),
            (Some(true), Some(false))
        );
        assert_eq!(
            (show["index"].as_u64(), show["count"].as_u64()),
            (Some(2), Some(10))
        );
        assert!(
            show.as_object()
                .expect("an object")
                .keys()
                .all(|k| !k.contains("gps") && !k.contains("location"))
        );
        // A video tab is what it was.
        let video = TabStatus { photo: None, ..tab };
        assert_eq!(tab_json(&video)["kind"], "video");
    }

    #[test]
    fn the_photo_over_a_page_says_where_it_is_in_its_list_and_nothing_more() {
        use vuna_core::BrowseKind;
        let tab = BrowseTabStatus {
            tab: 2,
            window: 1,
            active: true,
            kind: BrowseKind::Folder,
            location: "/pics".into(),
            selected: 0,
            play_page: None,
            overlay_photo: Some(PhotoStatus {
                path: "/pics/a.jpg".into(),
                index: 0,
                count: 3,
                zoom: 42,
                video: false,
                slideshow: None,
            }),
        };
        let json = browse_tab_json(&tab);
        assert_eq!(json["location"], "/pics", "the page's folder");
        let photo = json["overlay_photo"].as_object().expect("an object");
        let mut keys: Vec<&str> = photo.keys().map(String::as_str).collect();
        keys.sort_unstable();
        // Exactly these: a new field has to be added here on purpose.
        assert_eq!(keys, ["count", "index", "kind", "path", "zoom"]);
        let text = json.to_string();
        for word in ["gps", "latitude", "longitude", "coordinates", "altitude"] {
            assert!(!text.contains(word), "{word} in {text}");
        }
        let plain = BrowseTabStatus {
            overlay_photo: None,
            ..tab
        };
        assert!(browse_tab_json(&plain).get("overlay_photo").is_none());
    }

    #[test]
    fn an_audio_tab_says_so_with_its_artist_and_album() {
        let mut tab = TabStatus {
            tab: 3,
            window: 1,
            active: true,
            state: PlayerState::default(),
            photo: None,
            audio: Some(vuna_core::AudioStatus {
                artist: Some("Band".into()),
                album: None,
                spoken: false,
            }),
            list: None,
            host: TabHost::Strip,
        };
        let json = tab_json(&tab);
        assert_eq!(json["kind"], "audio");
        assert_eq!(json["artist"], "Band");
        assert!(json.get("album").is_none());
        assert_eq!(json["spoken"], false);
        assert!(json.get("position").is_some(), "the player's fields stay");
        tab.audio = None;
        assert_eq!(tab_json(&tab)["kind"], "video");
        assert!(tab_json(&tab).get("artist").is_none());
    }

    #[test]
    fn a_video_over_a_page_says_where_it_plays() {
        let mut tab = TabStatus {
            tab: 9,
            window: 1,
            active: true,
            state: PlayerState::default(),
            photo: None,
            audio: None,
            list: None,
            host: TabHost::Strip,
        };
        assert!(tab_json(&tab).get("host").is_none());
        tab.host = TabHost::Overlay;
        let json = tab_json(&tab);
        assert_eq!(json["host"], "overlay");
        assert_eq!(json["kind"], "video");
        assert_eq!(json["active"], true);
    }

    #[test]
    fn the_music_player_says_it_is_one() {
        let tab = TabStatus {
            tab: 4,
            window: 1,
            active: true,
            state: PlayerState::default(),
            photo: None,
            audio: Some(vuna_core::AudioStatus {
                artist: Some("Artist".into()),
                album: None,
                spoken: false,
            }),
            list: None,
            host: TabHost::Music,
        };
        let json = tab_json(&tab);
        assert_eq!(json["host"], "music");
        assert_eq!(json["kind"], "audio");
        assert_eq!(json["artist"], "Artist");
        assert_eq!(json["tab"], 4);
    }

    #[test]
    fn a_video_tab_started_from_a_search_names_it() {
        use vuna_core::{ListKind, ListStatus};
        let mut tab = TabStatus {
            tab: 1,
            window: 1,
            active: true,
            state: PlayerState::default(),
            photo: None,
            audio: None,
            list: None,
            host: vuna_core::TabHost::Strip,
        };
        assert!(tab_json(&tab).get("queue_source").is_none());
        tab.list = Some(ListStatus {
            kind: ListKind::Search,
            name: "holiday".into(),
            index: 2,
            count: 7,
        });
        let json = tab_json(&tab);
        assert_eq!(json["queue_source"]["kind"], "search");
        assert_eq!(json["queue_source"]["name"], "holiday");
        assert_eq!(json["queue_source"]["index"], 2);
        assert_eq!(json["queue_source"]["count"], 7);
    }
}
