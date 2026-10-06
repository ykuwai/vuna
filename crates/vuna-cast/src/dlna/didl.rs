//! DIDL-Lite, the metadata that goes with the URL in `SetAVTransportURI`: a title, a class, and
//! one `res` per resource with its `protocolInfo`. Some renderers play without it, but many show
//! nothing, or refuse, when it is missing or does not parse.
//!
//! Every value goes through [`xml::escape`] here, once. The finished document is then an
//! argument of the SOAP action and is escaped a second time there ([`super::soap::envelope`]).

use super::profile::{DlnaProfile, content_features};
use super::soap::format_time;
use super::xml::escape;

/// An external subtitle offered next to the video.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DidlSubtitle {
    pub url: String,
    /// `srt`.
    pub kind: String,
}

/// What the metadata describes.
#[derive(Clone, Debug, PartialEq)]
pub struct DidlItem {
    pub title: String,
    pub url: String,
    pub mime: String,
    pub size: Option<u64>,
    /// Seconds.
    pub duration: Option<f64>,
    pub resolution: Option<(u32, u32)>,
    /// `DLNA.ORG_PN`, already decided by the caller (see [`DlnaProfile::send_profile_name`]).
    pub profile_name: Option<String>,
    pub subtitle: Option<DidlSubtitle>,
}

fn class_of(mime: &str) -> &'static str {
    if mime.starts_with("audio/") {
        "object.item.audioItem.musicTrack"
    } else if mime.starts_with("image/") {
        "object.item.imageItem.photo"
    } else {
        "object.item.videoItem"
    }
}

/// The whole `protocolInfo` of the main resource.
pub fn protocol_info(mime: &str, profile_name: Option<&str>) -> String {
    format!("http-get:*:{mime}:{}", content_features(profile_name))
}

