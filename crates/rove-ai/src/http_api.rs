//! Native Windows WinHTTP client and protocol adapters for Direct AI APIs
//! (OpenAI Compatible, Anthropic Messages, Google Gemini).
//!
//! Uses Windows native WinHTTP (`Win32_Networking_WinHttp`) — zero `reqwest`, `hyper`,
//! `rustls`, or `tokio` dependencies — automatically inheriting Windows proxy settings
//! and system TLS root certificates.

use crate::{
    config::{AiProfile, ApiProtocol, KeySource},
    extract_json_value,
    secrets::{redact, SecretStore},
    AiProvider, ProbeReport, StructuredRequest,
};
use rove_base::{Cancellation, Error, Result};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// Default timeout for Direct API connectivity probes (milliseconds).
pub const DEFAULT_API_PROBE_TIMEOUT_MS: u64 = 10_000;
/// Maximum HTTP response size accepted from an AI API endpoint (4 MiB).
pub const MAX_API_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
/// Required Anthropic Messages API version header value.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
/// User-Agent sent by WinHTTP requests.
pub const USER_AGENT: &str = concat!("Rove/", env!("CARGO_PKG_VERSION"));

/// Minimal probe payload sent to Direct API endpoints (`max_tokens: 8`).
const API_PROBE_USER_PROMPT: &str = "Return only JSON: {\"ok\":true}";

/// Outgoing HTTP POST request prepared by a protocol builder.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub timeout_ms: u64,
}

/// Header values may carry API keys (`Authorization`, `x-api-key`, `x-goog-api-key`), so
/// `Debug` prints header names only.
impl std::fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let header_names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("HttpRequest")
            .field("url", &self.url)
            .field("headers", &header_names)
            .field("body_len", &self.body.len())
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

/// Raw HTTP response returned by an [`HttpTransport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Abstract HTTP POST transport (implemented by [`WinHttpTransport`] in production and mocks in tests).
pub trait HttpTransport: Send + Sync {
    fn post(&self, req: &HttpRequest, cancel: &Cancellation) -> Result<HttpResponse>;
}

/// Parsed HTTP/HTTPS URL components for WinHTTP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    /// Path starting with `/`, including optional query string.
    pub path: String,
}

impl ParsedUrl {
    /// Parses an `http://` or `https://` URL, rejecting embedded credentials or unsupported schemes.
    pub fn parse(url: &str) -> Result<Self> {
        let trimmed = url.trim();
        let (scheme, rest) = trimmed.split_once("://").ok_or(Error::InvalidInput)?;
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => return Err(Error::InvalidInput),
        };
        let (authority, path) = match rest.find(['/', '?']) {
            Some(idx) => {
                let raw_path = &rest[idx..];
                if raw_path.starts_with('?') {
                    (&rest[..idx], format!("/{raw_path}"))
                } else {
                    (&rest[..idx], raw_path.to_string())
                }
            }
            None => (rest, "/".to_string()),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err(Error::InvalidInput);
        }

        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            let (ipv6, after) = bracketed.split_once(']').ok_or(Error::InvalidInput)?;
            let port = if after.is_empty() {
                if secure {
                    443
                } else {
                    80
                }
            } else if let Some(port_str) = after.strip_prefix(':') {
                port_str.parse::<u16>().map_err(|_| Error::InvalidInput)?
            } else {
                return Err(Error::InvalidInput);
            };
            (ipv6.to_string(), port)
        } else if let Some((host, port_str)) = authority.rsplit_once(':') {
            let port = port_str.parse::<u16>().map_err(|_| Error::InvalidInput)?;
            (host.to_string(), port)
        } else {
            (authority.to_string(), if secure { 443 } else { 80 })
        };

        if host.is_empty() || host.contains(char::is_whitespace) {
            return Err(Error::InvalidInput);
        }
        Ok(Self {
            secure,
            host,
            port,
            path,
        })
    }

    /// Plain `http://` is only allowed for loopback endpoints (e.g. a local Ollama): anywhere
    /// else the API key header would travel in clear text.
    pub fn ensure_transport_security(&self) -> Result<()> {
        if self.secure || self.is_loopback() {
            Ok(())
        } else {
            Err(Error::InvalidInput)
        }
    }

    /// Returns `true` for local loopback endpoints (e.g. Ollama on `localhost` / `127.0.0.1` / `::1`).
    pub fn is_loopback(&self) -> bool {
        let h = self.host.trim_matches(['[', ']']);
        h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1" || h == "::1"
    }
}

/// Parsed content extracted from a provider's HTTP 200 JSON body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedApiResponse {
    pub text: String,
    pub detected_model: Option<String>,
}

/// Constructs the exact endpoint URL for the given [`ApiProtocol`], `base_url`, and `model`.
pub fn build_endpoint_url(protocol: ApiProtocol, base_url: &str, model: &str) -> Result<String> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(Error::InvalidInput);
    }
    let url = match protocol {
        ApiProtocol::OpenAiCompatible => {
            if base.ends_with("/chat/completions") {
                base.to_string()
            } else {
                format!("{base}/chat/completions")
            }
        }
        ApiProtocol::Anthropic => {
            if base.ends_with("/v1/messages") {
                base.to_string()
            } else if base.ends_with("/v1") {
                format!("{base}/messages")
            } else {
                format!("{base}/v1/messages")
            }
        }
        ApiProtocol::Gemini => {
            if base.contains(":generateContent") {
                base.to_string()
            } else {
                let clean_model = model.trim().strip_prefix("models/").unwrap_or(model.trim());
                if clean_model.is_empty() {
                    return Err(Error::InvalidInput);
                }
                if base.ends_with("/v1beta") {
                    format!("{base}/models/{clean_model}:generateContent")
                } else {
                    format!("{base}/v1beta/models/{clean_model}:generateContent")
                }
            }
        }
    };
    // Validate syntax immediately.
    let _ = ParsedUrl::parse(&url)?;
    Ok(url)
}

