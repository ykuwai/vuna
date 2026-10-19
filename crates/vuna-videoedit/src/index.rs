//! Every packet of a source file, as `ffprobe` lists it, without decoding anything.
//!
//! Built from two ffprobe outputs (see [`MediaIndex::from_ffprobe`]). Packets stay in file
//! order, which is decode order within a stream. Timestamps stay in the stream's own ticks.

use crate::time::TimeBase;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// A missing timestamp (ffprobe's `N/A`).
pub const NO_TS: i64 = i64::MIN;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
    /// Timecode, telemetry, the QuickTime chapter text track: never copied in this version.
    Data,
    /// MKV attachments (fonts) and cover pictures.
    Attachment,
}

/// What the planner and the UI need to know about one stream.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StreamInfo {
    /// The container's stream index (`-map 0:<index>`).
    pub index: usize,
    pub kind: Option<StreamKind>,
    /// ffprobe's `codec_name` (`h264`, `hevc`, `aac`, `ac3`, `subrip` ...).
    pub codec: String,
    pub time_base: Option<TimeBase>,
    /// The stream's `start_pts` in its ticks.
    pub start_pts: Option<i64>,
    pub duration_secs: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub pix_fmt: Option<String>,
    pub profile: Option<String>,
    pub level: Option<i64>,
    /// `progressive`, `tt`, `bb`, `tb`, `bt`.
    pub field_order: Option<String>,
    /// The decoder's reorder delay in frames (`has_b_frames`).
    pub has_b_frames: u32,
    /// `avg_frame_rate` as a fraction, when known.
    pub avg_frame_rate: Option<(i64, i64)>,
    pub color_primaries: Option<String>,
    pub color_transfer: Option<String>,
    pub color_space: Option<String>,
    pub color_range: Option<String>,
    /// Display matrix rotation in degrees as ffprobe reports it (counter clockwise).
    pub rotation: Option<f64>,
    /// The display matrix mirrors the picture (its determinant is negative): ffprobe's
    /// `rotation` is then that of the matrix read as if it did not (see `mask::Picture`).
    #[serde(default)]
    pub mirrored: bool,
    /// A Dolby Vision configuration record is present.
    pub dolby_vision: bool,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub channel_layout: Option<String>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    /// A cover picture shown as a video stream (never a real video).
    pub attached_pic: bool,
}

impl StreamInfo {
    /// 10 bit samples (`yuv420p10le` and the like).
    pub fn is_ten_bit(&self) -> bool {
        self.pix_fmt
            .as_deref()
            .is_some_and(|p| p.contains("10le") || p.contains("10be"))
    }
}

/// One compressed packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Packet {
    /// Presentation time in stream ticks, [`NO_TS`] when unknown.
    pub pts: i64,
    /// Decode time in stream ticks, [`NO_TS`] when unknown.
    pub dts: i64,
    /// In stream ticks, 0 when unknown.
    pub duration: i64,
    /// Byte position in the file, -1 when unknown (TS and PS audio frames split by the parser).
    pub pos: i64,
    pub size: u32,
    /// A keyframe (the `K` flag).
    pub key: bool,
}

impl Packet {
    /// When it is shown (its pts, else its dts), stream ticks; `None` when neither is known.
    pub fn time(&self) -> Option<i64> {
        [self.pts, self.dts].into_iter().find(|&t| t != NO_TS)
    }

    /// When it is decoded (its dts, else its pts).
    pub fn decode_time(&self) -> Option<i64> {
        [self.dts, self.pts].into_iter().find(|&t| t != NO_TS)
    }
}

/// The median of the positive steps between sorted times (the lower one of an even count).
pub(crate) fn median_gap(sorted: &[i64]) -> Option<i64> {
    let mut gaps: Vec<i64> = sorted
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|g| *g > 0)
        .collect();
    if gaps.is_empty() {
        return None;
    }
    let mid = (gaps.len() - 1) / 2;
    Some(*gaps.select_nth_unstable(mid).1)
}

