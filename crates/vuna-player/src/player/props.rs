//! Turning mpv's property values into [`PlayerState`]: pure functions, no mpv needed.

use libmpv2::events::PropertyData;
use serde::Deserialize;
use std::path::Path;
use vuna_core::{Chapter, MediaInfo, PlayerState, Track, TrackKind};

pub(super) fn apply_property(st: &mut PlayerState, name: &str, value: PropertyData<'_>) {
    use PropertyData::*;
    /// The current media entry, created on first use.
    fn m(st: &mut PlayerState) -> &mut MediaInfo {
        st.media.get_or_insert_with(|| MediaInfo {
            path: Default::default(),
            title: String::new(),
            duration: None,
            id: None,
            width: None,
            height: None,
        })
    }
    match (name, value) {
        ("time-pos", Double(v)) => st.position = v,
        ("duration", Double(v)) => m(st).duration = Some(v),
        ("pause", Flag(v)) => st.paused = v,
        ("speed", Double(v)) => st.speed = v,
        ("volume", Double(v)) => st.volume = v,
        ("mute", Flag(v)) => st.muted = v,
        ("sub-visibility", Flag(v)) => st.subtitle_visible = v,
        ("eof-reached", Flag(v)) => st.eof = v,
        ("track-list", Str(json)) => st.tracks = parse_tracks(json),
        ("chapter-list", Str(json)) => st.chapters = parse_chapters(json),
        ("media-title", Str(v)) => m(st).title = v.to_owned(),
        ("path", Str(v)) => m(st).path = Path::new(v).to_path_buf(),
        ("dwidth", Int64(v)) => m(st).width = u32::try_from(v).ok(),
        ("dheight", Int64(v)) => m(st).height = u32::try_from(v).ok(),
        // A property became unavailable (e.g. no file loaded).
        ("time-pos", _) => st.position = 0.0,
        ("duration", _) => {
            if let Some(media) = st.media.as_mut() {
                media.duration = None
            }
        }
        _ => {}
    }
}

#[derive(Deserialize)]
struct RawTrack {
    id: i64,
    #[serde(rename = "type")]
    kind: String,
    title: Option<String>,
    lang: Option<String>,
    codec: Option<String>,
    #[serde(default)]
    external: bool,
    #[serde(default)]
    selected: bool,
}

/// mpv returns node properties such as `track-list` as JSON when asked for a string.
fn parse_tracks(json: &str) -> Vec<Track> {
    let raw: Vec<RawTrack> = serde_json::from_str(json).unwrap_or_default();
    raw.into_iter()
        .filter_map(|t| {
            let kind = match t.kind.as_str() {
                "video" => TrackKind::Video,
                "audio" => TrackKind::Audio,
                "sub" => TrackKind::Subtitle,
                _ => return None,
            };
            Some(Track {
                id: t.id,
                kind,
                title: t.title,
                language: t.lang,
                codec: t.codec,
                external: t.external,
                selected: t.selected,
            })
        })
        .collect()
}

fn parse_chapters(json: &str) -> Vec<Chapter> {
    #[derive(Deserialize)]
    struct RawChapter {
        time: f64,
        title: Option<String>,
    }
    let mut chapters: Vec<Chapter> = serde_json::from_str::<Vec<RawChapter>>(json)
        .unwrap_or_default()
        .into_iter()
        .map(|c| Chapter {
            time: c.time,
            title: c.title.filter(|t| !t.is_empty()),
        })
        .collect();
    chapters.sort_by(|a, b| a.time.total_cmp(&b.time));
    chapters
}

/// `ja` matches `jpn`/`ja-JP`, `en` matches `eng`, etc.
pub(super) fn lang_matches(track: &str, wanted: &str) -> bool {
    const ALIASES: &[(&str, &str)] = &[
        ("ja", "jpn"),
        ("en", "eng"),
        ("zh", "chi"),
        ("zh", "zho"),
        ("ko", "kor"),
        ("fr", "fre"),
        ("fr", "fra"),
        ("de", "ger"),
        ("de", "deu"),
        ("es", "spa"),
    ];
    let norm = |s: &str| {
        let base = s.split(['-', '_']).next().unwrap_or(s).to_ascii_lowercase();
        ALIASES
            .iter()
            .find(|(_, three)| *three == base)
            .map(|(two, _)| (*two).to_owned())
            .unwrap_or(base)
    };
    norm(track) == norm(wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_track_list_json() {
        let json = r#"[{"id":1,"type":"video","codec":"h264","selected":true},
            {"id":1,"type":"audio","lang":"jpn","title":"Japanese","selected":true},
            {"id":2,"type":"audio","lang":"eng"},
            {"id":1,"type":"sub","lang":"ja","external":true}]"#;
        let tracks = parse_tracks(json);
        assert_eq!(tracks.len(), 4);
        assert_eq!(tracks[1].kind, TrackKind::Audio);
        assert!(tracks[3].external);
    }

    #[test]
    fn language_aliases() {
        assert!(lang_matches("jpn", "ja"));
        assert!(lang_matches("ja-JP", "jpn"));
        assert!(lang_matches("eng", "en"));
        assert!(!lang_matches("eng", "ja"));
    }
}
