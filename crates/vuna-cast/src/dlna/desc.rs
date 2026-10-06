//! The device description XML: what a renderer is called and where its AVTransport and
//! RenderingControl services are controlled.
//!
//! Real descriptions differ in many ways that are handled here: the renderer may be nested in
//! a root device (a TV that is also a media server), the services are a list of which only two
//! matter, the control URL may be absolute, absolute-path or relative, `URLBase` may or may not
//! exist, and the service type may be version 1, 2 or 3 (the string found is used as it is in
//! every SOAP action). A control URL that points at another host than the device is refused:
//! a device cannot send vuna to some other machine.

use super::http::{self, HttpUrl};
use super::xml::{self, Node};
use crate::discovery::Device;
use crate::receiver::ReceiverKind;
use std::time::Duration;

pub const AV_TRANSPORT_PREFIX: &str = "urn:schemas-upnp-org:service:AVTransport:";
pub const RENDERING_CONTROL_PREFIX: &str = "urn:schemas-upnp-org:service:RenderingControl:";
const RENDERER_PREFIX: &str = "urn:schemas-upnp-org:device:MediaRenderer:";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceInfo {
    /// Exactly as the device wrote it, for `SOAPACTION` and the `xmlns` of the action.
    pub service_type: String,
    pub control_url: HttpUrl,
}