/// A chapter in media seconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    pub start: f64,
    pub end: f64,
    pub title: String,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum IndexError {
    #[error("ffprobe output could not be read: {0}")]
    Json(String),
    #[error("the file has no streams")]
    NoStreams,
}

/// The whole file: format facts, streams, every packet, chapters.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaIndex {
    /// ffprobe's `format_name` (`mov,mp4,m4a,3gp,3g2,mj2`, `mpegts`, `matroska,webm` ...).
    pub format_name: String,
    /// The container's `start_time` in seconds: media time 0.
    pub start_secs: f64,
    pub duration_secs: f64,
    pub size_bytes: u64,
    pub bit_rate: Option<u64>,
    /// Format level tags (`creation_time`, `location`, `com.apple.quicktime.make` ...).
    pub tags: Vec<(String, String)>,
    pub streams: Vec<StreamInfo>,
    /// `packets[i]` belongs to `streams[i]`, in file order.
    pub packets: Vec<Vec<Packet>>,
    pub chapters: Vec<Chapter>,
}

impl MediaIndex {
    /// Whether the file says where it was recorded (a container tag with a place in it).
    pub fn has_location(&self) -> bool {
        self.tags
            .iter()
            .any(|(k, v)| !v.trim().is_empty() && crate::ffmpeg::is_location_tag(k))
    }

    /// Builds the index from
    /// - `show_json`: `ffprobe -v error -show_format -show_streams -show_chapters -of json FILE`
    /// - `packets`: `ffprobe -v error -show_entries packet=stream_index,pts,dts,duration,size,pos,flags -of compact=p=0 FILE`,
    ///   one `key=value|key=value` line per packet. Fields come in ffprobe's own order, not the
    ///   requested one; values may be `N/A`; a line may carry extra `side_data` fields or a
    ///   trailing `|`. Lines that do not start with a packet field are ignored.
    pub fn from_ffprobe(show_json: &str, packets: &str) -> Result<MediaIndex, IndexError> {
        let root: Value =
            serde_json::from_str(show_json).map_err(|e| IndexError::Json(e.to_string()))?;
        let format = root.get("format").unwrap_or(&Value::Null);
        let start_secs = format.get("start_time").and_then(num).unwrap_or(0.0);
        let mut index = MediaIndex {
            format_name: text(format.get("format_name")).unwrap_or_default(),
            start_secs,
            duration_secs: format.get("duration").and_then(num).unwrap_or(0.0),
            size_bytes: format
                .get("size")
                .and_then(num)
                .map_or(0, |v| v.max(0.0) as u64),
            bit_rate: format
                .get("bit_rate")
                .and_then(num)
                .filter(|v| *v > 0.0)
                .map(|v| v as u64),
            tags: tags(format.get("tags")),
            ..MediaIndex::default()
        };
        if let Some(list) = root.get("streams").and_then(Value::as_array) {
            for (pos, s) in list.iter().enumerate() {
                index.streams.push(parse_stream(s, pos));
            }
        }
        if index.streams.is_empty() {
            return Err(IndexError::NoStreams);
        }
        if let Some(list) = root.get("chapters").and_then(Value::as_array) {
            for c in list {
                let start = c.get("start_time").and_then(num).unwrap_or(0.0) - start_secs;
                let end = c.get("end_time").and_then(num).unwrap_or(0.0) - start_secs;
                index.chapters.push(Chapter {
                    start,
                    end,
                    title: text(c.get("tags").and_then(|t| t.get("title"))).unwrap_or_default(),
                });
            }
        }
        index.packets = parse_packets(&index.streams, packets);
        if index.duration_secs <= 0.0 {
            index.duration_secs = (0..index.streams.len())
                .filter_map(|i| index.presentation_end(i).map(|e| index.media_secs(i, e)))
                .fold(0.0, f64::max);
        }
        Ok(index)
    }

