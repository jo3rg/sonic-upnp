use crate::browse::BrowseEntry;
use crate::config::AppConfig;
use crate::rules::ControlPointPolicy;
use crate::transcode::{EffectiveStream, resolve_stream_mode};

pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c < '\u{20}' && c != '\n' && c != '\r' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

pub fn device_description_xml(cfg: &AppConfig, base_url: &str) -> String {
    let name = xml_escape(&cfg.friendly_name);
    let udn = xml_escape(&cfg.udn);
    let version = env!("CARGO_PKG_VERSION");
    let web_url = format!(
        "http://{}:{}",
        base_url
            .trim_start_matches("http://")
            .split(':')
            .next()
            .unwrap_or("127.0.0.1"),
        cfg.web_port
    );
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<root xmlns="urn:schemas-upnp-org:device-1-0" xmlns:dlna="urn:schemas-dlna-org:device-1-0">
  <specVersion>
    <major>1</major>
    <minor>0</minor>
  </specVersion>
  <device>
    <deviceType>urn:schemas-upnp-org:device:MediaServer:1</deviceType>
    <friendlyName>{name}</friendlyName>
    <manufacturer>Sonic UPnP</manufacturer>
    <manufacturerURL>{web_url}</manufacturerURL>
    <modelDescription>High-performance UPnP/DLNA audio server</modelDescription>
    <modelName>Sonic UPnP</modelName>
    <modelNumber>{version}</modelNumber>
    <serialNumber>SONICUPNP-QNAP-001</serialNumber>
    <UDN>{udn}</UDN>
    <dlna:X_DLNADOC xmlns:dlna="urn:schemas-dlna-org:device-1-0">DMS-1.50</dlna:X_DLNADOC>
    <presentationURL>{web_url}</presentationURL>
    <iconList>
      <icon>
        <mimetype>image/png</mimetype>
        <width>120</width>
        <height>120</height>
        <depth>24</depth>
        <url>/icon-120.png</url>
      </icon>
    </iconList>
    <serviceList>
      <service>
        <serviceType>urn:schemas-upnp-org:service:ContentDirectory:1</serviceType>
        <serviceId>urn:upnp-org:serviceId:ContentDirectory</serviceId>
        <SCPDURL>/scpd/ContentDirectory.xml</SCPDURL>
        <controlURL>/control/ContentDirectory</controlURL>
        <eventSubURL>/event/ContentDirectory</eventSubURL>
      </service>
      <service>
        <serviceType>urn:schemas-upnp-org:service:ConnectionManager:1</serviceType>
        <serviceId>urn:upnp-org:serviceId:ConnectionManager</serviceId>
        <SCPDURL>/scpd/ConnectionManager.xml</SCPDURL>
        <controlURL>/control/ConnectionManager</controlURL>
        <eventSubURL>/event/ConnectionManager</eventSubURL>
      </service>
    </serviceList>
  </device>
</root>"#
    )
}

