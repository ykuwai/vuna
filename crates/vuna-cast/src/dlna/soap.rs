//! SOAP, the way UPnP uses it: one POST per action, the action named in `SOAPACTION`, the
//! arguments as child elements in a fixed order, and a `UPnPError` inside a SOAP fault when the
//! device says no.
//!
//! The service type string is the one the description carried (`AVTransport:1`, `:2` ...), used
//! for both `SOAPACTION` and the `xmlns` of the action element, since a device that advertises
//! version 2 can refuse a version 1 action.

use super::desc::ServiceInfo;
use super::http;
use super::xml::{self, escape};
use crate::receiver::CastError;
use std::collections::HashMap;
use std::io;
use std::time::Duration;

/// `SOAPACTION` header value, with its quotes.
pub fn action_header(service_type: &str, action: &str) -> String {
    format!("\"{service_type}#{action}\"")
}

/// The request body. Values are escaped here, once; an argument that is itself XML (the DIDL-Lite
/// of `SetAVTransportURI`) is passed as plain text and is escaped a second time by this, which
/// is what the protocol calls for.
pub fn envelope(service_type: &str, action: &str, args: &[(&str, &str)]) -> String {
    let mut s = String::with_capacity(256);
    s.push_str(r#"<?xml version="1.0" encoding="utf-8"?>"#);
    s.push_str(r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body>"#);
    s.push_str(&format!(
        r#"<u:{action} xmlns:u="{}">"#,
        escape(service_type)
    ));
    for (name, value) in args {
        s.push_str(&format!("<{name}>{}</{name}>", escape(value)));
    }
    s.push_str(&format!("</u:{action}></s:Body></s:Envelope>"));
    s
}

/// Why an action did not give an answer.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SoapError {
    #[error("the device could not be reached: {0}")]
    Io(io::ErrorKind, String),
    #[error("HTTP {0}")]
    Http(u16),
    /// The device answered with a `UPnPError`.
    #[error("UPnP error {code}: {description}")]
    Upnp { code: u32, description: String },
    #[error("the answer could not be read: {0}")]
    Bad(String),
}

impl SoapError {
    pub fn upnp_code(&self) -> Option<u32> {
        match self {
            SoapError::Upnp { code, .. } => Some(*code),
            _ => None,
        }
    }

    /// The error as the app sees it. The codes that mean "this media is no good for me" (714
    /// illegal MIME type, 715 content busy, 716 resource not found) are [`CastError::Media`],
    /// which is what makes the send count as a gamble that failed.
    pub fn to_cast_error(&self) -> CastError {
        match self {
            SoapError::Io(kind, m) => match kind {
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => CastError::Timeout,
                io::ErrorKind::ConnectionRefused
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::NotConnected
                | io::ErrorKind::HostUnreachable
                | io::ErrorKind::NetworkUnreachable
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::UnexpectedEof => CastError::Disconnected,
                _ => CastError::Other(m.clone()),
            },
            SoapError::Upnp { code, description } => match code {
                714..=716 => CastError::Media(format!("UPnP {code} {description}")),
                _ => CastError::Protocol(format!("UPnP {code} {description}")),
            },
            SoapError::Http(s) => CastError::Protocol(format!("HTTP {s}")),
            SoapError::Bad(m) => CastError::Protocol(m.clone()),
        }
    }
}

/// The out arguments of an answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply(HashMap<String, String>);

impl Reply {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }
}

/// Reads the answer to `action` (`status` is the HTTP status, `body` its body).
pub fn parse_reply(status: u16, body: &str) -> Result<Reply, SoapError> {
    let Ok(root) = xml::parse(body) else {
        return Err(if status == 200 {
            SoapError::Bad("the answer is not XML".into())
        } else {
            SoapError::Http(status)
        });
    };
    if let Some(fault) = root.find("Fault") {
        let code = fault
            .find("errorCode")
            .and_then(|n| n.text.parse::<u32>().ok());
        let description = fault
            .find("errorDescription")
            .map(|n| n.text.clone())
            .or_else(|| fault.child_text("faultstring").map(str::to_owned))
            .unwrap_or_default();
        return Err(match code {
            Some(code) => SoapError::Upnp { code, description },
            None => SoapError::Bad(format!("SOAP fault {description}")),
        });
    }
    if status != 200 {
        return Err(SoapError::Http(status));
    }
    let response = root
        .child("Body")
        .and_then(|b| b.children.iter().find(|c| c.name.ends_with("Response")))
        .ok_or_else(|| SoapError::Bad("no response element".into()))?;
    Ok(Reply(
        response
            .children
            .iter()
            .map(|c| (c.name.clone(), c.text.clone()))
            .collect(),
    ))
}