    /// The end of the last frame of a stream in its ticks: the largest `pts + duration`. A last
    /// packet without a duration counts as long as the gap before it.
    pub fn presentation_end(&self, stream: usize) -> Option<i64> {
        let pk = self.packets.get(stream)?;
        let mut best: Option<(i64, usize)> = None;
        for (i, p) in pk.iter().enumerate() {
            let Some(t) = p.time() else { continue };
            let end = t.saturating_add(p.duration.max(0));
            if best.is_none_or(|(b, _)| end > b) {
                best = Some((end, i));
            }
        }
        let (end, i) = best?;
        if pk[i].duration > 0 {
            return Some(end);
        }
        let last = pk[i].time()?;
        let before = pk
            .iter()
            .filter_map(Packet::time)
            .filter(|&t| t < last)
            .max();
        Some(end.saturating_add(before.map_or(0, |b| last - b)))
    }

    /// The stream the editor follows: the first video stream that is not a cover picture.
    pub fn main_video(&self) -> Option<usize> {
        self.streams.iter().position(|s| {
            s.kind == Some(StreamKind::Video) && !s.attached_pic && s.time_base.is_some()
        })
    }

    /// Stream ticks to media seconds.
    pub fn media_secs(&self, stream: usize, ticks: i64) -> f64 {
        let tb = self.streams[stream].time_base.unwrap_or(TimeBase::MILLIS);
        tb.secs(ticks) - self.start_secs
    }

    /// Media seconds to stream ticks (nearest tick).
    pub fn source_ticks(&self, stream: usize, media_secs: f64) -> i64 {
        let tb = self.streams[stream].time_base.unwrap_or(TimeBase::MILLIS);
        tb.ticks(media_secs + self.start_secs)
    }

    /// Media seconds of the main video's keyframes, sorted, without duplicates.
    pub fn keyframes(&self) -> Vec<f64> {
        let Some(v) = self.main_video() else {
            return Vec::new();
        };
        let mut out: Vec<f64> = self.packets[v]
            .iter()
            .filter(|p| p.key)
            .filter_map(Packet::time)
            .map(|t| self.media_secs(v, t))
            .collect();
        out.sort_by(f64::total_cmp);
        out.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        out
    }