pub const CONTENT_DIRECTORY_SCPD: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<scpd xmlns="urn:schemas-upnp-org:service-1-0">
  <specVersion><major>1</major><minor>0</minor></specVersion>
  <actionList>
    <action>
      <name>GetSearchCapabilities</name>
      <argumentList>
        <argument><name>SearchCaps</name><direction>out</direction><relatedStateVariable>SearchCapabilities</relatedStateVariable></argument>
      </argumentList>
    </action>
    <action>
      <name>GetSortCapabilities</name>
      <argumentList>
        <argument><name>SortCaps</name><direction>out</direction><relatedStateVariable>SortCapabilities</relatedStateVariable></argument>
      </argumentList>
    </action>
    <action>
      <name>GetSystemUpdateID</name>
      <argumentList>
        <argument><name>Id</name><direction>out</direction><relatedStateVariable>SystemUpdateID</relatedStateVariable></argument>
      </argumentList>
    </action>
    <action>
      <name>Browse</name>
      <argumentList>
        <argument><name>ObjectID</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_ObjectID</relatedStateVariable></argument>
        <argument><name>BrowseFlag</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_BrowseFlag</relatedStateVariable></argument>
        <argument><name>Filter</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_Filter</relatedStateVariable></argument>
        <argument><name>StartingIndex</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_Index</relatedStateVariable></argument>
        <argument><name>RequestedCount</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_Count</relatedStateVariable></argument>
        <argument><name>SortCriteria</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_SortCriteria</relatedStateVariable></argument>
        <argument><name>Result</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_Result</relatedStateVariable></argument>
        <argument><name>NumberReturned</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_Count</relatedStateVariable></argument>
        <argument><name>TotalMatches</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_Count</relatedStateVariable></argument>
        <argument><name>UpdateID</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_UpdateID</relatedStateVariable></argument>
      </argumentList>
    </action>
    <action>
      <name>Search</name>
      <argumentList>
        <argument><name>ContainerID</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_ObjectID</relatedStateVariable></argument>
        <argument><name>SearchCriteria</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_SearchCriteria</relatedStateVariable></argument>
        <argument><name>Filter</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_Filter</relatedStateVariable></argument>
        <argument><name>StartingIndex</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_Index</relatedStateVariable></argument>
        <argument><name>RequestedCount</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_Count</relatedStateVariable></argument>
        <argument><name>SortCriteria</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_SortCriteria</relatedStateVariable></argument>
        <argument><name>Result</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_Result</relatedStateVariable></argument>
        <argument><name>NumberReturned</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_Count</relatedStateVariable></argument>
        <argument><name>TotalMatches</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_Count</relatedStateVariable></argument>
        <argument><name>UpdateID</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_UpdateID</relatedStateVariable></argument>
      </argumentList>
    </action>
  </actionList>
  <serviceStateTable>
    <stateVariable sendEvents="yes"><name>SystemUpdateID</name><dataType>ui4</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>SearchCapabilities</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>SortCapabilities</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_ObjectID</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_Result</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_SearchCriteria</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_BrowseFlag</name><dataType>string</dataType><allowedValueList><allowedValue>BrowseMetadata</allowedValue><allowedValue>BrowseDirectChildren</allowedValue></allowedValueList></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_Filter</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_SortCriteria</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_Index</name><dataType>ui4</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_Count</name><dataType>ui4</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_UpdateID</name><dataType>ui4</dataType></stateVariable>
  </serviceStateTable>
</scpd>"#;

pub const CONNECTION_MANAGER_SCPD: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<scpd xmlns="urn:schemas-upnp-org:service-1-0">
  <specVersion><major>1</major><minor>0</minor></specVersion>
  <actionList>
    <action>
      <name>GetProtocolInfo</name>
      <argumentList>
        <argument><name>Source</name><direction>out</direction><relatedStateVariable>SourceProtocolInfo</relatedStateVariable></argument>
        <argument><name>Sink</name><direction>out</direction><relatedStateVariable>SinkProtocolInfo</relatedStateVariable></argument>
      </argumentList>
    </action>
    <action>
      <name>GetCurrentConnectionIDs</name>
      <argumentList>
        <argument><name>ConnectionIDs</name><direction>out</direction><relatedStateVariable>CurrentConnectionIDs</relatedStateVariable></argument>
      </argumentList>
    </action>
    <action>
      <name>GetCurrentConnectionInfo</name>
      <argumentList>
        <argument><name>ConnectionID</name><direction>in</direction><relatedStateVariable>A_ARG_TYPE_ConnectionID</relatedStateVariable></argument>
        <argument><name>RcsID</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_RcsID</relatedStateVariable></argument>
        <argument><name>AVTransportID</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_AVTransportID</relatedStateVariable></argument>
        <argument><name>ProtocolInfo</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_ProtocolInfo</relatedStateVariable></argument>
        <argument><name>PeerConnectionManager</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_ConnectionManager</relatedStateVariable></argument>
        <argument><name>PeerConnectionID</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_ConnectionID</relatedStateVariable></argument>
        <argument><name>Direction</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_Direction</relatedStateVariable></argument>
        <argument><name>Status</name><direction>out</direction><relatedStateVariable>A_ARG_TYPE_ConnectionStatus</relatedStateVariable></argument>
      </argumentList>
    </action>
  </actionList>
  <serviceStateTable>
    <stateVariable sendEvents="yes"><name>SourceProtocolInfo</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="yes"><name>SinkProtocolInfo</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="yes"><name>CurrentConnectionIDs</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_ConnectionStatus</name><dataType>string</dataType><allowedValueList><allowedValue>OK</allowedValue><allowedValue>ContentFormatMismatch</allowedValue><allowedValue>InsufficientBandwidth</allowedValue><allowedValue>UnreliableChannel</allowedValue><allowedValue>Unknown</allowedValue></allowedValueList></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_ConnectionManager</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_Direction</name><dataType>string</dataType><allowedValueList><allowedValue>Input</allowedValue><allowedValue>Output</allowedValue></allowedValueList></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_ProtocolInfo</name><dataType>string</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_ConnectionID</name><dataType>i4</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_AVTransportID</name><dataType>i4</dataType></stateVariable>
    <stateVariable sendEvents="no"><name>A_ARG_TYPE_RcsID</name><dataType>i4</dataType></stateVariable>
  </serviceStateTable>