/// Builds an [`HttpRequest`] for OpenAI Compatible, Anthropic Messages, or Gemini API.
pub fn build_api_request(
    protocol: ApiProtocol,
    base_url: &str,
    model: &str,
    api_key: Option<&str>,
    req: &StructuredRequest,
) -> Result<HttpRequest> {
    let model = model.trim();
    if model.is_empty() {
        return Err(Error::InvalidInput);
    }
    let url = build_endpoint_url(protocol, base_url, model)?;
    let max_tokens = req.max_tokens.max(1);
    let system = req.system_prompt.trim();
    let user = req.user_prompt.trim();

    let mut headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        ("Accept".to_string(), "application/json".to_string()),
    ];

    let payload = match protocol {
        ApiProtocol::OpenAiCompatible => {
            if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
                headers.push(("Authorization".to_string(), format!("Bearer {key}")));
            }
            let mut messages = Vec::new();
            if !system.is_empty() {
                messages.push(json!({"role": "system", "content": system}));
            }
            messages.push(json!({"role": "user", "content": user}));
            json!({
                "model": model,
                "messages": messages,
                "max_tokens": max_tokens,
                "temperature": 0,
                "response_format": { "type": "json_object" }
            })
        }
        ApiProtocol::Anthropic => {
            if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
                headers.push(("x-api-key".to_string(), key.to_string()));
            }
            headers.push((
                "anthropic-version".to_string(),
                ANTHROPIC_VERSION.to_string(),
            ));
            let mut body = json!({
                "model": model,
                "max_tokens": max_tokens,
                "temperature": 0,
                "messages": [
                    { "role": "user", "content": user }
                ]
            });
            if !system.is_empty() {
                body["system"] = json!(system);
            }
            body
        }
        ApiProtocol::Gemini => {
            if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
                headers.push(("x-goog-api-key".to_string(), key.to_string()));
            }
            let mut body = json!({
                "contents": [
                    {
                        "role": "user",
                        "parts": [{ "text": user }]
                    }
                ],
                "generationConfig": {
                    "maxOutputTokens": max_tokens,
                    "temperature": 0,
                    "responseMimeType": "application/json"
                }
            });
            if !system.is_empty() {
                body["systemInstruction"] = json!({
                    "parts": [{ "text": system }]
                });
            }
            body
        }
    };

    let body = serde_json::to_vec(&payload).map_err(|_| Error::InvalidInput)?;
    Ok(HttpRequest {
        url,
        headers,
        body,
        timeout_ms: req.timeout_ms.max(500),
    })
}

/// Parses a provider's HTTP 200 JSON response into text content and optional model metadata.
pub fn parse_api_response(protocol: ApiProtocol, body: &[u8]) -> Result<ParsedApiResponse> {
    let root: Value = serde_json::from_slice(body).map_err(|_| Error::InvalidInput)?;
    match protocol {
        ApiProtocol::OpenAiCompatible => {
            let detected_model = root
                .get("model")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let content = root
                .get("choices")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|choice| choice.get("message"))
                .and_then(|msg| msg.get("content"))
                .ok_or(Error::InvalidInput)?;
            let text = match content {
                Value::String(s) => s.clone(),
                Value::Array(parts) => parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => return Err(Error::InvalidInput),
            };
            if text.trim().is_empty() {
                return Err(Error::InvalidInput);
            }
            Ok(ParsedApiResponse {
                text,
                detected_model,
            })
        }
        ApiProtocol::Anthropic => {
            let detected_model = root
                .get("model")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let blocks = root
                .get("content")
                .and_then(|v| v.as_array())
                .ok_or(Error::InvalidInput)?;
            let text = blocks
                .iter()
                .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n");
            if text.trim().is_empty() {
                return Err(Error::InvalidInput);
            }
            Ok(ParsedApiResponse {
                text,
                detected_model,
            })
        }
        ApiProtocol::Gemini => {
            let detected_model = root
                .get("modelVersion")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let parts = root
                .get("candidates")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|c| c.get("content"))
                .and_then(|c| c.get("parts"))
                .and_then(|v| v.as_array())
                .ok_or(Error::InvalidInput)?;
            let text = parts
                .iter()
                .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n");
            if text.trim().is_empty() {
                return Err(Error::InvalidInput);
            }
            Ok(ParsedApiResponse {
                text,
                detected_model,
            })
        }
    }
}

/// Maps non-2xx HTTP responses into actionable Chinese/English diagnostics (secret-redacted).
pub fn map_http_error(status: u16, body: &[u8], api_key: Option<&str>) -> String {
    let server_detail = extract_error_message(body);
    let base = match status {
        401 => "HTTP 401：API Key 无效或已过期，请检查密钥配置 / HTTP 401: Unauthorized — invalid or expired API key".to_string(),
        403 => "HTTP 403：无权访问该接口或模型，请检查权限与区域限制 / HTTP 403: Forbidden — check API key permissions or region".to_string(),
        404 => "HTTP 404：接口地址或模型名称不存在，请检查 Base URL 与 Model / HTTP 404: Endpoint or model not found — check Base URL and model".to_string(),
        429 => "HTTP 429：触发速率限制或账户额度不足，请稍后重试 / HTTP 429: Rate limited or quota exceeded".to_string(),
        500..=599 => format!(
            "HTTP {status}：远端服务端错误，请稍后重试 / HTTP {status}: Upstream server error"
        ),
        _ => format!("HTTP {status}：请求被服务端拒绝 / HTTP {status}: Request rejected"),
    };
    let full = match server_detail {
        Some(detail) if !detail.is_empty() => format!("{base} ({detail})"),
        _ => base,
    };
    match api_key {
        Some(secret) => redact(&full, secret),
        None => full,
    }
}