    /// The typical frame duration of the main video in seconds (median of the gaps between
    /// consecutive presentation times), for tolerances.
    pub fn frame_duration(&self) -> Option<f64> {
        let v = self.main_video()?;
        let tb = self.streams[v].time_base?;
        let mut pts: Vec<i64> = self.packets[v].iter().filter_map(Packet::time).collect();
        pts.sort_unstable();
        Some(tb.secs(median_gap(&pts)?))
    }
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn tags(v: Option<&Value>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = match v.and_then(Value::as_object) {
        Some(m) => m
            .iter()
            .filter_map(|(k, v)| text(Some(v)).map(|t| (k.clone(), t)))
            .collect(),
        None => Vec::new(),
    };
    out.sort();
    out
}

fn fraction(s: &str) -> Option<(i64, i64)> {
    let (n, d) = s.split_once('/')?;
    let (n, d): (i64, i64) = (n.trim().parse().ok()?, d.trim().parse().ok()?);
    (n > 0 && d > 0).then_some((n, d))
}

fn flag(s: &Value, name: &str) -> bool {
    s.get("disposition")
        .and_then(|d| d.get(name))
        .and_then(num)
        .is_some_and(|v| v != 0.0)
}

fn parse_stream(s: &Value, pos: usize) -> StreamInfo {
    let get_str = |k: &str| text(s.get(k)).filter(|t| !t.is_empty() && t != "unknown");
    let get_num = |k: &str| s.get(k).and_then(num);
    let kind = match s.get("codec_type").and_then(Value::as_str) {
        Some("video") => Some(StreamKind::Video),
        Some("audio") => Some(StreamKind::Audio),
        Some("subtitle") => Some(StreamKind::Subtitle),
        Some("data") => Some(StreamKind::Data),
        Some("attachment") => Some(StreamKind::Attachment),
        _ => None,
    };
    let mut info = StreamInfo {
        index: get_num("index").map_or(pos, |v| v as usize),
        kind,
        codec: get_str("codec_name").unwrap_or_default(),
        time_base: s
            .get("time_base")
            .and_then(Value::as_str)
            .and_then(TimeBase::parse),
        start_pts: get_num("start_pts").map(|v| v as i64),
        duration_secs: get_num("duration"),
        width: get_num("width").map(|v| v as u32),
        height: get_num("height").map(|v| v as u32),
        pix_fmt: get_str("pix_fmt"),
        profile: get_str("profile"),
        level: get_num("level").map(|v| v as i64),
        field_order: get_str("field_order"),
        has_b_frames: get_num("has_b_frames").map_or(0, |v| v.max(0.0) as u32),
        avg_frame_rate: s
            .get("avg_frame_rate")
            .and_then(Value::as_str)
            .and_then(fraction),
        color_primaries: get_str("color_primaries"),
        color_transfer: get_str("color_transfer"),
        color_space: get_str("color_space"),
        color_range: get_str("color_range"),
        sample_rate: get_num("sample_rate").map(|v| v as u32),
        channels: get_num("channels").map(|v| v as u32),
        channel_layout: get_str("channel_layout"),
        language: text(s.get("tags").and_then(|t| t.get("language"))),
        title: text(s.get("tags").and_then(|t| t.get("title"))),
        default: flag(s, "default"),
        attached_pic: flag(s, "attached_pic"),
        ..StreamInfo::default()
    };
    if let Some(list) = s.get("side_data_list").and_then(Value::as_array) {
        for sd in list {
            if let Some(r) = sd.get("rotation").and_then(num) {
                info.rotation = Some(r);
            }
            if let Some(m) = sd.get("displaymatrix").and_then(Value::as_str) {
                info.mirrored = matrix_mirrors(m);
            }
            if sd
                .get("side_data_type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.contains("DOVI"))
            {
                info.dolby_vision = true;
            }
        }
    }
    info
}

/// Whether ffprobe's printed display matrix (nine numbers, each row after an `0000000N:`
/// label) mirrors the picture: the determinant of its upper left 2x2 part is negative.
fn matrix_mirrors(text: &str) -> bool {
    let v: Vec<f64> = text
        .split_whitespace()
        .filter(|t| !t.ends_with(':'))
        .filter_map(|t| t.parse::<f64>().ok())
        .collect();
    v.len() >= 5 && v[0] * v[4] - v[1] * v[3] < 0.0
}

fn parse_packets(streams: &[StreamInfo], text: &str) -> Vec<Vec<Packet>> {
    let mut by_index: HashMap<usize, usize> = HashMap::new();
    for (pos, s) in streams.iter().enumerate() {
        by_index.entry(s.index).or_insert(pos);
    }
    let mut out: Vec<Vec<Packet>> = vec![Vec::new(); streams.len()];
    for line in text.lines() {
        if !line.contains("stream_index=") {
            continue;
        }
        let (mut stream, mut pts, mut dts) = (None, NO_TS, NO_TS);
        let (mut duration, mut pos, mut size, mut key) = (0i64, -1i64, 0u32, false);
        for field in line.split('|') {
            let Some((k, v)) = field.trim().split_once('=') else {
                continue;
            };
            let v = v.trim();
            match k {
                "stream_index" => stream = v.parse::<usize>().ok(),
                "pts" => pts = v.parse().unwrap_or(NO_TS),
                "dts" => dts = v.parse().unwrap_or(NO_TS),
                "duration" => duration = v.parse().unwrap_or(0),
                "pos" => pos = v.parse().unwrap_or(-1),
                "size" => size = v.parse().unwrap_or(0),
                "flags" => key = v.contains('K'),
                _ => {}
            }
        }
        let Some(slot) = stream.and_then(|i| by_index.get(&i)) else {
            continue;
        };
        if pts == NO_TS {
            pts = dts;
        }
        if dts == NO_TS {
            dts = pts;
        }
        out[*slot].push(Packet {
            pts,
            dts,
            duration,
            pos,
            size,
            key,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOW: &str = r#"{
      "streams": [
        {"index": 0, "codec_name": "h264", "profile": "High", "codec_type": "video",
         "width": 1920, "height": 1080, "pix_fmt": "yuv420p", "level": 40,
         "field_order": "progressive", "has_b_frames": 2, "avg_frame_rate": "30000/1001",
         "time_base": "1/30000", "start_pts": 0, "duration": "10.010000",
         "color_space": "bt709", "tags": {"language": "und", "title": "Main"},
         "disposition": {"default": 1, "attached_pic": 0},
         "side_data_list": [{"side_data_type": "Display Matrix", "rotation": -90}]},
        {"index": 1, "codec_name": "aac", "codec_type": "audio", "sample_rate": "48000",
         "channels": 2, "channel_layout": "stereo", "time_base": "1/48000", "start_pts": 0,
         "avg_frame_rate": "0/0", "tags": {"language": "jpn"}, "disposition": {"default": 1}},
        {"index": 2, "codec_name": "mjpeg", "codec_type": "video", "time_base": "1/90000",
         "disposition": {"attached_pic": 1}},
        {"index": 3, "codec_type": "data", "time_base": "1/1000"},
        {"index": 4, "codec_type": "weird"}
      ],
      "chapters": [
        {"id": 1, "time_base": "1/1000", "start": 0, "start_time": "0.100000",
         "end": 4000, "end_time": "4.100000", "tags": {"title": "Intro"}},
        {"id": 2, "start_time": "4.100000", "end_time": "10.100000"}
      ],
      "format": {"filename": "x.mp4", "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
        "start_time": "0.100000", "duration": "10.010000", "size": "1234567",
        "bit_rate": "987654", "tags": {"title": "T", "creation_time": "2026-01-01T00:00:00Z"}}
    }"#;

    const PACKETS: &str = "\
stream_index=0|pts=0|dts=-1001|duration=1001|size=1000|pos=48|flags=K__|extra=1|
stream_index=0|pts=2002|dts=N/A|duration=N/A|size=200|pos=N/A|flags=___
side_data|side_data_type=Skip Samples|skip_samples=1024
stream_index=1|pts=N/A|dts=-1024|duration=1024|size=300|pos=2000|flags=K_
garbage line
stream_index=0|pts=1001|dts=-0|duration=1001|size=100|pos=1100|flags=___|
stream_index=9|pts=1|dts=1|duration=1|size=1|pos=1|flags=K
";

    #[test]
    fn parses_format_streams_and_chapters() {
        let ix = MediaIndex::from_ffprobe(SHOW, PACKETS).unwrap();
        assert_eq!(ix.format_name, "mov,mp4,m4a,3gp,3g2,mj2");
        assert!((ix.start_secs - 0.1).abs() < 1e-9);
        assert!((ix.duration_secs - 10.01).abs() < 1e-9);
        assert_eq!(ix.size_bytes, 1_234_567);
        assert_eq!(ix.bit_rate, Some(987_654));
        assert_eq!(ix.tags[0].0, "creation_time");
        assert_eq!(ix.tags[1], ("title".to_string(), "T".to_string()));
        assert!(!ix.has_location(), "no place in these tags");
        let mut placed = ix.clone();
        placed.tags.push((
            "com.apple.quicktime.location.ISO6709".into(),
            "+35.6+139.7/".into(),
        ));
        assert!(placed.has_location());
        placed.tags.last_mut().unwrap().1 = " ".into();
        assert!(!placed.has_location(), "an empty place is none");
        assert_eq!(ix.streams.len(), 5);
        let v = &ix.streams[0];
        assert_eq!(v.kind, Some(StreamKind::Video));
        assert_eq!(v.codec, "h264");
        assert_eq!(v.time_base, Some(TimeBase { num: 1, den: 30000 }));
        assert_eq!((v.width, v.height), (Some(1920), Some(1080)));
        assert_eq!(v.level, Some(40));
        assert_eq!(v.has_b_frames, 2);
        assert_eq!(v.avg_frame_rate, Some((30000, 1001)));
        assert_eq!(v.rotation, Some(-90.0));
        assert!(!v.mirrored);
        assert!(!v.dolby_vision);
        assert!(v.default && !v.attached_pic);
        assert_eq!(v.title.as_deref(), Some("Main"));
        let a = &ix.streams[1];
        assert_eq!(a.kind, Some(StreamKind::Audio));
        assert_eq!((a.sample_rate, a.channels), (Some(48000), Some(2)));
        assert_eq!(a.avg_frame_rate, None);
        assert_eq!(a.language.as_deref(), Some("jpn"));
        assert!(ix.streams[2].attached_pic);
        assert_eq!(ix.streams[3].kind, Some(StreamKind::Data));
        assert_eq!(ix.streams[4].kind, None);
        assert_eq!(ix.main_video(), Some(0));
        assert_eq!(ix.chapters.len(), 2);
        assert!((ix.chapters[0].start - 0.0).abs() < 1e-9);
        assert!((ix.chapters[0].end - 4.0).abs() < 1e-9);
        assert_eq!(ix.chapters[0].title, "Intro");
        assert_eq!(ix.chapters[1].title, "");
    }

    #[test]
    fn parses_packets_with_gaps_and_noise() {
        let ix = MediaIndex::from_ffprobe(SHOW, PACKETS).unwrap();
        let v = &ix.packets[0];
        assert_eq!(v.len(), 3);
        assert_eq!(
            v[0],
            Packet {
                pts: 0,
                dts: -1001,
                duration: 1001,
                pos: 48,
                size: 1000,
                key: true
            }
        );
        // Missing dts takes the pts, missing duration is 0, missing pos is -1.
        assert_eq!(v[1].dts, 2002);
        assert_eq!(v[1].duration, 0);
        assert_eq!(v[1].pos, -1);
        assert!(!v[1].key);
        assert_eq!(v[2].dts, 0);
        // Missing pts takes the dts.
        assert_eq!(ix.packets[1][0].pts, -1024);
        assert!(ix.packets[1][0].key);
        assert!(ix.packets[2].is_empty());
        assert_eq!(ix.keyframes(), vec![-0.1]);
        let fd = ix.frame_duration().unwrap();
        assert!((fd - 0.0333667).abs() < 1e-4, "{fd}");
        assert_eq!(ix.presentation_end(0), Some(3003));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(matches!(
            MediaIndex::from_ffprobe("nope", ""),
            Err(IndexError::Json(_))
        ));
        assert_eq!(
            MediaIndex::from_ffprobe(r#"{"streams": [], "format": {}}"#, ""),
            Err(IndexError::NoStreams)
        );
    }

    #[test]
    fn dolby_vision_and_defaults() {
        let json = r#"{"streams": [{"index": 0, "codec_type": "video", "codec_name": "hevc",
            "time_base": "1/90000", "side_data_list": [{"side_data_type": "DOVI configuration record"}]}],
            "format": {"start_time": "N/A"}}"#;
        let ix = MediaIndex::from_ffprobe(json, "").unwrap();
        assert!(ix.streams[0].dolby_vision);
        assert_eq!(ix.start_secs, 0.0);
        assert_eq!(ix.frame_duration(), None);
        assert!(ix.keyframes().is_empty());
    }

    #[test]
    fn a_mirroring_display_matrix_is_noticed() {
        let hflip = "\n00000000:       -65536           0           0\n00000001:            0       65536           0\n00000002:            0           0  1073741824\n";
        let turned = "\n00000000:            0       65536           0\n00000001:       -65536           0           0\n00000002:            0           0  1073741824\n";
        assert!(matrix_mirrors(hflip));
        assert!(!matrix_mirrors(turned));
        assert!(!matrix_mirrors(""));
    }
}