/// The DIDL-Lite document, as plain XML text.
pub fn build(item: &DidlItem, profile: &DlnaProfile) -> String {
    let mut s = String::with_capacity(768);
    s.push_str(concat!(
        r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/""#,
        r#" xmlns:dc="http://purl.org/dc/elements/1.1/""#,
        r#" xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/""#,
        r#" xmlns:dlna="urn:schemas-dlna-org:metadata-1-0/""#,
        r#" xmlns:sec="http://www.sec.co.kr/""#,
        r#" xmlns:pv="http://www.pv.com/pvns/">"#
    ));
    s.push_str(r#"<item id="0" parentID="-1" restricted="1">"#);
    s.push_str(&format!("<dc:title>{}</dc:title>", escape(&item.title)));
    s.push_str(&format!(
        "<upnp:class>{}</upnp:class>",
        class_of(&item.mime)
    ));
    let mut attrs = String::new();
    if let Some(size) = item.size {
        attrs.push_str(&format!(r#" size="{size}""#));
    }
    if let Some(d) = item.duration.filter(|d| *d > 0.0) {
        attrs.push_str(&format!(r#" duration="{}""#, hms_millis(d)));
    }
    if let Some((w, h)) = item.resolution {
        attrs.push_str(&format!(r#" resolution="{w}x{h}""#));
    }
    s.push_str(&format!(
        r#"<res protocolInfo="{}"{attrs}>{}</res>"#,
        escape(&protocol_info(&item.mime, item.profile_name.as_deref())),
        escape(&item.url)
    ));
    if let Some(sub) = &item.subtitle {
        let mime = subtitle_mime(&sub.kind);
        s.push_str(&format!(
            r#"<res protocolInfo="http-get:*:{}:*">{}</res>"#,
            escape(mime),
            escape(&sub.url)
        ));
        if profile.caption_tags {
            let kind = escape(&sub.kind);
            let url = escape(&sub.url);
            s.push_str(&format!(
                r#"<sec:CaptionInfoEx sec:type="{kind}">{url}</sec:CaptionInfoEx>"#
            ));
            s.push_str(&format!(
                r#"<sec:CaptionInfo sec:type="{kind}">{url}</sec:CaptionInfo>"#
            ));
            s.push_str(&format!("<pv:subtitleFileUri>{url}</pv:subtitleFileUri>"));
            s.push_str(&format!(
                "<pv:subtitleFileType>{kind}</pv:subtitleFileType>"
            ));
        }
    }
    s.push_str("</item></DIDL-Lite>");
    s
}

fn subtitle_mime(kind: &str) -> &'static str {
    match kind {
        "srt" => "text/srt",
        "vtt" => "text/vtt",
        _ => "text/plain",
    }
}

/// `H:MM:SS.mmm`, the form of the `duration` attribute.
fn hms_millis(secs: f64) -> String {
    let whole = format_time(secs.floor());
    let ms = ((secs - secs.floor()) * 1000.0).round().min(999.0) as u32;
    format!("{whole}.{ms:03}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dlna::xml;

    fn item() -> DidlItem {
        DidlItem {
            title: "a & <b> \"c\" 日本語".into(),
            url: "http://192.168.1.2:5000/c/tok/video.mp4".into(),
            mime: "video/mp4".into(),
            size: Some(12345),
            duration: Some(83.25),
            resolution: Some((1920, 1080)),
            profile_name: None,
            subtitle: None,
        }
    }

    #[test]
    fn the_title_survives_one_and_two_rounds_of_escaping() {
        let didl = build(&item(), &DlnaProfile::default());
        let root = xml::parse(&didl).unwrap();
        assert_eq!(root.find("title").unwrap().text, "a & <b> \"c\" 日本語");
        // As the SOAP argument: escaped once more, read back as text, then as DIDL.
        let env = crate::dlna::soap::envelope(
            "urn:schemas-upnp-org:service:AVTransport:1",
            "SetAVTransportURI",
            &[("CurrentURIMetaData", &didl)],
        );
        let outer = xml::parse(&env).unwrap();
        let meta = &outer.find("CurrentURIMetaData").unwrap().text;
        assert_eq!(meta, &didl);
        let inner = xml::parse(meta).unwrap();
        assert_eq!(inner.find("title").unwrap().text, "a & <b> \"c\" 日本語");
    }

    #[test]
    fn the_resource_has_protocol_info_and_attributes() {
        let didl = build(&item(), &DlnaProfile::default());
        let root = xml::parse(&didl).unwrap();
        let res = root.find("res").unwrap();
        assert_eq!(res.text, "http://192.168.1.2:5000/c/tok/video.mp4");
        assert_eq!(res.attr("size"), Some("12345"));
        assert_eq!(res.attr("duration"), Some("0:01:23.250"));
        assert_eq!(res.attr("resolution"), Some("1920x1080"));
        let pi = res.attr("protocolInfo").unwrap();
        assert!(pi.starts_with("http-get:*:video/mp4:"));
        assert!(pi.contains("DLNA.ORG_OP=01"));
        assert!(!pi.contains("DLNA.ORG_PN"));
        assert_eq!(root.find("class").unwrap().text, "object.item.videoItem");
    }

    #[test]
    fn a_profile_name_goes_into_the_fourth_field() {
        let mut i = item();
        i.profile_name = Some("AVC_MP4_HP_HD_AAC".into());
        let didl = build(&i, &DlnaProfile::default());
        let root = xml::parse(&didl).unwrap();
        let pi = root
            .find("res")
            .unwrap()
            .attr("protocolInfo")
            .unwrap()
            .to_string();
        assert!(pi.contains(":DLNA.ORG_PN=AVC_MP4_HP_HD_AAC;DLNA.ORG_OP=01"));
    }

    #[test]
    fn the_subtitle_is_an_extra_resource_and_vendor_tags_only_when_asked() {
        let mut i = item();
        i.subtitle = Some(DidlSubtitle {
            url: "http://192.168.1.2:5000/c/tok/sub.srt?x=1&y=2".into(),
            kind: "srt".into(),
        });
        let plain = xml::parse(&build(&i, &DlnaProfile::default())).unwrap();
        let ress: Vec<_> = plain
            .children_named("item")
            .next()
            .unwrap()
            .children_named("res")
            .collect();
        assert_eq!(ress.len(), 2);
        assert_eq!(ress[1].attr("protocolInfo"), Some("http-get:*:text/srt:*"));
        assert_eq!(
            ress[1].text,
            "http://192.168.1.2:5000/c/tok/sub.srt?x=1&y=2"
        );
        assert!(plain.find("CaptionInfoEx").is_none());
        let tagged = DlnaProfile {
            caption_tags: true,
            ..DlnaProfile::default()
        };
        let t = xml::parse(&build(&i, &tagged)).unwrap();
        assert_eq!(
            t.find("CaptionInfoEx").unwrap().text,
            "http://192.168.1.2:5000/c/tok/sub.srt?x=1&y=2"
        );
        assert_eq!(t.find("subtitleFileType").unwrap().text, "srt");
    }

    #[test]
    fn audio_and_images_get_their_classes() {
        let mut i = item();
        i.mime = "audio/mpeg".into();
        let a = xml::parse(&build(&i, &DlnaProfile::default())).unwrap();
        assert_eq!(
            a.find("class").unwrap().text,
            "object.item.audioItem.musicTrack"
        );
        i.mime = "image/jpeg".into();
        let p = xml::parse(&build(&i, &DlnaProfile::default())).unwrap();
        assert_eq!(p.find("class").unwrap().text, "object.item.imageItem.photo");
    }

    #[test]
    fn a_control_character_in_a_file_name_does_not_break_the_document() {
        let mut i = item();
        i.title = "bad\u{0}\u{8}name".into();
        let root = xml::parse(&build(&i, &DlnaProfile::default())).unwrap();
        assert_eq!(root.find("title").unwrap().text, "badname");
    }
}