/// Maps WinHTTP/network errors into actionable Chinese/English diagnostics (secret-redacted).
pub fn map_network_error(err: &Error, api_key: Option<&str>) -> String {
    let raw = match err {
        Error::Io {
            kind: std::io::ErrorKind::TimedOut,
            message,
        } => format!("连接超时，请检查网络或代理设置 / Connection timed out ({message})"),
        Error::Io { message, .. } => {
            format!("网络或 TLS 连接失败，请检查 Base URL、证书与代理 / Network or TLS error ({message})")
        }
        Error::InvalidInput => {
            "Base URL 或模型配置无效，请检查地址格式 / Invalid Base URL or model configuration"
                .to_string()
        }
        other => format!("网络请求失败 / Network request failed: {other}"),
    };
    match api_key {
        Some(secret) => redact(&raw, secret),
        None => raw,
    }
}

fn extract_error_message(body: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(body).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(text) {
        let msg = val
            .get("error")
            .and_then(|e| {
                e.get("message")
                    .and_then(|m| m.as_str())
                    .or_else(|| e.as_str())
            })
            .or_else(|| val.get("message").and_then(|m| m.as_str()));
        if let Some(m) = msg {
            return Some(truncate_snippet(m, 160));
        }
    }
    Some(truncate_snippet(text, 160))
}

fn truncate_snippet(text: &str, max_bytes: usize) -> String {
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.len() <= max_bytes {
        compact
    } else {
        let mut end = max_bytes;
        while !compact.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &compact[..end])
    }
}

/// Direct API provider implementing [`AiProvider`] over an [`HttpTransport`] (WinHTTP by default).
pub struct HttpApiProvider {
    profile: AiProfile,
    secrets: SecretStore,
    transport: Arc<dyn HttpTransport>,
    probe_timeout_ms: u64,
}

impl HttpApiProvider {
    /// Creates an [`HttpApiProvider`] backed by Windows native [`WinHttpTransport`].
    pub fn new(profile: AiProfile, secrets: SecretStore) -> Result<Self> {
        Self::with_transport(profile, secrets, Arc::new(WinHttpTransport::new()))
    }

    /// Creates an [`HttpApiProvider`] with an injected [`HttpTransport`] (for tests).
    pub fn with_transport(
        profile: AiProfile,
        secrets: SecretStore,
        transport: Arc<dyn HttpTransport>,
    ) -> Result<Self> {
        if profile.api_protocol().is_none() {
            return Err(Error::InvalidInput);
        }
        Ok(Self {
            profile,
            secrets,
            transport,
            probe_timeout_ms: DEFAULT_API_PROBE_TIMEOUT_MS,
        })
    }

    /// Overrides the probe timeout (milliseconds).
    pub fn with_probe_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.probe_timeout_ms = timeout_ms.max(100);
        self
    }

    /// Returns the underlying profile.
    pub fn profile(&self) -> &AiProfile {
        &self.profile
    }

    fn resolve_key(&self) -> Result<Option<String>> {
        self.secrets
            .resolve_secret(&self.profile.id, &self.profile.key_source)
    }

    fn resolve_endpoint(&self) -> Result<(ApiProtocol, String, String, String, bool)> {
        let protocol = self.profile.api_protocol().ok_or(Error::InvalidInput)?;
        let base_url = self
            .profile
            .effective_base_url()
            .ok_or(Error::InvalidInput)?;
        let model = self.profile.effective_model().ok_or(Error::InvalidInput)?;
        let endpoint_url = build_endpoint_url(protocol, &base_url, &model)?;
        let parsed = ParsedUrl::parse(&endpoint_url)?;
        parsed.ensure_transport_security()?;
        Ok((
            protocol,
            base_url,
            model,
            endpoint_url,
            parsed.is_loopback(),
        ))
    }
}