</scpd>"#;

pub const SOURCE_PROTOCOL_INFO: &str = "\
http-get:*:audio/flac:DLNA.ORG_OP=01;DLNA.ORG_CI=0,\
http-get:*:audio/dsd:DLNA.ORG_OP=01;DLNA.ORG_CI=0,\
http-get:*:audio/mpeg:DLNA.ORG_PN=MP3;DLNA.ORG_OP=01;DLNA.ORG_CI=0,\
http-get:*:audio/mp4:DLNA.ORG_PN=AAC_ISO_320;DLNA.ORG_OP=01;DLNA.ORG_CI=0,\
http-get:*:audio/wav:DLNA.ORG_PN=WAV;DLNA.ORG_OP=01;DLNA.ORG_CI=0,\
http-get:*:audio/L16:DLNA.ORG_PN=LPCM;DLNA.ORG_OP=01;DLNA.ORG_CI=1,\
http-get:*:audio/x-aiff:DLNA.ORG_OP=01;DLNA.ORG_CI=0,\
http-get:*:audio/ogg:DLNA.ORG_OP=01;DLNA.ORG_CI=0,\
http-get:*:audio/opus:DLNA.ORG_OP=01;DLNA.ORG_CI=0,\
http-get:*:audio/x-wavpack:DLNA.ORG_OP=01;DLNA.ORG_CI=0,\
http-get:*:audio/x-ape:DLNA.ORG_OP=01;DLNA.ORG_CI=0,\
http-get:*:audio/x-ms-wma:DLNA.ORG_PN=WMABASE;DLNA.ORG_OP=01;DLNA.ORG_CI=0";

