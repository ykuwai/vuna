//! Deciding what to do with a file before it is sent, and doing the cheap part of it.
//!
//! [`decide`] is a pure function from what ffprobe found ([`MediaFacts`]) and what the device is
//! ([`DeviceTier`]) to a [`Decision`]: send as it is, put it into an mp4 first (a copy, no
//! re-encoding), or "needs a re-encode", which this version does not do. HEVC, AV1 and the like
//! depend on the model and a model is often not known, so those are not refused: the decision
//! carries [`Risk`]s, which means "send it, and when the device refuses, treat it as a re-encode".
//!
//! [`prepare`] runs probe, decide and remux with the ffmpeg that `vuna-videoedit` finds, and
//! with its process handling (cancel, progress, the child dies with vuna). The remuxed file goes
//! to the system's temporary folder, never next to the user's video, and is deleted with the
//! [`TempMedia`] that owns it.
//!
//! What Cast plays (https://developers.google.com/cast/docs/media): containers MP4, WebM, MP2T,
//! audio only MP3, OGG, WAV, FLAC, and not Matroska. Video H.264 on every model, VP8 on every
//! model, VP9 and HEVC (Main10 included) on the Ultra and Google TV, AV1 on the Google TV
//! Streamer only. Audio AAC, MP3, Opus, Vorbis, FLAC, and AC-3 and E-AC-3 as passthrough.

use crate::dlna::DlnaProfile;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use vuna_videoedit::backend::{CancelFlag, ExportError};
use vuna_videoedit::ffmpeg::{Ffmpeg, command, run_capture, run_ffmpeg};
use vuna_videoedit::index::{MediaIndex, StreamKind};

/// What a Cast device can decode, as far as its model tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceTier {
    /// The model is not known, or is "Chromecast", which is the first three generations and also
    /// the Google TV dongle. H.264 and VP8 are certain, the rest is tried.
    Unknown,
    /// Smart displays (Nest Hub and the like): H.264 and VP9, no HEVC, no AV1.
    Basic,
    /// Chromecast Ultra: H.264, VP8, VP9, HEVC. No AV1.
    Ultra,
    /// Google TV Streamer: everything including AV1.
    Streamer,
    /// Chromecast Audio, speakers: no video at all.
    AudioOnly,
}