impl AiProvider for HttpApiProvider {
    fn probe(&self, cancel: &Cancellation) -> Result<ProbeReport> {
        cancel.check()?;
        let started = Instant::now();

        let (protocol, base_url, model, endpoint_url, is_loopback) = match self.resolve_endpoint() {
            Ok(v) => v,
            Err(err) => {
                return Ok(ProbeReport {
                    ok: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    resolved_path_or_url: self.profile.effective_base_url().unwrap_or_default(),
                    detected_model: self.profile.effective_model(),
                    auth_summary: self.profile.key_source.summary(),
                    diagnostic: Some(map_network_error(&err, None)),
                });
            }
        };

        let api_key = match self.resolve_key() {
            Ok(k) => k,
            Err(err) => {
                return Ok(ProbeReport {
                    ok: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    resolved_path_or_url: endpoint_url,
                    detected_model: Some(model),
                    auth_summary: self.profile.key_source.summary(),
                    diagnostic: Some(format!(
                        "无法读取本地加密凭据，请重新输入 API Key / Failed to read stored API key: {err}"
                    )),
                });
            }
        };

        if api_key.is_none() && !is_loopback {
            let diag = match &self.profile.key_source {
                KeySource::Dpapi => {
                    "尚未配置 API Key，请输入密钥或 `env:VAR_NAME` / API key is not configured"
                        .to_string()
                }
                KeySource::EnvVar(var) => format!(
                    "环境变量 `{var}` 未设置或为空 / Environment variable `{var}` is not set"
                ),
            };
            return Ok(ProbeReport {
                ok: false,
                latency_ms: started.elapsed().as_millis() as u64,
                resolved_path_or_url: endpoint_url,
                detected_model: Some(model),
                auth_summary: self.profile.key_source.summary(),
                diagnostic: Some(diag),
            });
        }

        let auth_summary = if api_key.is_none() && is_loopback {
            "none (localhost)".to_string()
        } else {
            self.profile.key_source.summary()
        };

        let probe_req = StructuredRequest {
            system_prompt: String::new(),
            user_prompt: API_PROBE_USER_PROMPT.to_string(),
            max_tokens: 8,
            timeout_ms: self.probe_timeout_ms,
        };
        let http_req =
            build_api_request(protocol, &base_url, &model, api_key.as_deref(), &probe_req)?;

        let resp = match self.transport.post(&http_req, cancel) {
            Ok(resp) => resp,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(err) => {
                return Ok(ProbeReport {
                    ok: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    resolved_path_or_url: endpoint_url,
                    detected_model: Some(model),
                    auth_summary,
                    diagnostic: Some(map_network_error(&err, api_key.as_deref())),
                });
            }
        };

        let latency_ms = started.elapsed().as_millis() as u64;
        if !(200..300).contains(&resp.status) {
            return Ok(ProbeReport {
                ok: false,
                latency_ms,
                resolved_path_or_url: endpoint_url,
                detected_model: Some(model),
                auth_summary,
                diagnostic: Some(map_http_error(resp.status, &resp.body, api_key.as_deref())),
            });
        }

        match parse_api_response(protocol, &resp.body) {
            Ok(parsed) => Ok(ProbeReport {
                ok: true,
                latency_ms,
                resolved_path_or_url: endpoint_url,
                detected_model: parsed.detected_model.or(Some(model)),
                auth_summary,
                diagnostic: None,
            }),
            Err(_) => {
                let raw_snippet = truncate_snippet(&String::from_utf8_lossy(&resp.body), 160);
                let safe_snippet = api_key
                    .as_deref()
                    .map(|k| redact(&raw_snippet, k))
                    .unwrap_or(raw_snippet);
                Ok(ProbeReport {
                    ok: false,
                    latency_ms,
                    resolved_path_or_url: endpoint_url,
                    detected_model: Some(model),
                    auth_summary,
                    diagnostic: Some(format!(
                        "HTTP {} 返回格式不符合协议预期 / Unexpected response schema: {safe_snippet}",
                        resp.status
                    )),
                })
            }
        }
    }

    fn complete_json(
        &self,
        req: &StructuredRequest,
        cancel: &Cancellation,
    ) -> Result<serde_json::Value> {
        cancel.check()?;
        let (protocol, base_url, model, _endpoint_url, is_loopback) = self.resolve_endpoint()?;
        let api_key = self.resolve_key()?;
        if api_key.is_none() && !is_loopback {
            return Err(Error::NotReady);
        }

        let http_req = build_api_request(protocol, &base_url, &model, api_key.as_deref(), req)?;
        let resp = self.transport.post(&http_req, cancel)?;
        if !(200..300).contains(&resp.status) {
            let diagnostic = map_http_error(resp.status, &resp.body, api_key.as_deref());
            return Err(Error::Io {
                kind: std::io::ErrorKind::Other,
                message: diagnostic,
            });
        }
        let parsed = parse_api_response(protocol, &resp.body)?;
        extract_json_value(&parsed.text)
    }
}

// ---------------------------------------------------------------- WinHTTP Transport

/// Native Windows WinHTTP POST transport (`Win32_Networking_WinHttp`).
#[derive(Clone, Debug)]
pub struct WinHttpTransport {
    user_agent: String,
    response_limit: usize,
}

impl Default for WinHttpTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl WinHttpTransport {
    pub fn new() -> Self {
        Self {
            user_agent: USER_AGENT.to_string(),
            response_limit: MAX_API_RESPONSE_BYTES,
        }
    }

    pub fn with_response_limit(mut self, bytes: usize) -> Self {
        self.response_limit = bytes.max(1024);
        self
    }
}

/// Overall wall-clock limit for one request, as a multiple of the per-phase `timeout_ms`.
#[cfg(windows)]
const OVERALL_DEADLINE_FACTOR: u64 = 3;

/// Request handle shared between the WinHTTP worker and the caller so a cancellation or the
/// overall deadline can abort a blocked `WinHttpSendRequest` / `WinHttpReadData` by closing it.
#[cfg(windows)]
#[derive(Default)]
struct AbortSlot {
    handle: Option<usize>,
    aborted: bool,
}

#[cfg(windows)]
type SharedAbort = std::sync::Arc<std::sync::Mutex<AbortSlot>>;

#[cfg(windows)]
fn close_winhttp_handle(raw: usize) {
    // SAFETY: `raw` is a live HINTERNET taken out of the shared slot exactly once.
    unsafe {
        let _ =
            windows::Win32::Networking::WinHttp::WinHttpCloseHandle(raw as *mut core::ffi::c_void);
    }
}

/// Marks the request aborted and closes its handle (if the worker already published it).
#[cfg(windows)]
fn abort_request(slot: &SharedAbort) {
    let taken = {
        let mut guard = slot.lock().unwrap_or_else(|p| p.into_inner());
        guard.aborted = true;
        guard.handle.take()
    };
    if let Some(raw) = taken {
        close_winhttp_handle(raw);
    }
}

