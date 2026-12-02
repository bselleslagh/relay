//! Small HTTP helpers shared by the routes: JSON responses, bounded body reads and request facts.

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderName};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use http_body_util::BodyExt;
use serde_json::{Value, json};

/// The device and web APIs accept JSON bodies up to 8 MiB.
pub const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// Bound how long a stalled request body can hold a connection open.
const BODY_TIMEOUT: Duration = Duration::from_secs(30);

pub fn json_response(status: StatusCode, value: &Value) -> Response {
    let body = serde_json::to_vec(value).unwrap_or_default();
    let mut response = (status, body).into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

pub fn json_with_headers(status: StatusCode, value: &Value, headers: &[(HeaderName, &'static str)]) -> Response {
    let mut response = json_response(status, value);
    for (name, value) in headers {
        response
            .headers_mut()
            .insert(name.clone(), HeaderValue::from_static(value));
    }
    response
}

/// `{"error": message}` with the given status.
pub fn error(status: StatusCode, message: &str) -> Response {
    json_response(status, &json!({"error": message}))
}

pub fn text(status: StatusCode, body: impl Into<String>) -> Response {
    let mut response = (status, body.into()).into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    response
}

pub fn not_found() -> Response {
    text(StatusCode::NOT_FOUND, "Not Found")
}

pub fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyError {
    TooLarge,
    Unreadable,
}

/// Read a request body of at most `limit` bytes, refusing early when Content-Length already says it is larger.
pub async fn read_body(headers: &HeaderMap, body: Body, limit: usize) -> Result<Bytes, BodyError> {
    if let Some(length) = header(headers, CONTENT_LENGTH.as_str()).and_then(|value| value.trim().parse::<u64>().ok())
        && length > limit as u64
    {
        return Err(BodyError::TooLarge);
    }
    let limited = http_body_util::Limited::new(body, limit);
    match tokio::time::timeout(BODY_TIMEOUT, limited.collect()).await {
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(error)) if error.downcast_ref::<http_body_util::LengthLimitError>().is_some() => {
            Err(BodyError::TooLarge)
        }
        Ok(Err(_)) | Err(_) => Err(BodyError::Unreadable),
    }
}

/// Read a JSON body for the device and web APIs, with their error messages.
pub async fn read_json(headers: &HeaderMap, body: Body) -> Result<Value, String> {
    let bytes = read_body(headers, body, MAX_BODY_BYTES)
        .await
        .map_err(|error| match error {
            BodyError::TooLarge => "Request body is too large".to_string(),
            BodyError::Unreadable => "Request body must be JSON".to_string(),
        })?;
    serde_json::from_slice(&bytes).map_err(|_| "Request body must be JSON".to_string())
}

/// Parse `application/x-www-form-urlencoded` data. A repeated key keeps its last value, as Starlette's forms do.
pub fn form_fields(bytes: &[u8]) -> indexmap::IndexMap<String, String> {
    let mut fields = indexmap::IndexMap::new();
    for (key, value) in url::form_urlencoded::parse(bytes) {
        fields.insert(key.into_owned(), value.into_owned());
    }
    fields
}

/// Percent-encode like Python's `urllib.parse.urlencode` (quote_plus): letters, digits and `_.-~` stay, spaces
/// become `+`.
pub fn urlencode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", quote_plus(key), quote_plus(value)))
        .collect::<Vec<_>>()
        .join("&")
}

pub fn quote_plus(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(char::from(byte)),
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Percent-encode a URL component like JavaScript's `encodeURIComponent` / Python's `quote(..., safe='')`.
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(char::from(byte)),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_matches_python() {
        assert_eq!(
            urlencode(&[
                ("error", "access_denied"),
                ("error_description", "Denied on the Relay Hub."),
                ("state", "s 1")
            ]),
            "error=access_denied&error_description=Denied+on+the+Relay+Hub.&state=s+1"
        );
        assert_eq!(quote("{\"a\":1}"), "%7B%22a%22%3A1%7D");
        let fields = form_fields(b"a=1&b=x+y&a=2");
        assert_eq!(fields.get("b").map(String::as_str), Some("x y"));
        assert_eq!(fields.get("a").map(String::as_str), Some("2"));
    }
}