pub fn render_didl_lite(
    entries: &[BrowseEntry],
    base_url: &str,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
) -> String {
    let mut xml = String::with_capacity(entries.len() * 480 + 256);
    xml.push_str(
        r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/" xmlns:dlna="urn:schemas-dlna-org:metadata-1-0/">"#,
    );

    for entry in entries {
        match entry {
            BrowseEntry::Container {
                id,
                parent_id,
                title,
                upnp_class,
                child_count,
                art_hash,
                icon_path,
                artist,
                album,
                genre,
                year,
            } => {
                xml.push_str("<container id=\"");
                xml.push_str(&xml_escape(id));
                xml.push_str("\" parentID=\"");
                xml.push_str(&xml_escape(parent_id));
                xml.push_str("\" restricted=\"1\" searchable=\"1\" childCount=\"");
                xml.push_str(&child_count.to_string());
                xml.push_str("\"><dc:title>");
                xml.push_str(&xml_escape(title));
                xml.push_str("</dc:title><upnp:class>");
                xml.push_str(upnp_class);
                xml.push_str("</upnp:class>");
                if let Some(a) = artist {
                    xml.push_str("<upnp:artist>");
                    xml.push_str(&xml_escape(a));
                    xml.push_str("</upnp:artist>");
                }
                if let Some(alb) = album {
                    xml.push_str("<upnp:album>");
                    xml.push_str(&xml_escape(alb));
                    xml.push_str("</upnp:album>");
                }
                if let Some(g) = genre {
                    xml.push_str("<upnp:genre>");
                    xml.push_str(&xml_escape(g));
                    xml.push_str("</upnp:genre>");
                }
                if let Some(y) = year {
                    xml.push_str("<dc:date>");
                    xml.push_str(&format!("{y}-01-01"));
                    xml.push_str("</dc:date>");
                }
                if let Some(ip) = icon_path {
                    xml.push_str("<upnp:albumArtURI dlna:profileID=\"PNG_TN\">");
                    xml.push_str(base_url);
                    xml.push_str(&xml_escape(ip));
                    xml.push_str("</upnp:albumArtURI>");
                } else if let Some(hash) = art_hash {
                    xml.push_str("<upnp:albumArtURI dlna:profileID=\"JPEG_TN\">");
                    xml.push_str(base_url);
                    xml.push_str("/aa/");
                    xml.push_str(&xml_escape(hash));
                    if cfg.browse_artwork_size > 0 {
                        xml.push_str("?thumb=1");
                    }
                    xml.push_str("</upnp:albumArtURI>");
                }
                xml.push_str("</container>");
            }
            BrowseEntry::AudioTrack {
                id,
                parent_id,
                display_title,
                track,
                stream_override,
            } => {
                let eff = resolve_stream_mode(track, cfg, cp, *stream_override);
                let ext = eff.ext(track.format);
                let proto = eff.protocol_info(track.format, track.sample_rate, track.channels);
                let mut url = format!("{base_url}/content/{}.{ext}", track.id);
                if let Some(q) = eff.query_tag() {
                    url.push_str("?stream=");
                    url.push_str(q);
                }

                xml.push_str("<item id=\"");
                xml.push_str(&xml_escape(id));
                xml.push_str("\" parentID=\"");
                xml.push_str(&xml_escape(parent_id));
                xml.push_str("\" restricted=\"1\"><dc:title>");
                xml.push_str(&xml_escape(display_title));
                xml.push_str("</dc:title><dc:creator>");
                xml.push_str(&xml_escape(&track.artist));
                xml.push_str("</dc:creator><upnp:artist>");
                xml.push_str(&xml_escape(&track.artist));
                xml.push_str("</upnp:artist>");
                if !track.album_artist.is_empty() {
                    xml.push_str("<upnp:artist role=\"AlbumArtist\">");
                    xml.push_str(&xml_escape(&track.album_artist));
                    xml.push_str("</upnp:artist>");
                }
                if !track.composer.is_empty() {
                    xml.push_str("<upnp:artist role=\"Composer\">");
                    xml.push_str(&xml_escape(&track.composer));
                    xml.push_str("</upnp:artist>");
                }
                xml.push_str("<upnp:album>");
                xml.push_str(&xml_escape(&track.album));
                xml.push_str("</upnp:album><upnp:genre>");
                xml.push_str(&xml_escape(&track.genre));
                xml.push_str("</upnp:genre>");
                if let Some(tn) = track.track_number {
                    xml.push_str("<upnp:originalTrackNumber>");
                    xml.push_str(&tn.to_string());
                    xml.push_str("</upnp:originalTrackNumber>");
                }
                if let Some(y) = track.year {
                    xml.push_str("<dc:date>");
                    xml.push_str(&format!("{y}-01-01"));
                    xml.push_str("</dc:date>");
                }
                if let Some(ref hash) = track.art_hash {
                    xml.push_str("<upnp:albumArtURI dlna:profileID=\"JPEG_TN\">");
                    xml.push_str(base_url);
                    xml.push_str("/aa/");
                    xml.push_str(&xml_escape(hash));
                    xml.push_str("</upnp:albumArtURI>");
                }
                xml.push_str("<res protocolInfo=\"");
                xml.push_str(&xml_escape(&proto));
                xml.push_str("\" duration=\"");
                xml.push_str(&track.duration_upnp());
                xml.push('"');
                if eff == EffectiveStream::Direct {
                    xml.push_str(" size=\"");
                    xml.push_str(&track.size.to_string());
                    xml.push('"');
                }
                if track.sample_rate > 0 {
                    xml.push_str(" sampleFrequency=\"");
                    xml.push_str(&track.sample_rate.to_string());
                    xml.push('"');
                }
                if track.bits_per_sample > 0 {
                    xml.push_str(" bitsPerSample=\"");
                    xml.push_str(&track.bits_per_sample.to_string());
                    xml.push('"');
                }
                if track.channels > 0 {
                    xml.push_str(" nrAudioChannels=\"");
                    xml.push_str(&track.channels.to_string());
                    xml.push('"');
                }
                if track.bitrate_kbps > 0 {
                    xml.push_str(" bitrate=\"");
                    xml.push_str(&(track.bitrate_kbps * 125).to_string());
                    xml.push('"');
                }
                xml.push('>');
                xml.push_str(&xml_escape(&url));
                xml.push_str("</res><upnp:class>object.item.audioItem.musicTrack</upnp:class></item>");
            }
            BrowseEntry::RadioItem {
                id,
                parent_id,
                station,
            } => {
                let mime = match station.codec.to_ascii_uppercase().as_str() {
                    "AAC" | "AAC+" => "audio/aac",
                    "OGG" => "audio/ogg",
                    "FLAC" => "audio/flac",
                    _ => "audio/mpeg",
                };
                xml.push_str("<item id=\"");
                xml.push_str(&xml_escape(id));
                xml.push_str("\" parentID=\"");
                xml.push_str(&xml_escape(parent_id));
                xml.push_str("\" restricted=\"1\"><dc:title>");
                xml.push_str(&xml_escape(&station.name));
                xml.push_str("</dc:title><upnp:genre>");
                xml.push_str(&xml_escape(&station.genre));
                xml.push_str("</upnp:genre>");
                if !station.favicon.is_empty() {
                    xml.push_str("<upnp:albumArtURI>");
                    xml.push_str(&xml_escape(&station.favicon));
                    xml.push_str("</upnp:albumArtURI>");
                }
                xml.push_str("<res protocolInfo=\"http-get:*:");
                xml.push_str(mime);
                xml.push_str(":*\"");
                if station.bitrate > 0 {
                    xml.push_str(&format!(" bitrate=\"{}\"", station.bitrate * 125));
                }
                xml.push('>');
                xml.push_str(&xml_escape(&station.url));
                xml.push_str("</res><upnp:class>object.item.audioItem.audioBroadcast</upnp:class></item>");
            }
        }
    }

    xml.push_str("</DIDL-Lite>");
    xml
}