#[cfg(windows)]
impl HttpTransport for WinHttpTransport {
    fn post(&self, req: &HttpRequest, cancel: &Cancellation) -> Result<HttpResponse> {
        cancel.check()?;
        let parsed = ParsedUrl::parse(&req.url)?;
        parsed.ensure_transport_security()?;
        let req_clone = req.clone();
        let ua = self.user_agent.clone();
        let limit = self.response_limit;
        let worker_cancel = cancel.clone();
        let slot: SharedAbort = SharedAbort::default();
        let worker_slot = slot.clone();

        // Execute synchronous WinHTTP I/O on a helper thread; cancellation and the overall
        // wall-clock deadline close the request handle, which aborts any blocked WinHTTP call
        // (DNS, connect, TLS handshake or a slow-drip body) so the worker exits promptly too.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = winhttp_post_blocking(
                &ua,
                &parsed,
                &req_clone,
                limit,
                &worker_cancel,
                &worker_slot,
            );
            let _ = tx.send(result);
        });

        // `timeout_ms` bounds each WinHTTP phase (connect / send / each read). The overall cap
        // is looser so a healthy but slow generation (e.g. a local model) still completes,
        // while a slow-drip server cannot hold the request open indefinitely.
        let total = req
            .timeout_ms
            .max(500)
            .saturating_mul(OVERALL_DEADLINE_FACTOR);
        let deadline = std::time::Instant::now() + Duration::from_millis(total);
        loop {
            if let Err(err) = cancel.check() {
                abort_request(&slot);
                return Err(err);
            }
            if std::time::Instant::now() >= deadline {
                abort_request(&slot);
                return Err(Error::Io {
                    kind: std::io::ErrorKind::TimedOut,
                    message: format!("request exceeded {total} ms"),
                });
            }
            match rx.recv_timeout(Duration::from_millis(25)) {
                Ok(result) => return result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(Error::Io {
                        kind: std::io::ErrorKind::BrokenPipe,
                        message: "WinHTTP worker terminated unexpectedly".into(),
                    });
                }
            }
        }
    }
}

#[cfg(windows)]
fn winhttp_post_blocking(
    user_agent: &str,
    url: &ParsedUrl,
    req: &HttpRequest,
    response_limit: usize,
    cancel: &Cancellation,
    abort: &SharedAbort,
) -> Result<HttpResponse> {
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::*;

    struct Handle(*mut core::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Handle was created by WinHttpOpen / Connect / OpenRequest and closed once.
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn wide_nul(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn map_win_err(what: &str, err: windows::core::Error) -> Error {
        let code = err.code().0 as u32 & 0xFFFF;
        // ERROR_WINHTTP_TIMEOUT = 12002
        let kind = if code == 12002 {
            std::io::ErrorKind::TimedOut
        } else {
            std::io::ErrorKind::Other
        };
        Error::Io {
            kind,
            message: format!("{what}: {err}"),
        }
    }

    fn last_os_err(what: &str) -> Error {
        let os_err = std::io::Error::last_os_error();
        let kind = if os_err.raw_os_error() == Some(12002) {
            std::io::ErrorKind::TimedOut
        } else {
            os_err.kind()
        };
        Error::Io {
            kind,
            message: format!("{what}: {os_err}"),
        }
    }

    cancel.check()?;
    let timeout_ms = i32::try_from(req.timeout_ms.clamp(500, i32::MAX as u64)).unwrap_or(10_000);
    let ua_w = wide_nul(user_agent);
    let host_w = wide_nul(&url.host);
    let verb_w = wide_nul("POST");
    let path_w = wide_nul(&url.path);

    // SAFETY: Every pointer passed to WinHTTP either comes from a live stack Vec in this function
    // or is a documented optional null pointer. Every HINTERNET is wrapped in RAII `Handle`.
    unsafe {
        let session = Handle(WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(last_os_err("WinHttpOpen failed"));
        }

        WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms)
            .map_err(|e| map_win_err("WinHttpSetTimeouts failed", e))?;

        // Never follow redirects: WinHTTP would replay the API key header to the new host.
        let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(session.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&redirect_policy),
        );

        let connect = Handle(WinHttpConnect(
            session.0,
            PCWSTR(host_w.as_ptr()),
            url.port,
            0,
        ));
        if connect.0.is_null() {
            return Err(last_os_err("WinHttpConnect failed"));
        }

        let flags = if url.secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let raw_request = WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if raw_request.is_null() {
            return Err(last_os_err("WinHttpOpenRequest failed"));
        }
        // Publish the request handle so the caller can abort it; whoever takes it out of the
        // slot closes it (the caller on abort, otherwise `SharedRequest::drop` below).
        struct SharedRequest<'a>(&'a SharedAbort);
        impl Drop for SharedRequest<'_> {
            fn drop(&mut self) {
                let taken = self
                    .0
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .handle
                    .take();
                if let Some(raw) = taken {
                    close_winhttp_handle(raw);
                }
            }
        }
        {
            let mut guard = abort.lock().unwrap_or_else(|p| p.into_inner());
            if guard.aborted {
                drop(guard);
                let _ = WinHttpCloseHandle(raw_request);
                return Err(Error::Cancelled);
            }
            guard.handle = Some(raw_request as usize);
        }
        let _request_guard = SharedRequest(abort);
        let request_ptr = raw_request;
        // Once the caller aborted, `request_ptr` is closed: never touch it again. (A call already
        // blocked inside WinHTTP is cancelled by that close, which is the documented mechanism.)
        let ensure_open = || -> Result<()> {
            if abort.lock().unwrap_or_else(|p| p.into_inner()).aborted {
                Err(Error::Cancelled)
            } else {
                Ok(())
            }
        };

        if !req.headers.is_empty() {
            let mut header_block = String::new();
            for (name, value) in &req.headers {
                if name.contains(['\r', '\n']) || value.contains(['\r', '\n']) {
                    return Err(Error::InvalidInput);
                }
                header_block.push_str(name);
                header_block.push_str(": ");
                header_block.push_str(value);
                header_block.push_str("\r\n");
            }
            let headers_w: Vec<u16> = header_block.encode_utf16().collect();
            ensure_open()?;
            WinHttpAddRequestHeaders(
                request_ptr,
                &headers_w,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
            .map_err(|e| map_win_err("WinHttpAddRequestHeaders failed", e))?;
        }

        cancel.check()?;
        let body_len = u32::try_from(req.body.len()).map_err(|_| Error::InvalidInput)?;
        let body_ptr = if body_len == 0 {
            None
        } else {
            Some(req.body.as_ptr().cast())
        };
        ensure_open()?;
        WinHttpSendRequest(request_ptr, None, body_ptr, body_len, body_len, 0)
            .map_err(|e| map_win_err("WinHttpSendRequest failed", e))?;

        cancel.check()?;
        ensure_open()?;
        WinHttpReceiveResponse(request_ptr, std::ptr::null_mut())
            .map_err(|e| map_win_err("WinHttpReceiveResponse failed", e))?;

        let mut status: u32 = 0;
        let mut status_size = std::mem::size_of::<u32>() as u32;
        ensure_open()?;
        WinHttpQueryHeaders(
            request_ptr,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(std::ptr::addr_of_mut!(status).cast()),
            &mut status_size,
            std::ptr::null_mut(),
        )
        .map_err(|e| map_win_err("WinHttpQueryHeaders failed", e))?;

        let mut out = Vec::new();
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            cancel.check()?;
            let mut read: u32 = 0;
            ensure_open()?;
            WinHttpReadData(
                request_ptr,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|e| map_win_err("WinHttpReadData failed", e))?;
            if read == 0 {
                break;
            }
            let read = read as usize;
            if out.len().saturating_add(read) > response_limit {
                return Err(Error::Io {
                    kind: std::io::ErrorKind::InvalidData,
                    message: format!("response exceeded {response_limit} byte limit"),
                });
            }
            out.extend_from_slice(&chunk[..read]);
        }

        let status_u16 = u16::try_from(status).unwrap_or(500);
        Ok(HttpResponse {
            status: status_u16,
            body: out,
        })
    }
}

