//! HTTP over the native hosts (replaces axios / fetch).
//!
//! Requests are queued as `http.request` native calls. The host performs them
//! with `URLSession` (iOS) or `HttpURLConnection` (Android), so TLS, proxies,
//! and certificate trust follow the platform. The response arrives as a
//! `native` event:
//!
//! ```json
//! {"module":"http","method":"response","id":7,"ok":true,"status":200,
//!  "headers":{"content-type":"application/json"},"body":"{...}"}
//! ```
//!
//! `ok` means the transport succeeded (a response was received). Check
//! [`HttpResponse::is_success`] for a 2xx status. Bodies are UTF-8 text.
//!
//! A [streamed](HttpRequest::stream) request (an AI answer being written,
//! server-sent events) gets its body as it arrives, in `http.chunk` events,
//! then the `http.response` with an empty body:
//!
//! ```json
//! {"module":"http","method":"chunk","id":7,"status":200,"text":"The pat"}
//! ```
//!
//! Chunks split the body anywhere (mid-line, never mid-character). A host
//! without streaming sends the whole body in the response instead, so read
//! a streamed response's `body` too: [`HttpStream`] does both.

use crate::native_api::{NativeCall, NativeEvent};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MODULE: &str = "http";
pub const DEFAULT_TIMEOUT_MS: u32 = 30_000;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpRequest {
    pub id: u64,
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// A file to send as the body instead (an upload: a picked video),
    /// read by the host, so it never passes through Rust.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_file: Option<String>,
    pub timeout_ms: u32,
    /// Deliver the body as it arrives (`http.chunk` events).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stream: bool,
}

impl HttpRequest {
    pub fn new(id: u64, method: &str, url: impl Into<String>) -> Self {
        Self {
            id,
            method: method.to_ascii_uppercase(),
            url: url.into(),
            headers: BTreeMap::new(),
            body: None,
            body_file: None,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            stream: false,
        }
    }

    /// Deliver the body in `http.chunk` events as it arrives, rather than
    /// all at once in the response. The timeout is for the wait between
    /// chunks, not the whole stream.
    pub fn stream(mut self) -> Self {
        self.stream = true;
        self
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.insert(name.to_ascii_lowercase(), value.into());
        self
    }

    pub fn bearer(self, token: &str) -> Self {
        self.header("authorization", format!("Bearer {token}"))
    }

    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// Send the file at `path` as the body (set its Content-Type with
    /// `header`): uploads of picked photos and videos.
    pub fn body_file(mut self, path: impl Into<String>) -> Self {
        self.body_file = Some(path.into());
        self
    }

    /// Serialize `value` as the body and set `content-type: application/json`.
    pub fn json<T: Serialize>(self, value: &T) -> Self {
        let body = serde_json::to_string(value).unwrap_or_else(|_| "null".into());
        self.header("content-type", "application/json").body(body)
    }

    /// `application/x-www-form-urlencoded` body (OAuth / Supabase token endpoints).
    pub fn form(self, fields: &[(&str, &str)]) -> Self {
        let body = fields
            .iter()
            .map(|(key, value)| format!("{}={}", encode_component(key), encode_component(value)))
            .collect::<Vec<_>>()
            .join("&");
        self.header("content-type", "application/x-www-form-urlencoded")
            .body(body)
    }

    pub fn timeout_ms(mut self, timeout_ms: u32) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }

    pub fn into_call(self) -> NativeCall {
        NativeCall::json(MODULE, "request", self)
    }
}

/// Cancel an in-flight request. The host answers with `ok: false,
/// error: "cancelled"` if it was still running.
pub fn cancel(id: u64) -> NativeCall {
    NativeCall::json(MODULE, "cancel", serde_json::json!({ "id": id }))
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct HttpResponse {
    pub id: u64,
    pub ok: bool,
    #[serde(default)]
    pub status: u16,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: String,
    /// Transport error: `timeout`, `network`, `invalid_url`, `cancelled`,
    /// or a platform message.
    #[serde(default)]
    pub error: Option<String>,
}

impl HttpResponse {
    /// Returns the response if `event` is an `http.response`.
    pub fn from_event(event: &NativeEvent) -> Option<Self> {
        if !event.is(MODULE, "response") {
            return None;
        }
        event.decode()
    }

    pub fn is_success(&self) -> bool {
        self.ok && (200..300).contains(&self.status)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_str(&self.body)
    }
}

/// Part of a streamed request's body (`http.chunk`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct HttpChunk {
    pub id: u64,
    #[serde(default)]
    pub status: u16,
    #[serde(default)]
    pub text: String,
}

