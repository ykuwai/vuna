//! What is known, or guessed, about one renderer: what it plays and which of the many DLNA
//! habits it needs. A device nobody has tried gets the cautious default (`DlnaProfile::default()`):
//! mp4 as it is, anything else copied into an mp4 first, formats that may fail are tried and
//! given up on when the device says no.
//!
//! The table of known devices is short on purpose. Everything marked [I] in the notes is a guess
//! from other players' reports and has to be confirmed on the real device (design chapter 6).

use super::desc::DlnaInfo;

/// How one renderer is treated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DlnaProfile {
    /// The renderer is known to take a Matroska file as it is (a receiver app built on a general
    /// player). When not, an mkv is copied into an mp4 first, which costs time and temporary
    /// disk but is what almost every renderer accepts.
    pub mkv_direct: bool,
    /// Put `DLNA.ORG_PN` in `protocolInfo` when the file is a known profile. Off by default: a
    /// strict renderer refuses a wrong profile name and a lenient one does not need it.
    pub send_profile_name: bool,
    /// Add the vendor tags for the external subtitle (`sec:CaptionInfoEx` and the `pv:` ones) next
    /// to the standard extra resource.
    pub caption_tags: bool,
    /// Send `Stop` before a new `SetAVTransportURI` when something is playing. Some renderers
    /// reject a new URI while they play, and none mind a stop first.
    pub stop_before_load: bool,
    /// The largest volume value of `RenderingControl` (0 is silence). 100 is what nearly every
    /// device has, the range in the device's SCPD is not read.
    pub volume_max: u32,
}

impl Default for DlnaProfile {
    fn default() -> DlnaProfile {
        DlnaProfile {
            mkv_direct: false,
            send_profile_name: false,
            caption_tags: false,
            stop_before_load: true,
            volume_max: 100,
        }
    }
}

impl DlnaProfile {
    /// The profile for a device, from its manufacturer, model name and friendly name.
    pub fn for_device(info: &DlnaInfo) -> DlnaProfile {
        let all = format!(
            "{} {} {}",
            info.manufacturer.as_deref().unwrap_or(""),
            info.model_name.as_deref().unwrap_or(""),
            info.friendly_name
        )
        .to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| all.contains(w));
        let mut p = DlnaProfile::default();
        // Receiver apps built on a general player take what the player takes. [I]
        if has(&[
            "bubbleupnp",
            "kodi",
            "xbmc",
            "jellyfin",
            "plex",
            "emby",
            "vlc",
        ]) {
            p.mkv_direct = true;
        }
        // Samsung's AllShare family reads `CaptionInfoEx`; others ignore tags they do not know. [I]
        if has(&["samsung"]) {
            p.caption_tags = true;
        }
        p
    }
}

/// The 4th field of `protocolInfo` and the value of `contentFeatures.dlna.org`.
/// `OP=01` says the server answers byte ranges, `CI=0` that the content is not converted on the
/// fly, and the flags `01700000...` are streaming transfer mode, background transfer mode,
/// connection stalling and DLNA 1.5, the combination widely used by servers that do not claim
/// more than they do.
pub fn content_features(profile_name: Option<&str>) -> String {
    let mut s = String::new();
    if let Some(pn) = profile_name {
        s.push_str(&format!("DLNA.ORG_PN={pn};"));
    }
    s.push_str("DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000");
    s
}

/// The DLNA media profile of a file whose codecs are known, for the combinations that are
/// certain enough. `None` means the field is left out. [I] The mp4 names come from the DLNA
/// guidelines as other servers use them and are unconfirmed on real devices.
pub fn profile_name(
    mime: &str,
    video: Option<&str>,
    audio: Option<&str>,
    width: Option<u32>,
) -> Option<String> {
    let name = match (mime, video, audio) {
        ("audio/mpeg", None, _) => "MP3",
        ("video/mp4", Some("h264"), Some("aac")) => match width {
            Some(w) if w <= 720 => "AVC_MP4_MP_SD_AAC_MULT5",
            Some(w) if w <= 1280 => "AVC_MP4_MP_HD_720p_AAC",
            Some(_) => "AVC_MP4_HP_HD_AAC",
            None => return None,
        },
        _ => return None,
    };
    Some(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dlna::desc::{parse_description, samples};
    use crate::dlna::http::HttpUrl;

    #[test]
    fn the_default_is_cautious() {
        let p = DlnaProfile::default();
        assert!(!p.mkv_direct && !p.send_profile_name && !p.caption_tags);
        assert!(p.stop_before_load);
    }

    #[test]
    fn known_names_change_the_profile() {
        let loc = HttpUrl::parse("http://10.0.0.7/d.xml").unwrap();
        let mut info = parse_description(samples::SIMPLE, &loc).unwrap();
        assert_eq!(DlnaProfile::for_device(&info), DlnaProfile::default());
        info.manufacturer = Some("SAMSUNG Electronics".into());
        assert!(DlnaProfile::for_device(&info).caption_tags);
        info.friendly_name = "BubbleUPnP Fire TV".into();
        assert!(DlnaProfile::for_device(&info).mkv_direct);
    }

    #[test]
    fn content_features_carry_range_support_and_safe_flags() {
        let f = content_features(None);
        assert_eq!(
            f,
            "DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000"
        );
        assert!(content_features(Some("MP3")).starts_with("DLNA.ORG_PN=MP3;DLNA.ORG_OP=01"));
        // 32 hex digits, as the flags field must be.
        let flags = f.rsplit('=').next().unwrap();
        assert_eq!(flags.len(), 32);
    }

    #[test]
    fn profile_names_only_where_certain() {
        assert_eq!(
            profile_name("audio/mpeg", None, Some("mp3"), None).as_deref(),
            Some("MP3")
        );
        assert_eq!(
            profile_name("video/mp4", Some("h264"), Some("aac"), Some(1920)).as_deref(),
            Some("AVC_MP4_HP_HD_AAC")
        );
        assert_eq!(
            profile_name("video/mp4", Some("hevc"), Some("aac"), Some(1920)),
            None
        );
        assert_eq!(
            profile_name("video/x-matroska", Some("h264"), Some("aac"), Some(1920)),
            None
        );
        assert_eq!(
            profile_name("video/mp4", Some("h264"), Some("aac"), None),
            None
        );
    }
}