pub fn soap_envelope(service: &str, action: &str, inner_xml: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:{action}Response xmlns:u="{service}">{inner_xml}</u:{action}Response></s:Body></s:Envelope>"#
    )
}

pub fn soap_fault(code: u32, desc: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail><UPnPError xmlns="urn:schemas-upnp-org:control-1-0"><errorCode>{code}</errorCode><errorDescription>{}</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"#,
        xml_escape(desc)
    )
}

/// Fast tag-value extractor for SOAP request bodies (avoids heavyweight DOM parsing).
pub fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    // Match `<tag>` or `<ns:tag>` case-insensitively
    let lower = xml.to_ascii_lowercase();
    let needle = format!("<{}", tag.to_ascii_lowercase());
    let mut start = 0;
    while let Some(pos) = lower[start..].find(&needle) {
        let abs = start + pos;
        let after = abs + needle.len();
        if let Some(next_ch) = lower[after..].chars().next() {
            if next_ch == '>' || next_ch.is_whitespace() {
                if let Some(gt) = xml[after..].find('>') {
                    let content_start = after + gt + 1;
                    let close_needle = format!("</{}>", tag.to_ascii_lowercase());
                    if let Some(end_rel) = lower[content_start..].find(&close_needle) {
                        return Some(unescape_xml(&xml[content_start..content_start + end_rel]));
                    }
                }
            }
        }
        start = after;
    }
    None
}

fn unescape_xml(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}