impl HttpChunk {
    /// Returns the chunk if `event` is an `http.chunk`.
    pub fn from_event(event: &NativeEvent) -> Option<Self> {
        if !event.is(MODULE, "chunk") {
            return None;
        }
        event.decode()
    }
}

/// A streamed body read a line at a time (NDJSON, server-sent events): feed
/// it each chunk and the final response, and take the whole lines.
///
/// ```
/// # use runtime::http::HttpStream;
/// let mut stream = HttpStream::default();
/// assert!(stream.push("{\"text\":\"Ye").is_empty());
/// assert_eq!(stream.push("s\"}\n{\"do"), ["{\"text\":\"Yes\"}"]);
/// assert_eq!(stream.finish(""), ["{\"do"]);
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HttpStream {
    partial: String,
    /// Whether any chunk arrived (else the host sent the body whole).
    pub chunked: bool,
}

impl HttpStream {
    /// The lines this chunk completes, without their line endings.
    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.chunked = true;
        self.partial.push_str(text);
        let Some(end) = self.partial.rfind('\n') else {
            return Vec::new();
        };
        let rest = self.partial.split_off(end + 1);
        let done = std::mem::replace(&mut self.partial, rest);
        done.lines().filter(|line| !line.trim().is_empty()).map(str::to_string).collect()
    }

    /// The rest, once the response arrives: its `body` when nothing was
    /// streamed (a host without streaming), plus an unfinished last line.
    pub fn finish(&mut self, body: &str) -> Vec<String> {
        let mut lines = if self.chunked { Vec::new() } else { self.push(body) };
        let last = std::mem::take(&mut self.partial);
        if !last.trim().is_empty() {
            lines.push(last.trim_end_matches('\r').to_string());
        }
        self.chunked = false;
        lines
    }
}

/// Small axios-style client: base URL, default headers, request ids.
#[derive(Clone, Debug)]
pub struct HttpClient {
    base_url: String,
    headers: BTreeMap<String, String>,
    timeout_ms: u32,
    next_id: u64,
}

impl HttpClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            headers: BTreeMap::new(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            next_id: 1,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn set_header(&mut self, name: &str, value: impl Into<String>) {
        self.headers.insert(name.to_ascii_lowercase(), value.into());
    }

    pub fn remove_header(&mut self, name: &str) {
        self.headers.remove(&name.to_ascii_lowercase());
    }

    pub fn set_bearer(&mut self, token: Option<&str>) {
        match token {
            Some(token) => self.set_header("authorization", format!("Bearer {token}")),
            None => self.remove_header("authorization"),
        }
    }

    pub fn set_timeout_ms(&mut self, timeout_ms: u32) {
        self.timeout_ms = timeout_ms;
    }

    /// Build a request. `path` may be absolute (`https://…`) or relative to
    /// the base URL. Keep the returned `id` to match the response.
    pub fn request(&mut self, method: &str, path: &str) -> HttpRequest {
        let id = self.next_id;
        self.next_id += 1;
        let mut request =
            HttpRequest::new(id, method, self.resolve(path)).timeout_ms(self.timeout_ms);
        request.headers = self.headers.clone();
        request
    }

    pub fn get(&mut self, path: &str) -> HttpRequest {
        self.request("GET", path)
    }

    pub fn post(&mut self, path: &str) -> HttpRequest {
        self.request("POST", path)
    }

    pub fn put(&mut self, path: &str) -> HttpRequest {
        self.request("PUT", path)
    }

    pub fn patch(&mut self, path: &str) -> HttpRequest {
        self.request("PATCH", path)
    }

    pub fn delete(&mut self, path: &str) -> HttpRequest {
        self.request("DELETE", path)
    }

    fn resolve(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") || self.base_url.is_empty() {
            return path.to_string();
        }
        format!("{}/{}", self.base_url, path.trim_start_matches('/'))
    }
}