/// The tier for the `md` field of the mDNS record.
pub fn tier_from_model(model: Option<&str>) -> DeviceTier {
    let m = model.unwrap_or("").to_ascii_lowercase();
    if m.contains("audio")
        || m.contains("speaker")
        || m.contains("home mini")
        || m.contains("nest mini")
    {
        DeviceTier::AudioOnly
    } else if m.contains("streamer") {
        DeviceTier::Streamer
    } else if m.contains("ultra") {
        DeviceTier::Ultra
    } else if m.contains("hub") || m.contains("google home max") {
        DeviceTier::Basic
    } else {
        DeviceTier::Unknown
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Container {
    Mp4,
    WebM,
    MpegTs,
    Matroska,
    /// Audio only files (`mp3`, `ogg`, `wav`, `flac`).
    AudioFile(String),
    Other(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct VideoFacts {
    pub stream: usize,
    pub codec: String,
    pub profile: Option<String>,
    pub pix_fmt: Option<String>,
    pub level: Option<i64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Frames come as two fields (a camera's 1080i, a TV recording).
    pub interlaced: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioFacts {
    pub stream: usize,
    pub codec: String,
    pub channels: Option<u32>,
}

/// The part of ffprobe's answer that the decision needs.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaFacts {
    pub container: Container,
    pub duration: f64,
    pub video: Option<VideoFacts>,
    pub audio: Vec<AudioFacts>,
    /// The whole file's average rate in bits a second, when the container says.
    pub bit_rate: Option<u64>,
}

impl MediaFacts {
    /// `extension` is the file's, needed because ffprobe calls WebM and Matroska both
    /// `matroska,webm`.
    pub fn from_index(index: &MediaIndex, extension: &str) -> MediaFacts {
        let ext = extension.to_ascii_lowercase();
        let name = index.format_name.as_str();
        let container = if name.contains("mp4") || name.contains("mov") {
            Container::Mp4
        } else if name.contains("matroska") {
            if ext == "webm" {
                Container::WebM
            } else {
                Container::Matroska
            }
        } else if name.contains("mpegts") {
            Container::MpegTs
        } else if ["mp3", "ogg", "wav", "flac"]
            .iter()
            .any(|n| name.split(',').any(|p| p == *n))
        {
            Container::AudioFile(name.to_string())
        } else {
            Container::Other(name.to_string())
        };
        let video = index.main_video().and_then(|i| {
            let s = &index.streams[i];
            (!s.attached_pic).then(|| VideoFacts {
                stream: s.index,
                codec: s.codec.clone(),
                profile: s.profile.clone(),
                pix_fmt: s.pix_fmt.clone(),
                level: s.level,
                width: s.width,
                height: s.height,
                interlaced: matches!(s.field_order.as_deref(), Some("tt" | "bb" | "tb" | "bt")),
            })
        });
        let audio = index
            .streams
            .iter()
            .filter(|s| s.kind == Some(StreamKind::Audio))
            .map(|s| AudioFacts {
                stream: s.index,
                codec: s.codec.clone(),
                channels: s.channels,
            })
            .collect();
        MediaFacts {
            container,
            duration: index.duration_secs,
            video,
            audio,
            bit_rate: index.bit_rate.or_else(|| {
                (index.duration_secs > 0.0)
                    .then(|| (index.size_bytes as f64 * 8.0 / index.duration_secs) as u64)
            }),
        }
    }
}

/// Why a file cannot be sent without re-encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocker {
    /// A video codec no Cast device plays (MPEG-2, MPEG-4 part 2, WMV, ProRes ...).
    VideoCodec(String),
    /// H.264 in a profile hardware decoders lack (10 bit, 4:2:2, 4:4:4).
    H264Profile(String),
    /// The model is known not to decode it (HEVC on a smart display, AV1 on an Ultra).
    VideoNotOnDevice(String),
    /// Every audio track is one the device cannot play (DTS, TrueHD, PCM in a video ...).
    AudioCodec(String),
    /// A codec that cannot be copied into an mp4 (VP8, Vorbis from a Matroska file).
    NotInMp4(String),
    /// The device has no screen.
    NoScreen,
}

/// Something that works on some models only. The file is sent, and when the device refuses it
/// (`CastError::is_media_problem`) it counts as [`Action::Unsupported`] for that device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Risk {
    Hevc,
    Vp9,
    Av1,
    /// H.264 above level 4.2.
    HighLevel(i64),
    /// AC-3 and E-AC-3 are passed through, the TV or the amplifier decodes them.
    Passthrough(String),
    /// DLNA only: a container or a codec and container pair that some renderers play (WebM,
    /// AVI with MPEG-4 video ...) and the rest refuse.
    Container(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Serve the file as it is.
    Direct,
    /// Copy the streams into an mp4 first, keeping `audio_stream` as the only audio track
    /// (`None`: no audio).
    Remux { audio_stream: Option<usize> },
    /// Would need a re-encode. [`prepare_with`] turns it into [`Action::Transcode`] when it is
    /// allowed to.
    Unsupported(Vec<Blocker>),
    /// Make an mp4 of H.264 (when `video`; else the video is copied) and AAC that every Cast
    /// device plays, `audio_stream` being the track kept (`None`: no audio). The whole file is
    /// made before it is sent.
    Transcode {
        video: bool,
        audio_stream: Option<usize>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub action: Action,
    pub risks: Vec<Risk>,
}

impl Decision {
    /// Sending may fail on this device. When it does (`CastError::is_media_problem`), the file
    /// needs a re-encode for it.
    pub fn is_a_gamble(&self) -> bool {
        !self.risks.is_empty() && !matches!(self.action, Action::Unsupported(_))
    }
}

/// How well a codec is known to play.
enum Support {
    Yes,
    Maybe(Risk),
    No(Blocker),
}

fn audio_ok(codec: &str) -> Option<Option<Risk>> {
    match codec {
        "aac" | "mp3" | "opus" | "vorbis" | "flac" => Some(None),
        "ac3" | "eac3" => Some(Some(Risk::Passthrough(codec.to_string()))),
        _ => None,
    }
}

fn video_support(v: &VideoFacts, tier: DeviceTier) -> Support {
    let ten_bit = v
        .pix_fmt
        .as_deref()
        .is_some_and(|p| p.contains("10") || p.contains("12"));
    match v.codec.as_str() {
        "h264" => {
            let profile = v.profile.as_deref().unwrap_or("");
            let odd_profile = ten_bit
                || profile.contains("High 10")
                || profile.contains("4:2:2")
                || profile.contains("4:4:4")
                || v.pix_fmt
                    .as_deref()
                    .is_some_and(|p| p.contains("422") || p.contains("444"));
            if odd_profile {
                Support::No(Blocker::H264Profile(profile.to_string()))
            } else if v.level.is_some_and(|l| l > 42) {
                Support::Maybe(Risk::HighLevel(v.level.unwrap_or(0)))
            } else {
                Support::Yes
            }
        }
        "vp8" => Support::Yes,
        "vp9" => match tier {
            DeviceTier::Ultra | DeviceTier::Streamer | DeviceTier::Basic => Support::Yes,
            _ => Support::Maybe(Risk::Vp9),
        },
        "hevc" => match tier {
            DeviceTier::Ultra | DeviceTier::Streamer => Support::Yes,
            DeviceTier::Basic => Support::No(Blocker::VideoNotOnDevice("hevc".into())),
            _ => Support::Maybe(Risk::Hevc),
        },
        "av1" => match tier {
            DeviceTier::Streamer => Support::Yes,
            DeviceTier::Ultra | DeviceTier::Basic => {
                Support::No(Blocker::VideoNotOnDevice("av1".into()))
            }
            _ => Support::Maybe(Risk::Av1),
        },
        other => Support::No(Blocker::VideoCodec(other.to_string())),
    }
}

/// The first audio track is what the device plays. When it cannot, another one that it can
/// play is chosen, which needs a copy that keeps only that track. `ok` says how a codec plays:
/// `None` not at all, `Some(None)` certainly, `Some(Some(risk))` maybe. Returns the track to
/// keep and whether it is not the first one.
fn choose_audio<'a>(
    facts: &'a MediaFacts,
    ok: fn(&str) -> Option<Option<Risk>>,
    blockers: &mut Vec<Blocker>,
    risks: &mut Vec<Risk>,
) -> (Option<&'a AudioFacts>, bool) {
    let first_ok = facts.audio.first().and_then(|a| ok(&a.codec));
    let chosen = facts
        .audio
        .iter()
        .find(|a| ok(&a.codec) == Some(None))
        .or_else(|| facts.audio.iter().find(|a| ok(&a.codec).is_some()));
    let mut needs_other_audio = false;
    match (facts.audio.first(), first_ok, chosen) {
        (None, ..) => {}
        (Some(_), Some(Some(r)), _) => risks.push(r),
        (Some(_), Some(None), _) => {}
        (Some(_), None, Some(c)) => {
            needs_other_audio = true;
            if let Some(r) = ok(&c.codec).flatten() {
                risks.push(r);
            }
        }
        (Some(first), None, None) => blockers.push(Blocker::AudioCodec(first.codec.clone())),
    }
    (chosen, needs_other_audio)
}

/// The decision table. No I/O.
pub fn decide(facts: &MediaFacts, tier: DeviceTier) -> Decision {
    let mut blockers = Vec::new();
    let mut risks = Vec::new();

    if facts.video.is_some() && tier == DeviceTier::AudioOnly {
        blockers.push(Blocker::NoScreen);
    }
    if let Some(v) = &facts.video {
        match video_support(v, tier) {
            Support::Yes => {}
            Support::Maybe(r) => risks.push(r),
            Support::No(b) => blockers.push(b),
        }
    }

    let (chosen, needs_other_audio) = choose_audio(facts, audio_ok, &mut blockers, &mut risks);

    let video_codec = facts.video.as_ref().map(|v| v.codec.as_str());
    // A transport stream (recorders, camcorders) is copied into an mp4: the Default Media
    // Receiver plays MPEG-TS only as HLS, not as one file.
    let direct_container = match &facts.container {
        Container::Mp4 => true,
        Container::WebM => {
            video_codec.is_none_or(|c| matches!(c, "vp8" | "vp9" | "av1"))
                && facts
                    .audio
                    .iter()
                    .all(|a| matches!(a.codec.as_str(), "opus" | "vorbis"))
        }
        Container::AudioFile(_) => facts.video.is_none(),
        Container::MpegTs | Container::Matroska | Container::Other(_) => false,
    };
    let remux_needed = !direct_container || needs_other_audio;
    conclude(facts, blockers, risks, remux_needed, chosen)
}

/// The end of both decisions: what an mp4 cannot hold, then the action.
fn conclude(
    facts: &MediaFacts,
    mut blockers: Vec<Blocker>,
    mut risks: Vec<Risk>,
    remux_needed: bool,
    chosen: Option<&AudioFacts>,
) -> Decision {
    let video_codec = facts.video.as_ref().map(|v| v.codec.as_str());
    if remux_needed {
        // An mp4 cannot hold VP8 and Vorbis.
        if video_codec == Some("vp8") {
            blockers.push(Blocker::NotInMp4("vp8".into()));
        }
        if chosen.is_some_and(|a| a.codec == "vorbis") {
            blockers.push(Blocker::NotInMp4("vorbis".into()));
        }
        if matches!(&facts.container, Container::AudioFile(_)) {
            blockers.push(Blocker::NotInMp4("audio file".into()));
        }
    }

    if !blockers.is_empty() {
        blockers.dedup();
        return Decision {
            action: Action::Unsupported(blockers),
            risks,
        };
    }
    risks.dedup();
    let action = if remux_needed {
        Action::Remux {
            audio_stream: chosen.map(|a| a.stream),
        }
    } else {
        Action::Direct
    };
    Decision { action, risks }
}

/// Who the file is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Cast(DeviceTier),
    Dlna(DlnaProfile),
}

fn dlna_audio_ok(codec: &str) -> Option<Option<Risk>> {
    match codec {
        "aac" | "mp3" | "mp2" => Some(None),
        "ac3" | "eac3" => Some(Some(Risk::Passthrough(codec.to_string()))),
        _ => None,
    }
}

/// What a DLNA renderer is taken to play, from the profile of the device. Wide, because the
/// renderers differ and a refusal is answered by a UPnP error that turns the send into "needs
/// a re-encode": H.264 with AAC, AC-3 or MP3 in mp4 or MPEG-TS is the safe core; an mkv is
/// copied into an mp4 first unless the device is known to take it ([`DlnaProfile::mkv_direct`]);
/// HEVC, VP9, AV1, WebM and the AVI family are tried as they are.
pub fn decide_dlna(facts: &MediaFacts, profile: &DlnaProfile) -> Decision {
    let mut blockers = Vec::new();
    let mut risks = Vec::new();
    let container = &facts.container;
    let other_container = matches!(container, Container::Other(_));

    if let Some(v) = &facts.video {
        let legacy = match v.codec.as_str() {
            "mpeg2video" if matches!(container, Container::MpegTs) || other_container => {
                Some(Support::Yes)
            }
            "mpeg4" | "msmpeg4v3" | "msmpeg4v2" | "wmv3" | "wmv2" | "vc1" | "h263"
                if other_container =>
            {
                Some(Support::Maybe(Risk::Container(v.codec.clone())))
            }
            _ => None,
        };
        match legacy.unwrap_or_else(|| video_support(v, DeviceTier::Unknown)) {
            Support::Yes => {}
            Support::Maybe(r) => risks.push(r),
            Support::No(b) => blockers.push(b),
        }
    }

    // An audio file, and WebM with its own codecs, are tried whole: the audio is not judged
    // apart from the container.
    let whole = (facts.video.is_none() && matches!(container, Container::AudioFile(_)))
        || matches!(container, Container::WebM);
    let (chosen, needs_other_audio) = if whole {
        (None, false)
    } else {
        choose_audio(facts, dlna_audio_ok, &mut blockers, &mut risks)
    };

    let remux_needed = match container {
        Container::Mp4 | Container::MpegTs | Container::AudioFile(_) => needs_other_audio,
        Container::Matroska => !profile.mkv_direct || needs_other_audio,
        Container::WebM => {
            risks.push(Risk::Container("webm".into()));
            needs_other_audio
        }
        Container::Other(name) => {
            risks.push(Risk::Container(name.clone()));
            needs_other_audio
        }
    };
    conclude(facts, blockers, risks, remux_needed, chosen)
}

/// The `Content-Type` of what is served after [`decide`] and [`prepare`].
pub fn content_type(facts: &MediaFacts, decision: &Decision, original: &Path) -> String {
    match decision.action {
        Action::Remux { .. } => "video/mp4".into(),
        Action::Transcode { .. } if facts.video.is_some() => "video/mp4".into(),
        Action::Transcode { .. } => "audio/mp4".into(),
        _ => match &facts.container {
            Container::Mp4 if facts.video.is_none() => "audio/mp4".into(),
            Container::Mp4 => "video/mp4".into(),
            Container::WebM => "video/webm".into(),
            Container::MpegTs => "video/mp2t".into(),
            _ => crate::serve::content_type_for(original).into(),
        },
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    #[error("ffmpeg was not found")]
    NoFfmpeg,
    #[error("the file could not be read: {0}")]
    Probe(String),
    #[error("{0}")]
    Ffmpeg(String),
    #[error("cancelled")]
    Cancelled,
    #[error("the file needs a re-encode, which is not supported yet: {0:?}")]
    NeedsReencode(Vec<Blocker>),
}

impl From<ExportError> for PrepareError {
    fn from(e: ExportError) -> PrepareError {
        match e {
            ExportError::Cancelled => PrepareError::Cancelled,
            ExportError::ToolMissing | ExportError::ToolTooOld { .. } => PrepareError::NoFfmpeg,
            ExportError::Probe(m) => PrepareError::Probe(m),
            other => PrepareError::Ffmpeg(other.to_string()),
        }
    }
}

/// Reads the streams of `path` (`ffprobe -show_format -show_streams`, no packets).
pub fn probe(
    ffmpeg: &Ffmpeg,
    path: &Path,
    cancel: &CancelFlag,
) -> Result<MediaFacts, PrepareError> {
    let args: Vec<OsString> = [
        "-v",
        "error",
        "-show_format",
        "-show_streams",
        "-of",
        "json",
    ]
    .iter()
    .map(OsString::from)
    .chain([path.as_os_str().to_owned()])
    .collect();
    let json = run_capture(&ffmpeg.ffprobe, &args, cancel).map_err(|e| match e {
        ExportError::Ffmpeg { log, .. } => PrepareError::Probe(log),
        other => other.into(),
    })?;
    let index =
        MediaIndex::from_ffprobe(&json, "").map_err(|e| PrepareError::Probe(e.to_string()))?;
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(MediaFacts::from_index(&index, &ext))
}

/// The ffmpeg arguments of a remux into `dst` (an mp4): the main video and one audio track
/// copied, no subtitles or data tracks, the index at the front so the device can start at once.
pub fn remux_args(
    src: &Path,
    dst: &Path,
    facts: &MediaFacts,
    audio_stream: Option<usize>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-y",
        "-progress",
        "pipe:1",
        "-nostats",
        "-i",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    args.push(src.as_os_str().to_owned());
    if let Some(v) = &facts.video {
        args.extend(["-map".into(), format!("0:{}", v.stream).into()]);
    }
    if let Some(a) = audio_stream {
        args.extend(["-map".into(), format!("0:{a}").into()]);
    }
    args.extend(["-sn", "-dn", "-c", "copy"].iter().map(OsString::from));
    // Browsers and Apple decoders want `hvc1` for HEVC in an mp4.
    if facts.video.as_ref().is_some_and(|v| v.codec == "hevc") {
        args.extend(["-tag:v", "hvc1"].iter().map(OsString::from));
    }
    args.extend(
        ["-movflags", "+faststart", "-f", "mp4"]
            .iter()
            .map(OsString::from),
    );
    args.push(dst.as_os_str().to_owned());
    args
}

/// How far preparing a file may go to make it playable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transcoding {
    /// Only copy streams; a file that needs more is refused.
    #[default]
    Never,
    /// Re-encode what the device cannot play (and only that).
    Needed,
    /// Re-encode every file to H.264 and AAC: for a device that refused what was tried as it
    /// is.
    Always,
}

/// A file that is playable but is too much for a Chromecast to play smoothly, however it is
/// sent: more than 1080 lines on a model that is not known to take them, two fields to a frame,
/// or so many bits a second that the Wi-Fi and the decoder drop frames (the picture goes stiff).
fn too_heavy(facts: &MediaFacts, tier: Option<DeviceTier>) -> bool {
    /// More than this, a second of it does not reach the device in time on the usual Wi-Fi.
    const MAX_BITS: u64 = 20_000_000;
    let Some(tier) = tier else { return false };
    let Some(v) = &facts.video else { return false };
    let big = v.width.is_some_and(|w| w > 1920) || v.height.is_some_and(|h| h > 1088);
    let big = big && !matches!(tier, DeviceTier::Ultra | DeviceTier::Streamer);
    big || v.interlaced || facts.bit_rate.is_some_and(|b| b > MAX_BITS)
}

/// What `decision` becomes when re-encoding is allowed by `mode`. `tier` is the Cast model (none
/// for another kind of device).
pub fn with_transcoding(
    facts: &MediaFacts,
    decision: Decision,
    mode: Transcoding,
    tier: Option<DeviceTier>,
) -> Decision {
    let first_audio = facts.audio.first().map(|a| a.stream);
    match (&decision.action, mode) {
        (_, Transcoding::Never) => decision,
        (Action::Unsupported(blockers), _) => {
            if blockers.contains(&Blocker::NoScreen) {
                return decision;
            }
            let video = blockers.iter().any(|b| {
                matches!(
                    b,
                    Blocker::VideoCodec(_) | Blocker::H264Profile(_) | Blocker::VideoNotOnDevice(_)
                ) || matches!(b, Blocker::NotInMp4(c) if c == "vp8")
            });
            Decision {
                action: Action::Transcode {
                    video: video && facts.video.is_some(),
                    audio_stream: first_audio,
                },
                risks: Vec::new(),
            }
        }
        (Action::Transcode { .. }, _) => decision,
        (action, Transcoding::Needed)
            if matches!(action, Action::Direct | Action::Remux { .. })
                && too_heavy(facts, tier) =>
        {
            let audio_stream = match action {
                Action::Remux { audio_stream } => *audio_stream,
                _ => first_audio,
            };
            Decision {
                action: Action::Transcode {
                    video: true,
                    audio_stream,
                },
                risks: Vec::new(),
            }
        }
        (action, Transcoding::Always) if facts.video.is_some() => {
            let audio_stream = match action {
                Action::Remux { audio_stream } => *audio_stream,
                _ => first_audio,
            };
            Decision {
                action: Action::Transcode {
                    video: true,
                    audio_stream,
                },
                risks: Vec::new(),
            }
        }
        _ => decision,
    }
}

/// A computer with this many processor threads or fewer re-encodes in the light way (see
/// [`transcode_args`]): a file is made before it is sent, and on a small machine the usual way
/// would take longer than the video plays.
const LIGHT_THREADS: usize = 4;

fn is_light_machine() -> bool {
    std::thread::available_parallelism().is_ok_and(|n| n.get() <= LIGHT_THREADS)
}

/// The ffmpeg arguments of a re-encode into `dst`: H.264 High 4.1 in 8 bit 4:2:0 up to 1080
/// wide (interlaced frames are deinterlaced) when `video`, else the video as it is, and AAC
/// stereo unless the audio is AAC or MP3 already. `light` makes it about twice as fast for a
/// weaker machine: the fastest x264 preset, at most 1280 wide, a larger file (the network has
/// room for it).
pub fn transcode_args(
    src: &Path,
    dst: &Path,
    facts: &MediaFacts,
    video: bool,
    audio_stream: Option<usize>,
    light: bool,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-y",
        "-progress",
        "pipe:1",
        "-nostats",
        "-i",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    args.push(src.as_os_str().to_owned());
    if let Some(v) = &facts.video {
        args.extend(["-map".into(), format!("0:{}", v.stream).into()]);
    } else {
        args.push("-vn".into());
    }
    if let Some(a) = audio_stream {
        args.extend(["-map".into(), format!("0:{a}").into()]);
    }
    args.extend(["-sn", "-dn"].iter().map(OsString::from));
    if facts.video.is_some() {
        if video {
            args.extend(
                [
                    "-c:v",
                    "libx264",
                    "-preset",
                    if light { "ultrafast" } else { "veryfast" },
                    "-crf",
                    if light { "24" } else { "21" },
                    "-profile:v",
                    "high",
                    "-level:v",
                    "4.1",
                    "-pix_fmt",
                    "yuv420p",
                    "-vf",
                    if light {
                        "yadif=deint=interlaced,scale=w='min(1280,iw)':h=-2"
                    } else {
                        "yadif=deint=interlaced,scale=w='min(1920,iw)':h=-2"
                    },
                    "-maxrate",
                    "14M",
                    "-bufsize",
                    "28M",
                ]
                .iter()
                .map(OsString::from),
            );
        } else {
            args.extend(["-c:v", "copy"].iter().map(OsString::from));
        }
    }
    if let Some(a) = audio_stream {
        let plain = facts
            .audio
            .iter()
            .find(|x| x.stream == a)
            .is_some_and(|x| matches!(x.codec.as_str(), "aac" | "mp3"));
        if plain {
            args.extend(["-c:a", "copy"].iter().map(OsString::from));
        } else {
            args.extend(
                ["-c:a", "aac", "-b:a", "192k", "-ac", "2"]
                    .iter()
                    .map(OsString::from),
            );
        }
    }
    args.extend(
        ["-movflags", "+faststart", "-f", "mp4"]
            .iter()
            .map(OsString::from),
    );
    args.push(dst.as_os_str().to_owned());
    args
}

/// Re-encodes `src` into a new mp4 in the temporary folder. `progress` gets 0 to 1.
pub fn transcode(
    ffmpeg: &Ffmpeg,
    src: &Path,
    facts: &MediaFacts,
    video: bool,
    audio_stream: Option<usize>,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(f64),
) -> Result<TempMedia, PrepareError> {
    let file = tempfile::Builder::new()
        .prefix("vuna-cast-")
        .suffix(".mp4")
        .tempfile()
        .map_err(|e| PrepareError::Ffmpeg(format!("no temporary file: {e}")))?;
    let mut cmd = command(&ffmpeg.ffmpeg);
    cmd.args(transcode_args(
        src,
        file.path(),
        facts,
        video,
        audio_stream,
        is_light_machine(),
    ));
    let total = facts.duration;
    run_ffmpeg(&mut cmd, cancel, &mut |secs| {
        if total > 0.0 {
            progress((secs / total).clamp(0.0, 1.0));
        }
    })?;
    progress(1.0);
    Ok(TempMedia { file })
}

/// A file in the temporary folder that goes away with this value.
#[derive(Debug)]
pub struct TempMedia {
    file: tempfile::NamedTempFile,
}

impl TempMedia {
    pub fn path(&self) -> &Path {
        self.file.path()
    }
}

/// Copies the streams into a new mp4 in the temporary folder. `progress` gets 0 to 1.
pub fn remux(
    ffmpeg: &Ffmpeg,
    src: &Path,
    facts: &MediaFacts,
    audio_stream: Option<usize>,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(f64),
) -> Result<TempMedia, PrepareError> {
    let file = tempfile::Builder::new()
        .prefix("vuna-cast-")
        .suffix(".mp4")
        .tempfile()
        .map_err(|e| PrepareError::Ffmpeg(format!("no temporary file: {e}")))?;
    let mut cmd = command(&ffmpeg.ffmpeg);
    cmd.args(remux_args(src, file.path(), facts, audio_stream));
    let total = facts.duration;
    run_ffmpeg(&mut cmd, cancel, &mut |secs| {
        if total > 0.0 {
            progress((secs / total).clamp(0.0, 1.0));
        }
    })?;
    progress(1.0);
    Ok(TempMedia { file })
}

/// What [`prepare`] hands to the media server.
#[derive(Debug)]
pub struct Prepared {
    /// The file to serve: the original, or the remuxed copy kept alive by `temp`.
    pub path: PathBuf,
    pub content_type: String,
    pub decision: Decision,
    pub facts: MediaFacts,
    /// Keep this alive as long as the file is served.
    pub temp: Option<TempMedia>,
}

/// Probe, decide, and remux when the decision says so, for a Cast device.
pub fn prepare(
    ffmpeg: &Ffmpeg,
    path: &Path,
    tier: DeviceTier,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(f64),
) -> Result<Prepared, PrepareError> {
    prepare_for(ffmpeg, path, &Target::Cast(tier), cancel, progress)
}

/// [`prepare`] for either kind of receiver.
pub fn prepare_for(
    ffmpeg: &Ffmpeg,
    path: &Path,
    target: &Target,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(f64),
) -> Result<Prepared, PrepareError> {
    prepare_with(ffmpeg, path, target, Transcoding::Never, cancel, progress)
}

/// [`prepare_for`] that may re-encode, as far as `mode` allows.
pub fn prepare_with(
    ffmpeg: &Ffmpeg,
    path: &Path,
    target: &Target,
    mode: Transcoding,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(f64),
) -> Result<Prepared, PrepareError> {
    let facts = probe(ffmpeg, path, cancel)?;
    let decision = match target {
        Target::Cast(tier) => decide(&facts, *tier),
        Target::Dlna(profile) => decide_dlna(&facts, profile),
    };
    let tier = match target {
        Target::Cast(tier) => Some(*tier),
        Target::Dlna(_) => None,
    };
    let decision = with_transcoding(&facts, decision, mode, tier);
    let content_type = content_type(&facts, &decision, path);
    match &decision.action {
        Action::Direct => Ok(Prepared {
            path: path.to_path_buf(),
            content_type,
            decision,
            facts,
            temp: None,
        }),
        Action::Remux { audio_stream } => {
            let temp = remux(ffmpeg, path, &facts, *audio_stream, cancel, progress)?;
            Ok(Prepared {
                path: temp.path().to_path_buf(),
                content_type,
                decision,
                facts,
                temp: Some(temp),
            })
        }
        Action::Transcode {
            video,
            audio_stream,
        } => {
            let temp = transcode(
                ffmpeg,
                path,
                &facts,
                *video,
                *audio_stream,
                cancel,
                progress,
            )?;
            Ok(Prepared {
                path: temp.path().to_path_buf(),
                content_type,
                decision,
                facts,
                temp: Some(temp),
            })
        }
        Action::Unsupported(blockers) => Err(PrepareError::NeedsReencode(blockers.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(codec: &str) -> VideoFacts {
        VideoFacts {
            stream: 0,
            codec: codec.into(),
            profile: None,
            pix_fmt: Some("yuv420p".into()),
            level: Some(41),
            width: Some(1920),
            height: Some(1080),
            interlaced: false,
        }
    }

    fn audio(stream: usize, codec: &str) -> AudioFacts {
        AudioFacts {
            stream,
            codec: codec.into(),
            channels: Some(2),
        }
    }

    fn facts(container: Container, v: Option<VideoFacts>, a: Vec<AudioFacts>) -> MediaFacts {
        MediaFacts {
            container,
            duration: 10.0,
            video: v,
            audio: a,
            bit_rate: None,
        }
    }

    fn action(f: &MediaFacts, tier: DeviceTier) -> Action {
        decide(f, tier).action
    }

    #[test]
    fn a_playable_file_that_is_too_heavy_is_re_encoded_when_that_is_allowed() {
        let ok = decide(
            &facts(Container::Mp4, Some(video("h264")), vec![audio(1, "aac")]),
            DeviceTier::Unknown,
        );
        let plain = facts(Container::Mp4, Some(video("h264")), vec![audio(1, "aac")]);
        let same = with_transcoding(
            &plain,
            ok.clone(),
            Transcoding::Needed,
            Some(DeviceTier::Unknown),
        );
        assert_eq!(same.action, Action::Direct);
        let mut big = plain.clone();
        big.video.as_mut().unwrap().width = Some(3840);
        big.video.as_mut().unwrap().height = Some(2160);
        let d = with_transcoding(
            &big,
            ok.clone(),
            Transcoding::Needed,
            Some(DeviceTier::Unknown),
        );
        assert!(matches!(d.action, Action::Transcode { video: true, .. }));
        // A model known to play 4K takes it as it is.
        let d = with_transcoding(
            &big,
            ok.clone(),
            Transcoding::Needed,
            Some(DeviceTier::Ultra),
        );
        assert_eq!(d.action, Action::Direct);
        let mut fast = plain.clone();
        fast.bit_rate = Some(35_000_000);
        let d = with_transcoding(
            &fast,
            ok.clone(),
            Transcoding::Needed,
            Some(DeviceTier::Ultra),
        );
        assert!(matches!(d.action, Action::Transcode { .. }));
        let mut fields = plain;
        fields.video.as_mut().unwrap().interlaced = true;
        let d = with_transcoding(
            &fields,
            ok.clone(),
            Transcoding::Needed,
            Some(DeviceTier::Basic),
        );
        assert!(matches!(d.action, Action::Transcode { .. }));
        // Never re-encodes, whatever the file is.
        let d = with_transcoding(&fields, ok, Transcoding::Never, Some(DeviceTier::Basic));
        assert_eq!(d.action, Action::Direct);
    }

    #[test]
    fn h264_aac_mp4_goes_as_it_is_on_every_model() {
        let f = facts(Container::Mp4, Some(video("h264")), vec![audio(1, "aac")]);
        for tier in [
            DeviceTier::Unknown,
            DeviceTier::Basic,
            DeviceTier::Ultra,
            DeviceTier::Streamer,
        ] {
            assert_eq!(
                decide(&f, tier),
                Decision {
                    action: Action::Direct,
                    risks: vec![]
                },
                "{tier:?}"
            );
        }
    }

    #[test]
    fn matroska_is_copied_into_an_mp4() {
        let f = facts(
            Container::Matroska,
            Some(video("h264")),
            vec![audio(1, "aac"), audio(2, "ac3")],
        );
        assert_eq!(
            action(&f, DeviceTier::Unknown),
            Action::Remux {
                audio_stream: Some(1)
            }
        );
        let silent = facts(Container::Matroska, Some(video("h264")), vec![]);
        assert_eq!(
            action(&silent, DeviceTier::Unknown),
            Action::Remux { audio_stream: None }
        );
    }

    #[test]
    fn webm_is_direct_only_with_webm_codecs() {
        let ok = facts(Container::WebM, Some(video("vp9")), vec![audio(1, "opus")]);
        assert_eq!(action(&ok, DeviceTier::Ultra), Action::Direct);
        let odd = facts(Container::WebM, Some(video("av1")), vec![audio(1, "aac")]);
        assert_eq!(
            action(&odd, DeviceTier::Streamer),
            Action::Remux {
                audio_stream: Some(1)
            }
        );
    }

    #[test]
    fn hevc_is_certain_on_an_ultra_a_gamble_on_unknown_and_refused_on_a_display() {
        let f = facts(Container::Mp4, Some(video("hevc")), vec![audio(1, "aac")]);
        assert_eq!(decide(&f, DeviceTier::Ultra).risks, vec![]);
        let d = decide(&f, DeviceTier::Unknown);
        assert_eq!(d.action, Action::Direct);
        assert_eq!(d.risks, vec![Risk::Hevc]);
        assert!(d.is_a_gamble());
        let d = decide(&f, DeviceTier::Basic);
        assert_eq!(
            d.action,
            Action::Unsupported(vec![Blocker::VideoNotOnDevice("hevc".into())])
        );
        assert!(!d.is_a_gamble());
    }

    #[test]
    fn mkv_with_hevc_is_copied_and_still_a_gamble() {
        let f = facts(
            Container::Matroska,
            Some(video("hevc")),
            vec![audio(1, "aac")],
        );
        let d = decide(&f, DeviceTier::Unknown);
        assert_eq!(
            d.action,
            Action::Remux {
                audio_stream: Some(1)
            }
        );
        assert_eq!(d.risks, vec![Risk::Hevc]);
    }

    #[test]
    fn av1_only_on_the_streamer() {
        let f = facts(Container::Mp4, Some(video("av1")), vec![audio(1, "opus")]);
        assert_eq!(decide(&f, DeviceTier::Streamer).risks, vec![]);
        assert_eq!(decide(&f, DeviceTier::Unknown).risks, vec![Risk::Av1]);
        assert!(matches!(
            action(&f, DeviceTier::Ultra),
            Action::Unsupported(_)
        ));
    }

    #[test]
    fn ten_bit_h264_and_old_codecs_need_a_reencode() {
        let mut v = video("h264");
        v.pix_fmt = Some("yuv420p10le".into());
        v.profile = Some("High 10".into());
        let f = facts(Container::Mp4, Some(v), vec![audio(1, "aac")]);
        assert_eq!(
            action(&f, DeviceTier::Ultra),
            Action::Unsupported(vec![Blocker::H264Profile("High 10".into())])
        );
        for codec in ["mpeg2video", "mpeg4", "wmv3", "prores"] {
            let f = facts(
                Container::Matroska,
                Some(video(codec)),
                vec![audio(1, "aac")],
            );
            assert_eq!(
                action(&f, DeviceTier::Ultra),
                Action::Unsupported(vec![Blocker::VideoCodec(codec.into())])
            );
        }
    }

    #[test]
    fn a_high_h264_level_is_a_gamble() {
        let mut v = video("h264");
        v.level = Some(51);
        let f = facts(Container::Mp4, Some(v), vec![audio(1, "aac")]);
        assert_eq!(
            decide(&f, DeviceTier::Unknown).risks,
            vec![Risk::HighLevel(51)]
        );
    }

    #[test]
    fn audio_picks_a_playable_track_or_gives_up() {
        // DTS first: another track is copied instead.
        let f = facts(
            Container::Mp4,
            Some(video("h264")),
            vec![audio(1, "dts"), audio(2, "aac")],
        );
        assert_eq!(
            action(&f, DeviceTier::Unknown),
            Action::Remux {
                audio_stream: Some(2)
            }
        );
        // Only DTS.
        let f = facts(Container::Mp4, Some(video("h264")), vec![audio(1, "dts")]);
        assert_eq!(
            action(&f, DeviceTier::Unknown),
            Action::Unsupported(vec![Blocker::AudioCodec("dts".into())])
        );
        // AC-3 alone is passed through: a gamble, not a refusal.
        let f = facts(Container::Mp4, Some(video("h264")), vec![audio(1, "ac3")]);
        let d = decide(&f, DeviceTier::Unknown);
        assert_eq!(d.action, Action::Direct);
        assert_eq!(d.risks, vec![Risk::Passthrough("ac3".into())]);
        // A safe track is preferred over AC-3 when it is not first.
        let f = facts(
            Container::Matroska,
            Some(video("h264")),
            vec![audio(1, "ac3"), audio(2, "opus")],
        );
        assert_eq!(
            action(&f, DeviceTier::Unknown),
            Action::Remux {
                audio_stream: Some(2)
            }
        );
    }

    #[test]
    fn what_an_mp4_cannot_hold_is_refused() {
        let f = facts(
            Container::Matroska,
            Some(video("vp8")),
            vec![audio(1, "vorbis")],
        );
        assert_eq!(
            action(&f, DeviceTier::Unknown),
            Action::Unsupported(vec![
                Blocker::NotInMp4("vp8".into()),
                Blocker::NotInMp4("vorbis".into())
            ])
        );
    }

    #[test]
    fn audio_files_and_audio_only_devices() {
        let mp3 = facts(
            Container::AudioFile("mp3".into()),
            None,
            vec![audio(0, "mp3")],
        );
        assert_eq!(action(&mp3, DeviceTier::AudioOnly), Action::Direct);
        let mp4 = facts(Container::Mp4, Some(video("h264")), vec![audio(1, "aac")]);
        assert_eq!(
            action(&mp4, DeviceTier::AudioOnly),
            Action::Unsupported(vec![Blocker::NoScreen])
        );
    }

    #[test]
    fn models_map_to_tiers() {
        use DeviceTier::*;
        let t = |m| tier_from_model(Some(m));
        assert_eq!(t("Chromecast Ultra"), Ultra);
        assert_eq!(t("Google TV Streamer"), Streamer);
        assert_eq!(t("Nest Hub"), Basic);
        assert_eq!(t("Google Nest Hub Max"), Basic);
        assert_eq!(t("Chromecast Audio"), AudioOnly);
        assert_eq!(t("Chromecast"), Unknown);
        assert_eq!(t("Fire TV"), Unknown);
        assert_eq!(tier_from_model(None), Unknown);
    }

    #[test]
    fn content_types() {
        let mp4 = facts(Container::Mp4, Some(video("h264")), vec![]);
        let direct = Decision {
            action: Action::Direct,
            risks: vec![],
        };
        assert_eq!(content_type(&mp4, &direct, Path::new("a.mp4")), "video/mp4");
        let mkv = facts(Container::Matroska, Some(video("h264")), vec![]);
        let remux = Decision {
            action: Action::Remux { audio_stream: None },
            risks: vec![],
        };
        assert_eq!(content_type(&mkv, &remux, Path::new("a.mkv")), "video/mp4");
        let webm = facts(Container::WebM, Some(video("vp9")), vec![]);
        assert_eq!(
            content_type(&webm, &direct, Path::new("a.webm")),
            "video/webm"
        );
    }

    #[test]
    fn remux_arguments_pick_streams_and_tag_hevc() {
        let f = facts(
            Container::Matroska,
            Some(VideoFacts {
                stream: 0,
                ..video("hevc")
            }),
            vec![audio(2, "aac")],
        );
        let args: Vec<String> =
            remux_args(Path::new("/in.mkv"), Path::new("/out.mp4"), &f, Some(2))
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
        let line = args.join(" ");
        assert!(line.contains("-i /in.mkv -map 0:0 -map 0:2 -sn -dn -c copy -tag:v hvc1 -movflags +faststart -f mp4 /out.mp4"), "{line}");
        let f = facts(Container::Matroska, Some(video("h264")), vec![]);
        let line = remux_args(Path::new("/in.mkv"), Path::new("/o.mp4"), &f, None)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            !line.contains("hvc1") && line.matches("-map").count() == 1,
            "{line}"
        );
    }

    #[test]
    fn a_transport_stream_is_copied_into_an_mp4_for_a_chromecast() {
        let d = decide(
            &facts(
                Container::MpegTs,
                Some(video("h264")),
                vec![audio(1, "aac")],
            ),
            DeviceTier::Unknown,
        );
        assert!(matches!(d.action, Action::Remux { .. }), "{d:?}");
    }

    fn dlna(f: &MediaFacts) -> Decision {
        decide_dlna(f, &DlnaProfile::default())
    }

    #[test]
    fn dlna_takes_h264_aac_mp4_and_mpeg_ts_as_they_are() {
        for c in [Container::Mp4, Container::MpegTs] {
            let d = dlna(&facts(c, Some(video("h264")), vec![audio(1, "aac")]));
            assert_eq!(
                d,
                Decision {
                    action: Action::Direct,
                    risks: vec![]
                }
            );
        }
        let ac3 = dlna(&facts(
            Container::Mp4,
            Some(video("h264")),
            vec![audio(1, "ac3")],
        ));
        assert_eq!(ac3.action, Action::Direct);
        assert_eq!(ac3.risks, vec![Risk::Passthrough("ac3".into())]);
        assert!(ac3.is_a_gamble());
    }

    #[test]
    fn dlna_copies_an_mkv_into_an_mp4_unless_the_renderer_takes_mkv() {
        let f = facts(
            Container::Matroska,
            Some(video("h264")),
            vec![audio(1, "aac")],
        );
        assert_eq!(
            dlna(&f).action,
            Action::Remux {
                audio_stream: Some(1)
            }
        );
        let lenient = DlnaProfile {
            mkv_direct: true,
            ..DlnaProfile::default()
        };
        assert_eq!(decide_dlna(&f, &lenient).action, Action::Direct);
        // The first audio track is DTS, the second AAC: the copy keeps the AAC one.
        let f = facts(
            Container::Matroska,
            Some(video("h264")),
            vec![audio(1, "dts"), audio(2, "aac")],
        );
        assert_eq!(
            dlna(&f).action,
            Action::Remux {
                audio_stream: Some(2)
            }
        );
        // Even a lenient renderer gets a copy when it would otherwise be given the DTS track.
        assert_eq!(
            decide_dlna(&f, &lenient).action,
            Action::Remux {
                audio_stream: Some(2)
            }
        );
    }

    #[test]
    fn dlna_tries_hevc_vp9_and_the_old_containers_and_gives_up_on_what_it_cannot_copy() {
        let hevc = dlna(&facts(
            Container::Mp4,
            Some(video("hevc")),
            vec![audio(1, "aac")],
        ));
        assert_eq!(hevc.action, Action::Direct);
        assert_eq!(hevc.risks, vec![Risk::Hevc]);
        let webm = dlna(&facts(
            Container::WebM,
            Some(video("vp9")),
            vec![audio(1, "opus")],
        ));
        assert_eq!(webm.action, Action::Direct);
        assert!(webm.risks.contains(&Risk::Container("webm".into())));
        let avi = dlna(&facts(
            Container::Other("avi".into()),
            Some(video("mpeg4")),
            vec![audio(1, "mp3")],
        ));
        assert_eq!(avi.action, Action::Direct);
        assert_eq!(
            avi.risks,
            vec![
                Risk::Container("mpeg4".into()),
                Risk::Container("avi".into())
            ]
        );
        // MPEG-2 in a transport stream is what recorders make: certain.
        let ts = dlna(&facts(
            Container::MpegTs,
            Some(video("mpeg2video")),
            vec![audio(1, "mp2")],
        ));
        assert_eq!(
            ts,
            Decision {
                action: Action::Direct,
                risks: vec![]
            }
        );
        // MPEG-2 in an mkv cannot be helped, nor can 10 bit H.264 or a DTS-only file.
        for f in [
            facts(
                Container::Matroska,
                Some(video("mpeg2video")),
                vec![audio(1, "aac")],
            ),
            facts(
                Container::Mp4,
                Some(VideoFacts {
                    pix_fmt: Some("yuv420p10le".into()),
                    ..video("h264")
                }),
                vec![audio(1, "aac")],
            ),
            facts(Container::Mp4, Some(video("h264")), vec![audio(1, "dts")]),
        ] {
            assert!(matches!(dlna(&f).action, Action::Unsupported(_)), "{f:?}");
        }
        // VP8 cannot be copied into an mp4, so an mkv holding it is not sent.
        let vp8 = facts(
            Container::Matroska,
            Some(video("vp8")),
            vec![audio(1, "aac")],
        );
        assert!(matches!(dlna(&vp8).action, Action::Unsupported(_)));
    }

    #[test]
    fn dlna_sends_audio_files_whole() {
        let flac = dlna(&facts(
            Container::AudioFile("flac".into()),
            None,
            vec![audio(0, "flac")],
        ));
        assert_eq!(
            flac,
            Decision {
                action: Action::Direct,
                risks: vec![]
            }
        );
        let m4a = dlna(&facts(Container::Mp4, None, vec![audio(0, "aac")]));
        assert_eq!(m4a.action, Action::Direct);
    }
}