/// What is known about one DLNA renderer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DlnaInfo {
    /// The UDN (`uuid:...`), stable across restarts: it is [`Device::id`].
    pub udn: String,
    pub friendly_name: String,
    pub manufacturer: Option<String>,
    pub model_name: Option<String>,
    pub model_number: Option<String>,
    /// Where the description was fetched.
    pub location: HttpUrl,
    pub av_transport: ServiceInfo,
    pub rendering_control: Option<ServiceInfo>,
    /// `X_DLNADOC` (`DMR-1.50`, `M-DMR-1.00` ...). Empty for a plain UPnP renderer.
    pub dlna_docs: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum DescribeError {
    #[error("the description could not be fetched: {0}")]
    Fetch(String),
    #[error(transparent)]
    Xml(#[from] xml::XmlError),
    #[error("the device is not a media renderer")]
    NotARenderer,
    #[error("the renderer has no AVTransport service")]
    NoAvTransport,
    #[error("the description points at another host")]
    OtherHost,
}

/// Fetches and reads the description at `location`.
pub fn describe(location: &HttpUrl, timeout: Duration) -> Result<DlnaInfo, DescribeError> {
    let reply = http::request(location, "GET", &[], b"", timeout)
        .map_err(|e| DescribeError::Fetch(e.to_string()))?;
    if reply.status != 200 {
        return Err(DescribeError::Fetch(format!("HTTP {}", reply.status)));
    }
    parse_description(&reply.text(), location)
}

fn renderer(device: &Node) -> Option<&Node> {
    let is = device
        .child_text("deviceType")
        .is_some_and(|t| t.starts_with(RENDERER_PREFIX));
    if is {
        return Some(device);
    }
    device
        .child("deviceList")?
        .children_named("device")
        .find_map(renderer)
}

fn service(
    device: &Node,
    prefix: &str,
    base: &HttpUrl,
) -> Result<Option<ServiceInfo>, DescribeError> {
    let Some(list) = device.child("serviceList") else {
        return Ok(None);
    };
    for s in list.children_named("service") {
        let Some(ty) = s.child_text("serviceType") else {
            continue;
        };
        if !ty.starts_with(prefix) {
            continue;
        }
        let Some(control) = s.child_text("controlURL") else {
            continue;
        };
        let url = base.join(control).ok_or(DescribeError::OtherHost)?;
        if url.ip != base.ip {
            return Err(DescribeError::OtherHost);
        }
        return Ok(Some(ServiceInfo {
            service_type: ty.to_string(),
            control_url: url,
        }));
    }
    Ok(None)
}

pub fn parse_description(text: &str, location: &HttpUrl) -> Result<DlnaInfo, DescribeError> {
    let root = xml::parse(text)?;
    // `URLBase` (UPnP 1.0) is honoured when it is on the same host.
    let base = root
        .child_text("URLBase")
        .and_then(HttpUrl::parse)
        .filter(|b| b.ip == location.ip)
        .unwrap_or_else(|| location.clone());
    let device = root.child("device").ok_or(DescribeError::NotARenderer)?;
    let device = renderer(device).ok_or(DescribeError::NotARenderer)?;
    let av_transport =
        service(device, AV_TRANSPORT_PREFIX, &base)?.ok_or(DescribeError::NoAvTransport)?;
    let rendering_control = service(device, RENDERING_CONTROL_PREFIX, &base)?;
    let text_of = |n: &str| device.child_text(n).map(str::to_owned);
    let udn = text_of("UDN").unwrap_or_else(|| format!("{}:{}", location.ip, location.port));
    let model_name = text_of("modelName");
    let friendly_name = text_of("friendlyName")
        .or_else(|| model_name.clone())
        .unwrap_or_else(|| location.ip.to_string());
    let dlna_docs = device
        .children_named("X_DLNADOC")
        .map(|n| n.text.clone())
        .filter(|t| !t.is_empty())
        .collect();
    Ok(DlnaInfo {
        udn,
        friendly_name,
        manufacturer: text_of("manufacturer"),
        model_name,
        model_number: text_of("modelNumber"),
        location: location.clone(),
        av_transport,
        rendering_control,
        dlna_docs,
    })
}

impl DlnaInfo {
    /// The entry the app's device list shows.
    pub fn to_device(&self) -> Device {
        Device {
            id: self.udn.clone(),
            name: self.friendly_name.clone(),
            kind: ReceiverKind::Dlna,
            model: self.model_name.clone(),
            addrs: vec![self.location.ip],
            port: self.location.port,
        }
    }
}

#[cfg(test)]
pub(crate) mod samples {
    /// A plain renderer in the shape of an open source one (gmrender-resurrect, no URLBase,
    /// relative control URLs).
    pub const SIMPLE: &str = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0" xmlns:dlna="urn:schemas-dlna-org:device-1-0">
  <specVersion><major>1</major><minor>0</minor></specVersion>
  <device>
    <deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType>
    <friendlyName>Living room &amp; kitchen</friendlyName>
    <manufacturer>Example Co</manufacturer>
    <modelName>Renderer 9</modelName>
    <modelNumber>9.1</modelNumber>
    <UDN>uuid:11111111-2222-3333-4444-555555555555</UDN>
    <dlna:X_DLNADOC>DMR-1.50</dlna:X_DLNADOC>
    <serviceList>
      <service>
        <serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType>
        <serviceId>urn:upnp-org:serviceId:RenderingControl</serviceId>
        <SCPDURL>/upnp/rc.xml</SCPDURL>
        <controlURL>/upnp/control/rc</controlURL>
        <eventSubURL>/upnp/event/rc</eventSubURL>
      </service>
      <service>
        <serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType>
        <serviceId>urn:upnp-org:serviceId:AVTransport</serviceId>
        <SCPDURL>/upnp/avt.xml</SCPDURL>
        <controlURL>/upnp/control/avt</controlURL>
        <eventSubURL>/upnp/event/avt</eventSubURL>
      </service>
    </serviceList>
  </device>
</root>"#;

    /// A TV in the shape of a Samsung or LG one: URLBase, version 2 and 3 services, a connection
    /// manager in between, absolute control URLs, a Japanese name.
    pub const TV: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<root xmlns="urn:schemas-upnp-org:device-1-0">
  <specVersion><major>1</major><minor>0</minor></specVersion>
  <URLBase>http://192.168.1.50:7676/</URLBase>
  <device>
    <deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType>
    <friendlyName>[TV] リビング</friendlyName>
    <manufacturer>Vendor</manufacturer>
    <modelName>QE55</modelName>
    <UDN>uuid:aaaa</UDN>
    <serviceList>
      <service>
        <serviceType>urn:schemas-upnp-org:service:ConnectionManager:1</serviceType>
        <controlURL>/cm/control</controlURL>
      </service>
      <service>
        <serviceType>urn:schemas-upnp-org:service:RenderingControl:3</serviceType>
        <controlURL>http://192.168.1.50:7676/rc/control</controlURL>
      </service>
      <service>
        <serviceType>urn:schemas-upnp-org:service:AVTransport:2</serviceType>
        <controlURL>avt/control</controlURL>
      </service>
    </serviceList>
  </device>
</root>"#;

    /// A media server root device with the renderer nested one level down (a NAS or a console),
    /// the way some boxes publish themselves.
    pub const NESTED: &str = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0">
  <device>
    <deviceType>urn:schemas-upnp-org:device:Basic:1</deviceType>
    <friendlyName>Box</friendlyName>
    <UDN>uuid:root</UDN>
    <deviceList>
      <device>
        <deviceType>urn:schemas-upnp-org:device:MediaServer:1</deviceType>
        <friendlyName>Box server</friendlyName>
        <UDN>uuid:server</UDN>
        <serviceList>
          <service>
            <serviceType>urn:schemas-upnp-org:service:ContentDirectory:1</serviceType>
            <controlURL>/cd</controlURL>
          </service>
        </serviceList>
      </device>
      <device>
        <deviceType>urn:schemas-upnp-org:device:MediaRenderer:2</deviceType>
        <friendlyName>Box player</friendlyName>
        <UDN>uuid:renderer</UDN>
        <serviceList>
          <service>
            <serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType>
            <controlURL>/ctl/avt</controlURL>
          </service>
        </serviceList>
      </device>
    </deviceList>
  </device>
</root>"#;
}

#[cfg(test)]
mod tests {
    use super::samples::*;
    use super::*;

    fn at(s: &str) -> HttpUrl {
        HttpUrl::parse(s).unwrap()
    }

    #[test]
    fn a_simple_renderer_without_urlbase_resolves_against_the_location() {
        let i = parse_description(SIMPLE, &at("http://192.168.1.20:49152/desc/root.xml")).unwrap();
        assert_eq!(i.friendly_name, "Living room & kitchen");
        assert_eq!(i.udn, "uuid:11111111-2222-3333-4444-555555555555");
        assert_eq!(i.model_name.as_deref(), Some("Renderer 9"));
        assert_eq!(i.manufacturer.as_deref(), Some("Example Co"));
        assert_eq!(i.dlna_docs, vec!["DMR-1.50"]);
        assert_eq!(
            i.av_transport.control_url.to_string(),
            "http://192.168.1.20:49152/upnp/control/avt"
        );
        assert_eq!(
            i.av_transport.service_type,
            "urn:schemas-upnp-org:service:AVTransport:1"
        );
        let rc = i.rendering_control.unwrap();
        assert_eq!(rc.control_url.path, "/upnp/control/rc");
    }

    #[test]
    fn urlbase_other_versions_and_relative_urls() {
        let i = parse_description(TV, &at("http://192.168.1.50:9197/dmr")).unwrap();
        assert_eq!(i.friendly_name, "[TV] リビング");
        assert_eq!(
            i.av_transport.service_type,
            "urn:schemas-upnp-org:service:AVTransport:2"
        );
        assert_eq!(
            i.av_transport.control_url.to_string(),
            "http://192.168.1.50:7676/avt/control"
        );
        let rc = i.rendering_control.unwrap();
        assert_eq!(
            rc.service_type,
            "urn:schemas-upnp-org:service:RenderingControl:3"
        );
        assert_eq!(
            rc.control_url.to_string(),
            "http://192.168.1.50:7676/rc/control"
        );
    }

    #[test]
    fn a_renderer_nested_in_a_root_device_is_found_with_its_own_services() {
        let i = parse_description(NESTED, &at("http://10.0.0.7:5000/d.xml")).unwrap();
        assert_eq!(i.udn, "uuid:renderer");
        assert_eq!(i.friendly_name, "Box player");
        assert_eq!(i.av_transport.control_url.path, "/ctl/avt");
        assert!(i.rendering_control.is_none());
    }

    #[test]
    fn not_a_renderer_or_no_transport_or_a_foreign_host_is_refused() {
        let server = SIMPLE.replace("MediaRenderer", "MediaServer");
        assert_eq!(
            parse_description(&server, &at("http://10.0.0.7/")),
            Err(DescribeError::NotARenderer)
        );
        let no_avt = SIMPLE.replace("AVTransport", "Other");
        assert_eq!(
            parse_description(&no_avt, &at("http://10.0.0.7/")),
            Err(DescribeError::NoAvTransport)
        );
        let foreign = SIMPLE.replace("/upnp/control/avt", "http://8.8.8.8/x");
        assert_eq!(
            parse_description(&foreign, &at("http://10.0.0.7/")),
            Err(DescribeError::OtherHost)
        );
        // A URLBase on another host is ignored, not followed.
        let base = SIMPLE.replace("<device>", "<URLBase>http://8.8.8.8/</URLBase><device>");
        let i = parse_description(&base, &at("http://10.0.0.7:80/")).unwrap();
        assert_eq!(i.av_transport.control_url.ip.to_string(), "10.0.0.7");
        assert!(matches!(
            parse_description("<root>", &at("http://10.0.0.7/")),
            Err(DescribeError::Xml(_))
        ));
    }

    #[test]
    fn the_device_entry_for_the_list() {
        let i = parse_description(SIMPLE, &at("http://192.168.1.20:49152/d.xml")).unwrap();
        let d = i.to_device();
        assert_eq!(d.kind, ReceiverKind::Dlna);
        assert_eq!(d.id, i.udn);
        assert_eq!(d.port, 49152);
        assert_eq!(d.preferred_address(), Some("192.168.1.20".parse().unwrap()));
    }
}