/// Percent-encode a query or form component (RFC 3986 unreserved set kept).
pub fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Build `path?key=value&…` with encoded components.
pub fn with_query(path: &str, params: &[(&str, &str)]) -> String {
    if params.is_empty() {
        return path.to_string();
    }
    let query = params
        .iter()
        .map(|(key, value)| format!("{}={}", encode_component(key), encode_component(value)))
        .collect::<Vec<_>>()
        .join("&");
    let separator = if path.contains('?') { '&' } else { '?' };
    format!("{path}{separator}{query}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_resolves_paths_and_applies_defaults() {
        let mut client = HttpClient::new("https://api.example.com/v1/");
        client.set_bearer(Some("abc"));
        let first = client.get("/places");
        let second = client.get("https://other.example.com/x");
        assert_eq!(first.url, "https://api.example.com/v1/places");
        assert_eq!(second.url, "https://other.example.com/x");
        assert_eq!(first.headers["authorization"], "Bearer abc");
        assert_ne!(first.id, second.id);
    }

    #[test]
    fn request_serializes_to_the_host_shape() {
        let call = HttpRequest::new(7, "post", "https://x.test")
            .json(&serde_json::json!({"q": "sushi"}))
            .into_call();
        assert_eq!(call.module, "http");
        assert_eq!(call.method, "request");
        let args: serde_json::Value = serde_json::from_str(&call.args).unwrap();
        assert_eq!(args["id"], 7);
        assert_eq!(args["method"], "POST");
        assert_eq!(args["timeoutMs"], DEFAULT_TIMEOUT_MS);
        assert_eq!(args["headers"]["content-type"], "application/json");
        assert_eq!(args["body"], r#"{"q":"sushi"}"#);
    }

    #[test]
    fn get_without_body_omits_the_field() {
        let call = HttpRequest::new(1, "GET", "https://x.test").into_call();
        let args: serde_json::Value = serde_json::from_str(&call.args).unwrap();
        assert!(args.get("body").is_none());
    }

    #[test]
    fn parses_success_and_transport_errors() {
        let event = NativeEvent::parse(
            r#"{"module":"http","method":"response","id":3,"ok":true,"status":201,
                "headers":{"content-type":"application/json"},"body":"{\"n\":2}"}"#,
        )
        .unwrap();
        let response = HttpResponse::from_event(&event).unwrap();
        assert!(response.is_success());
        assert_eq!(response.header("Content-Type"), Some("application/json"));
        let value: serde_json::Value = response.json().unwrap();
        assert_eq!(value["n"], 2);

        let event = NativeEvent::parse(
            r#"{"module":"http","method":"response","id":4,"ok":false,"error":"timeout"}"#,
        )
        .unwrap();
        let response = HttpResponse::from_event(&event).unwrap();
        assert!(!response.is_success());
        assert_eq!(response.error.as_deref(), Some("timeout"));
    }

    #[test]
    fn streamed_requests_say_so_and_others_dont() {
        let call = HttpRequest::new(1, "POST", "https://x.test").stream().into_call();
        let args: serde_json::Value = serde_json::from_str(&call.args).unwrap();
        assert_eq!(args["stream"], true);
        let call = HttpRequest::new(1, "GET", "https://x.test").into_call();
        let args: serde_json::Value = serde_json::from_str(&call.args).unwrap();
        assert!(args.get("stream").is_none(), "older hosts see the same request");
    }

    #[test]
    fn parses_chunks() {
        let event = NativeEvent::parse(
            r#"{"module":"http","method":"chunk","id":9,"status":200,"text":"Ye"}"#,
        )
        .unwrap();
        let chunk = HttpChunk::from_event(&event).unwrap();
        assert_eq!((chunk.id, chunk.status, chunk.text.as_str()), (9, 200, "Ye"));
        let response = NativeEvent::parse(r#"{"module":"http","method":"response","id":9,"ok":true}"#).unwrap();
        assert!(HttpChunk::from_event(&response).is_none());
    }

    #[test]
    fn stream_lines_join_across_chunks() {
        let mut stream = HttpStream::default();
        assert!(stream.push("a").is_empty());
        assert_eq!(stream.push("b\r\nc\n\nd"), ["ab", "c"]);
        assert_eq!(stream.finish(""), ["d"]);
        assert!(stream.finish("").is_empty());
    }

    #[test]
    fn a_host_without_streaming_sends_the_body_whole() {
        let mut stream = HttpStream::default();
        assert_eq!(stream.finish("one\ntwo\n"), ["one", "two"]);
    }

    #[test]
    fn encodes_query_and_form() {
        assert_eq!(
            with_query("/search", &[("q", "oat milk & co"), ("n", "5")]),
            "/search?q=oat%20milk%20%26%20co&n=5"
        );
        let request = HttpRequest::new(1, "POST", "https://x.test")
            .form(&[("grant_type", "refresh_token"), ("token", "a+b")]);
        assert_eq!(
            request.body.as_deref(),
            Some("grant_type=refresh_token&token=a%2Bb")
        );
    }
}
