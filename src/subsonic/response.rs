//! One response model, rendered as JSON or as the equivalent Subsonic XML.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

/// Protocol version implemented here.
const API_VERSION: &str = "1.16.1";

#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub code: u32,
    pub message: String,
}

impl ApiError {
    pub fn new(code: u32, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    pub fn missing(param: &str) -> Self {
        Self::new(10, format!("Required parameter is missing: {param}"))
    }

    pub fn not_found(what: &str) -> Self {
        Self::new(70, format!("{what} not found"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Format {
    Json,
    Xml,
}

pub fn render(format: Format, result: Result<Value, ApiError>) -> Response {
    let mut root = json!({
        "version": API_VERSION,
        "type": "SonicUPnP",
        "serverVersion": env!("CARGO_PKG_VERSION"),
        "openSubsonic": true,
    });
    match result {
        Ok(Value::Object(payload)) => {
            root["status"] = "ok".into();
            root.as_object_mut().expect("object literal").extend(payload);
        }
        Ok(_) => root["status"] = "ok".into(),
        Err(e) => {
            root["status"] = "failed".into();
            root["error"] = json!({ "code": e.code, "message": e.message });
        }
    }
    prune(&mut root);
    let (mime, body) = match format {
        Format::Json => (
            "application/json; charset=utf-8",
            json!({ "subsonic-response": root }).to_string(),
        ),
        Format::Xml => {
            root["xmlns"] = "http://subsonic.org/restapi".into();
            let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
            write_element(&mut out, "subsonic-response", &root);
            ("text/xml; charset=utf-8", out)
        }
    };
    let mut resp = (StatusCode::OK, body).into_response();
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    resp
}

/// Unknown values are left out instead of being sent as `null`.
fn prune(v: &mut Value) {
    match v {
        Value::Object(map) => {
            map.retain(|_, v| !v.is_null());
            map.values_mut().for_each(prune);
        }
        Value::Array(items) => items.iter_mut().for_each(prune),
        _ => {}
    }
}

fn escape_into(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => out.push(' '),
            // Not allowed in XML 1.0, but found in real tags.
            c if c < ' ' || c == '\u{fffe}' || c == '\u{ffff}' => {}
            c => out.push(c),
        }
    }
}

fn scalar(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}

/// Scalars become attributes, objects and arrays become child elements. `value` is the element's
/// text, as in `<genre songCount="1">Rock</genre>`.
fn write_element(out: &mut String, name: &str, v: &Value) {
    let empty = Map::new();
    let map = v.as_object().unwrap_or(&empty);
    let mut text = if v.is_object() { None } else { Some(scalar(v)) };
    out.push('<');
    out.push_str(name);
    let mut children = Vec::new();
    for (k, v) in map {
        match v {
            Value::Object(_) => children.push((k, v)),
            Value::Array(items) => children.extend(items.iter().map(|i| (k, i))),
            _ if k == "value" => text = Some(scalar(v)),
            _ => {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                escape_into(out, &scalar(v));
                out.push('"');
            }
        }
    }
    if children.is_empty() && text.is_none() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    if let Some(t) = text {
        escape_into(out, &t);
    }
    for (k, v) in children {
        write_element(out, k, v);
    }
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_mirrors_the_json_model() {
        let v = json!({
            "a": 1, "b": "x<\"&\u{1}", "list": [{"value": "Rock & Roll", "n": 2}, {"n": 3}], "names": ["p", "q"],
        });
        let mut out = String::new();
        write_element(&mut out, "r", &v);
        assert_eq!(
            out,
            "<r a=\"1\" b=\"x&lt;&quot;&amp;\"><list n=\"2\">Rock &amp; Roll</list><list n=\"3\"/>\
             <names>p</names><names>q</names></r>"
        );
    }
}