#[cfg(not(windows))]
impl HttpTransport for WinHttpTransport {
    fn post(&self, _req: &HttpRequest, _cancel: &Cancellation) -> Result<HttpResponse> {
        Err(Error::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AiProviderKind;
    use std::sync::Mutex;

    struct StubHttpTransport {
        response: Mutex<Option<Result<HttpResponse>>>,
        captured: Mutex<Vec<HttpRequest>>,
    }

    impl StubHttpTransport {
        fn responding(status: u16, body: impl Into<Vec<u8>>) -> Arc<Self> {
            Arc::new(Self {
                response: Mutex::new(Some(Ok(HttpResponse {
                    status,
                    body: body.into(),
                }))),
                captured: Mutex::new(Vec::new()),
            })
        }

        fn failing(err: Error) -> Arc<Self> {
            Arc::new(Self {
                response: Mutex::new(Some(Err(err))),
                captured: Mutex::new(Vec::new()),
            })
        }

        fn last_request(&self) -> Option<HttpRequest> {
            self.captured.lock().unwrap().last().cloned()
        }
    }

    impl HttpTransport for StubHttpTransport {
        fn post(&self, req: &HttpRequest, cancel: &Cancellation) -> Result<HttpResponse> {
            cancel.check()?;
            self.captured.lock().unwrap().push(req.clone());
            self.response
                .lock()
                .unwrap()
                .clone()
                .unwrap_or(Err(Error::NotReady))
        }
    }

    #[test]
    fn url_parsing_supports_https_http_ipv6_and_rejects_bad_urls() {
        let https = ParsedUrl::parse("https://api.openai.com/v1/chat/completions").unwrap();
        assert!(https.secure);
        assert_eq!(https.host, "api.openai.com");
        assert_eq!(https.port, 443);
        assert_eq!(https.path, "/v1/chat/completions");
        assert!(!https.is_loopback());

        let local = ParsedUrl::parse("http://127.0.0.1:11434/v1/chat/completions").unwrap();
        assert!(!local.secure);
        assert_eq!(local.port, 11434);
        assert!(local.is_loopback());

        let ipv6 = ParsedUrl::parse("http://[::1]:8080/v1/messages").unwrap();
        assert_eq!(ipv6.host, "::1");
        assert_eq!(ipv6.port, 8080);
        assert!(ipv6.is_loopback());

        for bad in [
            "",
            "ftp://example.com/v1",
            "https://user:pass@api.openai.com/v1",
            "https:///v1",
            "https://api.openai.com:notaport/v1",
        ] {
            assert!(ParsedUrl::parse(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn openai_request_and_response_serialization_match_protocol() {
        let req = StructuredRequest {
            system_prompt: "You output JSON.".into(),
            user_prompt: "Analyze change".into(),
            max_tokens: 256,
            timeout_ms: 8_000,
        };
        let http = build_api_request(
            ApiProtocol::OpenAiCompatible,
            "https://api.openai.com/v1/",
            "gpt-4o-mini",
            Some("sk-test-openai"),
            &req,
        )
        .unwrap();
        assert_eq!(http.url, "https://api.openai.com/v1/chat/completions");
        assert!(http
            .headers
            .contains(&("Authorization".into(), "Bearer sk-test-openai".into())));
        let body: Value = serde_json::from_slice(&http.body).unwrap();
        assert_eq!(body["model"], "gpt-4o-mini");
        assert_eq!(body["response_format"]["type"], "json_object");
        assert_eq!(body["messages"].as_array().unwrap().len(), 2);

        let parsed = parse_api_response(
            ApiProtocol::OpenAiCompatible,
            br#"{"model":"gpt-4o-mini-2024","choices":[{"message":{"content":"{\"ok\":true}"}}]}"#,
        )
        .unwrap();
        assert_eq!(parsed.detected_model.as_deref(), Some("gpt-4o-mini-2024"));
        assert_eq!(parsed.text, "{\"ok\":true}");
    }

    #[test]
    fn anthropic_request_and_response_serialization_match_protocol() {
        let req = StructuredRequest {
            system_prompt: "JSON only".into(),
            user_prompt: "Check blast radius".into(),
            max_tokens: 512,
            timeout_ms: 8_000,
        };
        let http = build_api_request(
            ApiProtocol::Anthropic,
            "https://api.anthropic.com",
            "claude-3-5-haiku-latest",
            Some("sk-ant-test"),
            &req,
        )
        .unwrap();
        assert_eq!(http.url, "https://api.anthropic.com/v1/messages");
        assert!(http
            .headers
            .contains(&("x-api-key".into(), "sk-ant-test".into())));
        assert!(http
            .headers
            .contains(&("anthropic-version".into(), "2023-06-01".into())));
        let body: Value = serde_json::from_slice(&http.body).unwrap();
        assert_eq!(body["system"], "JSON only");
        assert_eq!(body["max_tokens"], 512);

        let parsed = parse_api_response(
            ApiProtocol::Anthropic,
            br#"{"model":"claude-3-5-haiku-20241022","content":[{"type":"text","text":"{\"heat\":88}"}]}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.detected_model.as_deref(),
            Some("claude-3-5-haiku-20241022")
        );
        assert_eq!(parsed.text, "{\"heat\":88}");
    }

    #[test]
    fn gemini_request_and_response_serialization_match_protocol() {
        let req = StructuredRequest {
            system_prompt: "Strict JSON".into(),
            user_prompt: "Rank items".into(),
            max_tokens: 128,
            timeout_ms: 8_000,
        };
        let http = build_api_request(
            ApiProtocol::Gemini,
            "https://generativelanguage.googleapis.com",
            "gemini-2.5-flash",
            Some("AIza-test-key"),
            &req,
        )
        .unwrap();
        assert_eq!(
            http.url,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent"
        );
        assert!(http
            .headers
            .contains(&("x-goog-api-key".into(), "AIza-test-key".into())));
        let body: Value = serde_json::from_slice(&http.body).unwrap();
        assert_eq!(
            body["generationConfig"]["responseMimeType"],
            "application/json"
        );
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "Strict JSON");

        let parsed = parse_api_response(
            ApiProtocol::Gemini,
            br#"{"modelVersion":"gemini-2.5-flash-001","candidates":[{"content":{"parts":[{"text":"{\"ok\":true}"}]}}]}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.detected_model.as_deref(),
            Some("gemini-2.5-flash-001")
        );
        assert_eq!(parsed.text, "{\"ok\":true}");
    }

    #[test]
    fn error_mapping_covers_status_codes_and_redacts_secrets() {
        let secret = "sk-super-secret-value-999";
        let e401 = map_http_error(
            401,
            format!(r#"{{"error":{{"message":"Bad key {secret}"}}}}"#).as_bytes(),
            Some(secret),
        );
        assert!(e401.contains("401"));
        assert!(!e401.contains(secret));
        assert!(e401.contains("[REDACTED]"));

        assert!(map_http_error(403, b"", None).contains("403"));
        assert!(map_http_error(404, b"", None).contains("404"));
        assert!(map_http_error(429, b"", None).contains("429"));
        assert!(map_http_error(503, b"", None).contains("503"));

        let timeout = map_network_error(
            &Error::Io {
                kind: std::io::ErrorKind::TimedOut,
                message: format!("timed out using {secret}"),
            },
            Some(secret),
        );
        assert!(timeout.contains("超时"));
        assert!(!timeout.contains(secret));
    }

    #[test]
    fn plain_http_is_only_allowed_for_loopback_and_debug_redacts_headers() {
        assert!(ParsedUrl::parse("https://api.example.com/v1")
            .unwrap()
            .ensure_transport_security()
            .is_ok());
        assert!(ParsedUrl::parse("http://localhost:11434/v1")
            .unwrap()
            .ensure_transport_security()
            .is_ok());
        assert!(ParsedUrl::parse("http://api.example.com/v1")
            .unwrap()
            .ensure_transport_security()
            .is_err());
        let err = WinHttpTransport::new().post(
            &HttpRequest {
                url: "http://api.example.com/v1/chat".into(),
                headers: vec![("Authorization".into(), "Bearer sk-leak".into())],
                body: Vec::new(),
                timeout_ms: 1_000,
            },
            &Cancellation::default(),
        );
        assert!(err.is_err());

        let req = HttpRequest {
            url: "https://api.example.com".into(),
            headers: vec![("x-api-key".into(), "sk-should-not-print".into())],
            body: b"{}".to_vec(),
            timeout_ms: 1_000,
        };
        let debug = format!("{req:?}");
        assert!(debug.contains("x-api-key"));
        assert!(!debug.contains("sk-should-not-print"));
    }

    // The probe stores its key through DPAPI, which only exists on Windows.
    #[cfg(windows)]
    #[test]
    fn probe_sends_minimal_max_tokens_8_and_handles_errors() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path().join("ai-secrets.bin"));
        #[cfg(windows)]
        store.set("api-default", "sk-probe-secret").unwrap();

        let profile = AiProfile {
            id: "api-default".into(),
            kind: AiProviderKind::OpenAiCompatibleApi,
            display_name: "OpenAI".into(),
            cli_path: None,
            model: Some("gpt-4o-mini".into()),
            base_url: Some("https://api.openai.com/v1".into()),
            key_source: KeySource::Dpapi,
        };

        let stub_ok = StubHttpTransport::responding(
            200,
            br#"{"model":"gpt-4o-mini","choices":[{"message":{"content":"{\"ok\":true}"}}]}"#
                .to_vec(),
        );
        let provider =
            HttpApiProvider::with_transport(profile.clone(), store.clone(), stub_ok.clone())
                .unwrap();
        let report = provider.probe(&Cancellation::default()).unwrap();
        assert!(report.ok, "unexpected failure: {report:?}");
        assert_eq!(report.detected_model.as_deref(), Some("gpt-4o-mini"));

        let sent = stub_ok.last_request().unwrap();
        let sent_json: Value = serde_json::from_slice(&sent.body).unwrap();
        assert_eq!(sent_json["max_tokens"], 8);

        let stub_401 =
            StubHttpTransport::responding(401, br#"{"error":{"message":"invalid key"}}"#.to_vec());
        let provider_401 =
            HttpApiProvider::with_transport(profile.clone(), store.clone(), stub_401).unwrap();
        let report_401 = provider_401.probe(&Cancellation::default()).unwrap();
        assert!(!report_401.ok);
        assert!(report_401.diagnostic.as_deref().unwrap().contains("401"));

        let stub_net = StubHttpTransport::failing(Error::Io {
            kind: std::io::ErrorKind::TimedOut,
            message: "connect timeout".into(),
        });
        let provider_net = HttpApiProvider::with_transport(profile, store, stub_net).unwrap();
        let report_net = provider_net.probe(&Cancellation::default()).unwrap();
        assert!(!report_net.ok);
        assert!(report_net.diagnostic.as_deref().unwrap().contains("超时"));
    }

    #[cfg(windows)]
    #[test]
    fn real_winhttp_posts_custom_headers_and_body_to_local_loopback_server() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let received = String::from_utf8_lossy(&buf[..n]).into_owned();
            let body = r#"{"model":"local-anthropic","content":[{"type":"text","text":"{\"ok\":true,\"from\":\"winhttp\"}"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();
            received
        });

        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path().join("ai-secrets.bin"));
        store.set("local-ant", "sk-local-winhttp-test").unwrap();

        let profile = AiProfile {
            id: "local-ant".into(),
            kind: AiProviderKind::AnthropicApi,
            display_name: "Local Anthropic".into(),
            cli_path: None,
            model: Some("claude-test".into()),
            base_url: Some(format!("http://127.0.0.1:{port}")),
            key_source: KeySource::Dpapi,
        };
        let provider = HttpApiProvider::new(profile, store).unwrap();
        let req = StructuredRequest {
            system_prompt: "JSON only".into(),
            user_prompt: "ping".into(),
            max_tokens: 16,
            timeout_ms: 5_000,
        };
        let result = provider
            .complete_json(&req, &Cancellation::default())
            .unwrap();
        assert_eq!(result["ok"], serde_json::json!(true));
        assert_eq!(result["from"], serde_json::json!("winhttp"));

        let raw_http = server.join().unwrap();
        let lower = raw_http.to_ascii_lowercase();
        assert!(raw_http.starts_with("POST /v1/messages HTTP/1.1"));
        assert!(lower.contains("x-api-key: sk-local-winhttp-test"));
        assert!(lower.contains("anthropic-version: 2023-06-01"));
    }

    #[test]
    fn loopback_openai_compatible_endpoint_allows_empty_api_key_while_remote_requires_key() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path().join("ai-secrets.bin"));