/// Calls `action` on `service` and waits for the answer.
pub fn call(
    service: &ServiceInfo,
    action: &str,
    args: &[(&str, &str)],
    timeout: Duration,
) -> Result<Reply, SoapError> {
    let body = envelope(&service.service_type, action, args);
    let soap_action = action_header(&service.service_type, action);
    let reply = http::request(
        &service.control_url,
        "POST",
        &[
            ("Content-Type", "text/xml; charset=\"utf-8\""),
            ("SOAPACTION", &soap_action),
        ],
        body.as_bytes(),
        timeout,
    )
    .map_err(|e| SoapError::Io(e.kind(), e.to_string()))?;
    parse_reply(reply.status, &reply.text())
}

/// `H:MM:SS`, the form `REL_TIME` takes. Fractions are cut off: some renderers refuse them.
pub fn format_time(secs: f64) -> String {
    let total = if secs.is_finite() && secs > 0.0 {
        secs.round() as u64
    } else {
        0
    };
    format!(
        "{}:{:02}:{:02}",
        total / 3600,
        (total / 60) % 60,
        total % 60
    )
}

/// Reads `H:MM:SS`, `HH:MM:SS.mmm` and `H:MM:SS.F0/F1`. Empty text, `NOT_IMPLEMENTED` and
/// anything else that is not a time give `None`.
pub fn parse_time(text: &str) -> Option<f64> {
    let t = text.trim().trim_start_matches('+');
    if t.is_empty() {
        return None;
    }
    let (whole, frac) = match t.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (t, None),
    };
    let mut parts = whole.split(':');
    let h: u64 = parts.next()?.trim().parse().ok()?;
    let m: u64 = parts.next()?.trim().parse().ok()?;
    let s: u64 = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() || m >= 60 || s >= 60 {
        return None;
    }
    let mut secs = (h * 3600 + m * 60 + s) as f64;
    if let Some(f) = frac {
        if let Some((n, d)) = f.split_once('/') {
            let (n, d): (f64, f64) = (n.trim().parse().ok()?, d.trim().parse().ok()?);
            if d > 0.0 {
                secs += n / d;
            }
        } else {
            let digits: String = f.chars().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty() {
                secs += format!("0.{digits}").parse::<f64>().ok()?;
            }
        }
    }
    Some(secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_names_the_service_and_escapes_values() {
        let e = envelope(
            "urn:schemas-upnp-org:service:AVTransport:2",
            "SetAVTransportURI",
            &[
                ("InstanceID", "0"),
                ("CurrentURI", "http://10.0.0.1/a?b=1&c=2"),
                (
                    "CurrentURIMetaData",
                    "<DIDL-Lite><dc:title>a &amp; b</dc:title></DIDL-Lite>",
                ),
            ],
        );
        assert!(e.contains(
            r#"<u:SetAVTransportURI xmlns:u="urn:schemas-upnp-org:service:AVTransport:2">"#
        ));
        assert!(e.contains("<InstanceID>0</InstanceID>"));
        assert!(e.contains("b=1&amp;c=2"));
        // The metadata is text inside the SOAP body: parsing the envelope gives the DIDL back.
        let root = xml::parse(&e).unwrap();
        let meta = root.find("CurrentURIMetaData").unwrap();
        assert_eq!(
            meta.text,
            "<DIDL-Lite><dc:title>a &amp; b</dc:title></DIDL-Lite>"
        );
        assert_eq!(
            action_header("urn:x:service:AVTransport:1", "Play"),
            "\"urn:x:service:AVTransport:1#Play\""
        );
    }

    #[test]
    fn a_normal_answer_gives_its_out_arguments() {
        let body = r#"<?xml version="1.0"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">
<s:Body><u:GetTransportInfoResponse xmlns:u="urn:schemas-upnp-org:service:AVTransport:1">
<CurrentTransportState>PLAYING</CurrentTransportState><CurrentTransportStatus>OK</CurrentTransportStatus><CurrentSpeed>1</CurrentSpeed>
</u:GetTransportInfoResponse></s:Body></s:Envelope>"#;
        let r = parse_reply(200, body).unwrap();
        assert_eq!(r.get("CurrentTransportState"), Some("PLAYING"));
        assert_eq!(r.get("CurrentSpeed"), Some("1"));
        assert_eq!(r.get("Nope"), None);
        // An empty response element (Play, Stop) is fine too.
        let empty = r#"<s:Envelope xmlns:s="x"><s:Body><u:PlayResponse xmlns:u="y"/></s:Body></s:Envelope>"#;
        assert!(parse_reply(200, empty).is_ok());
    }

    #[test]
    fn a_upnp_error_inside_a_fault_is_read_with_its_code() {
        let body = r#"<?xml version="1.0"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><SOAP-ENV:Fault>
<faultcode>SOAP-ENV:Client</faultcode><faultstring>UPnPError</faultstring>
<detail><UPnPError xmlns="urn:schemas-upnp-org:control-1-0"><errorCode>714</errorCode><errorDescription>Illegal MIME-type</errorDescription></UPnPError></detail>
</SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;
        let e = parse_reply(500, body).unwrap_err();
        assert_eq!(e.upnp_code(), Some(714));
        assert!(e.to_cast_error().is_media_problem());
        // The same fault with a 200 status is still a fault.
        assert_eq!(parse_reply(200, body).unwrap_err().upnp_code(), Some(714));
        let other = body.replace("714", "701");
        let e = parse_reply(500, &other).unwrap_err();
        assert!(matches!(e.to_cast_error(), CastError::Protocol(_)));
    }

    #[test]
    fn answers_that_are_not_soap() {
        assert_eq!(
            parse_reply(404, "<html>no</html>"),
            Err(SoapError::Http(404))
        );
        assert_eq!(parse_reply(500, ""), Err(SoapError::Http(500)));
        assert!(matches!(
            parse_reply(200, "garbage"),
            Err(SoapError::Bad(_))
        ));
        assert!(matches!(
            parse_reply(200, "<a><b/></a>"),
            Err(SoapError::Bad(_))
        ));
        assert_eq!(
            parse_reply(200, "<a><b/></a>").unwrap_err().to_cast_error(),
            CastError::Protocol("no response element".into())
        );
    }

    #[test]
    fn io_errors_map_to_timeout_or_disconnected() {
        let t = SoapError::Io(io::ErrorKind::TimedOut, "x".into());
        assert_eq!(t.to_cast_error(), CastError::Timeout);
        let r = SoapError::Io(io::ErrorKind::ConnectionRefused, "x".into());
        assert_eq!(r.to_cast_error(), CastError::Disconnected);
    }

    #[test]
    fn times_are_written_and_read_in_every_form_seen() {
        assert_eq!(format_time(0.0), "0:00:00");
        assert_eq!(format_time(59.6), "0:01:00");
        assert_eq!(format_time(3725.2), "1:02:05");
        assert_eq!(format_time(-4.0), "0:00:00");
        assert_eq!(format_time(f64::NAN), "0:00:00");
        assert_eq!(parse_time("0:01:23"), Some(83.0));
        assert_eq!(parse_time("00:01:23.500"), Some(83.5));
        assert_eq!(parse_time("1:00:00.0"), Some(3600.0));
        assert_eq!(parse_time("0:00:10.1/2"), Some(10.5));
        assert_eq!(parse_time("+0:00:05"), Some(5.0));
        assert_eq!(parse_time("NOT_IMPLEMENTED"), None);
        assert_eq!(parse_time(""), None);
        assert_eq!(parse_time("0:61:00"), None);
        assert_eq!(parse_time("1:2"), None);
        assert_eq!(parse_time("0:0:0:0"), None);
    }
}