        // Localhost (e.g. Ollama) probes cleanly with no API key.
        let local_profile = AiProfile {
            id: "ollama".into(),
            kind: AiProviderKind::OpenAiCompatibleApi,
            display_name: "Ollama".into(),
            cli_path: None,
            model: Some("qwen2.5-coder".into()),
            base_url: Some("http://127.0.0.1:11434/v1".into()),
            key_source: KeySource::Dpapi,
        };
        let stub = StubHttpTransport::responding(
            200,
            br#"{"model":"qwen2.5-coder","choices":[{"message":{"content":"{\"ok\":true}"}}]}"#
                .to_vec(),
        );
        let local_provider =
            HttpApiProvider::with_transport(local_profile, store.clone(), stub.clone()).unwrap();
        let report = local_provider.probe(&Cancellation::default()).unwrap();
        assert!(report.ok);
        assert_eq!(report.auth_summary, "none (localhost)");
        assert!(!stub
            .last_request()
            .unwrap()
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("authorization")));

        // Remote host with missing EnvVar fails with actionable diagnostic before calling transport.
        let remote_profile = AiProfile {
            id: "remote-gemini".into(),
            kind: AiProviderKind::GeminiApi,
            display_name: "Gemini".into(),
            cli_path: None,
            model: Some("gemini-2.5-flash".into()),
            base_url: None,
            key_source: KeySource::EnvVar("ROVE_NONEXISTENT_TEST_KEY_9999".into()),
        };
        let stub_remote = StubHttpTransport::responding(200, b"{}".to_vec());
        let remote_provider =
            HttpApiProvider::with_transport(remote_profile, store, stub_remote.clone()).unwrap();
        let remote_report = remote_provider.probe(&Cancellation::default()).unwrap();
        assert!(!remote_report.ok);
        assert!(remote_report
            .diagnostic
            .as_deref()
            .unwrap()
            .contains("ROVE_NONEXISTENT_TEST_KEY_9999"));
        assert!(stub_remote.last_request().is_none());
    }
}
