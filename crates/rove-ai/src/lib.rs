//! Local AI provider abstraction for Rove Review Workbench (GPUI-free core crate).
//!
//! Network access is strictly opt-in and isolated to this crate via Windows native WinHTTP
//! or local user-installed CLI tools (`claude`, `codex`, `agy`).

pub mod cli;
pub mod config;
pub mod http_api;
pub mod secrets;

pub use cli::{
    build_agy_args, build_claude_args, build_codex_args, build_command, discover_cli,
    discover_cli_with_env, resolve_cli_path, resolve_cli_path_with_env, CliProvider, WrapperKind,
};
pub use config::{
    AiConfig, AiProfile, AiProviderKind, ApiProtocol, KeySource, ReviewAiFeatures, PROFILE_AGY_CLI,
    PROFILE_API_DEFAULT, PROFILE_CLAUDE_CLI, PROFILE_CODEX_CLI, SETTING_ACTIVE_PROFILE,
    SETTING_ENABLED, SETTING_PROFILES, SETTING_REVIEW_FEATURES,
};
pub use http_api::{
    build_api_request, build_endpoint_url, map_http_error, map_network_error, parse_api_response,
    HttpApiProvider, HttpRequest, HttpResponse, HttpTransport, ParsedApiResponse, ParsedUrl,
    WinHttpTransport,
};
pub use secrets::{dpapi_decrypt, dpapi_encrypt, redact, redact_many, resolve_secret, SecretStore};

use rove_base::{Cancellation, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

/// Result of a connectivity probe for a configured AI provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeReport {
    pub ok: bool,
    pub latency_ms: u64,
    pub resolved_path_or_url: String,
    pub detected_model: Option<String>,
    pub auth_summary: String,
    pub diagnostic: Option<String>,
}

/// Structured JSON-only completion request for Review Workbench enhancement signals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredRequest {
    pub system_prompt: String,
    pub user_prompt: String,
    pub max_tokens: u32,
    pub timeout_ms: u64,
}

/// Unified provider interface for connectivity testing and structured JSON inference.
pub trait AiProvider: Send + Sync {
    fn probe(&self, cancel: &Cancellation) -> Result<ProbeReport>;
    fn complete_json(&self, req: &StructuredRequest, cancel: &Cancellation) -> Result<Value>;
}

/// Factory that instantiates a concrete [`AiProvider`] for a given [`AiProfile`].
///
/// Swap out via [`AiService::with_factory`] or [`AiService::with_provider`] in UI and
/// `rove-review` tests to run fully deterministic, zero-I/O test suites.
pub trait AiProviderFactory: Send + Sync {
    fn build(&self, profile: &AiProfile, secrets: &SecretStore) -> Result<Arc<dyn AiProvider>>;
}

/// Default production factory building [`CliProvider`] for local CLIs and
/// [`HttpApiProvider`] (Windows native WinHTTP) for Direct API profiles.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultProviderFactory;

impl AiProviderFactory for DefaultProviderFactory {
    fn build(&self, profile: &AiProfile, secrets: &SecretStore) -> Result<Arc<dyn AiProvider>> {
        if profile.is_cli() {
            Ok(Arc::new(CliProvider::new(profile.clone())?))
        } else {
            Ok(Arc::new(HttpApiProvider::new(
                profile.clone(),
                secrets.clone(),
            )?))
        }
    }
}

struct FixedProviderFactory(Arc<dyn AiProvider>);

impl AiProviderFactory for FixedProviderFactory {
    fn build(&self, _profile: &AiProfile, _secrets: &SecretStore) -> Result<Arc<dyn AiProvider>> {
        Ok(self.0.clone())
    }
}

/// Concrete local AI service coordinating configuration, encrypted secrets, provider
/// construction, connectivity probes, and opt-in structured JSON completions.
pub struct AiService {
    config: AiConfig,
    secrets: SecretStore,
    factory: Arc<dyn AiProviderFactory>,
}

impl AiService {
    /// Creates an [`AiService`] backed by [`DefaultProviderFactory`].
    pub fn new(config: AiConfig, secrets: SecretStore) -> Self {
        Self::with_factory(config, secrets, Arc::new(DefaultProviderFactory))
    }

    /// Loads configuration and secret store from `%APPDATA%\Rove\`, gracefully falling back
    /// to in-memory defaults when files are absent or `%APPDATA%` is unavailable.
    pub fn from_default_paths() -> Self {
        let config = AiConfig::default_config_path()
            .map(|p| AiConfig::load_or_default(&p))
            .unwrap_or_default();
        let secrets = SecretStore::default_path()
            .map(SecretStore::new)
            .unwrap_or_else(|| SecretStore::new(PathBuf::new()));
        Self::new(config, secrets)
    }

    /// Creates an [`AiService`] with a custom [`AiProviderFactory`] (for tests or custom transports).
    pub fn with_factory(
        config: AiConfig,
        secrets: SecretStore,
        factory: Arc<dyn AiProviderFactory>,
    ) -> Self {
        Self {
            config,
            secrets,
            factory,
        }
    }

    /// Convenience constructor that routes all profiles to a single mock [`AiProvider`].
    pub fn with_provider(config: AiConfig, provider: Arc<dyn AiProvider>) -> Self {
        Self::with_factory(
            config,
            SecretStore::new(PathBuf::new()),
            Arc::new(FixedProviderFactory(provider)),
        )
    }

    /// Returns the active [`AiConfig`].
    pub fn config(&self) -> &AiConfig {
        &self.config
    }

    /// Returns a mutable reference to [`AiConfig`].
    pub fn config_mut(&mut self) -> &mut AiConfig {
        &mut self.config
    }

    /// Replaces the current [`AiConfig`].
    pub fn set_config(&mut self, config: AiConfig) {
        self.config = config;
    }

    /// Returns the underlying [`SecretStore`].
    pub fn secrets(&self) -> &SecretStore {
        &self.secrets
    }

    /// Returns `true` when AI review enhancements are explicitly enabled.
    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    /// Returns the fine-grained Review Workbench AI feature switches.
    pub fn features(&self) -> &ReviewAiFeatures {
        &self.config.features
    }

    /// Builds a provider instance for an arbitrary [`AiProfile`].
    pub fn provider_for_profile(&self, profile: &AiProfile) -> Result<Arc<dyn AiProvider>> {
        self.factory.build(profile, &self.secrets)
    }

    /// Builds a provider instance for the currently active profile.
    pub fn provider_for_active(&self) -> Result<Arc<dyn AiProvider>> {
        let profile = self.config.active_profile().ok_or(Error::NotFound)?;
        self.provider_for_profile(profile)
    }

    /// Runs a connectivity probe against a specific [`AiProfile`].
    ///
    /// Works even when `config.enabled == false` so users can test credentials or CLI setup
    /// before enabling AI enhancements.
    pub fn probe_profile(&self, profile: &AiProfile, cancel: &Cancellation) -> Result<ProbeReport> {
        cancel.check()?;
        let provider = self.provider_for_profile(profile)?;
        provider.probe(cancel)
    }

    /// Runs a connectivity probe against the profile matching `profile_id`.
    pub fn probe_profile_id(&self, profile_id: &str, cancel: &Cancellation) -> Result<ProbeReport> {
        cancel.check()?;
        let profile = self.config.profile(profile_id).ok_or(Error::NotFound)?;
        self.probe_profile(profile, cancel)
    }

    /// Runs a connectivity probe against the currently active profile.
    pub fn probe_active(&self, cancel: &Cancellation) -> Result<ProbeReport> {
        cancel.check()?;
        let profile = self.config.active_profile().ok_or(Error::NotFound)?;
        self.probe_profile(profile, cancel)
    }

    /// Executes a structured JSON completion against a specific profile.
    pub fn complete_json_for_profile(
        &self,
        profile: &AiProfile,
        req: &StructuredRequest,
        cancel: &Cancellation,
    ) -> Result<Value> {
        cancel.check()?;
        let provider = self.provider_for_profile(profile)?;
        provider.complete_json(req, cancel)
    }
}

impl AiProvider for AiService {
    fn probe(&self, cancel: &Cancellation) -> Result<ProbeReport> {
        self.probe_active(cancel)
    }

    /// Executes structured JSON completion against the active profile.
    ///
    /// Returns [`Error::Unsupported`] without launching any CLI or network call when
    /// `config.enabled` is `false`.
    fn complete_json(&self, req: &StructuredRequest, cancel: &Cancellation) -> Result<Value> {
        cancel.check()?;
        if !self.config.enabled {
            return Err(Error::Unsupported);
        }
        let provider = self.provider_for_active()?;
        provider.complete_json(req, cancel)
    }
}

type CompletionHandler = dyn Fn(&StructuredRequest) -> Result<Value> + Send + Sync;

/// Lightweight mock [`AiProvider`] for `rove-ui` and `rove-review` tests.
pub struct MockAiProvider {
    probe_result: Result<ProbeReport>,
    completion: Arc<CompletionHandler>,
    probe_calls: AtomicUsize,
    complete_calls: AtomicUsize,
}

impl MockAiProvider {
    /// Creates a mock provider returning fixed probe and completion results.
    pub fn new(probe_result: Result<ProbeReport>, completion_result: Result<Value>) -> Self {
        Self {
            probe_result,
            completion: Arc::new(move |_| completion_result.clone()),
            probe_calls: AtomicUsize::new(0),
            complete_calls: AtomicUsize::new(0),
        }
    }

    /// Creates a mock provider with a dynamic completion callback.
    pub fn with_handler(
        probe_result: Result<ProbeReport>,
        handler: impl Fn(&StructuredRequest) -> Result<Value> + Send + Sync + 'static,
    ) -> Self {
        Self {
            probe_result,
            completion: Arc::new(handler),
            probe_calls: AtomicUsize::new(0),
            complete_calls: AtomicUsize::new(0),
        }
    }

    /// Number of times [`AiProvider::probe`] was called.
    pub fn probe_calls(&self) -> usize {
        self.probe_calls.load(Ordering::Relaxed)
    }

    /// Number of times [`AiProvider::complete_json`] was called.
    pub fn complete_calls(&self) -> usize {
        self.complete_calls.load(Ordering::Relaxed)
    }
}

impl AiProvider for MockAiProvider {
    fn probe(&self, cancel: &Cancellation) -> Result<ProbeReport> {
        cancel.check()?;
        self.probe_calls.fetch_add(1, Ordering::Relaxed);
        self.probe_result.clone()
    }

    fn complete_json(&self, req: &StructuredRequest, cancel: &Cancellation) -> Result<Value> {
        cancel.check()?;
        self.complete_calls.fetch_add(1, Ordering::Relaxed);
        (self.completion)(req)
    }
}

// ---------------------------------------------------------------- JSON Extraction

const MAX_EXTRACT_DEPTH: usize = 4;

/// Robustly extracts a structured JSON [`Value`] from raw model or CLI stdout text.
///
/// Handles:
/// - Direct JSON objects/arrays;
/// - Markdown code fences (```` ```json ... ``` ```` or ```` ``` ... ``` ````);
/// - Claude Code `--output-format json` result envelopes (`{"type":"result","result":"..."}`);
/// - Codex CLI `--json` JSONL event streams (`item.completed` / `agent_message`);
/// - Antigravity (`agy`) / generic CLI wrapper envelopes (`{"response":"..."}`);
/// - Surrounding explanatory prose around a balanced `{...}` or `[...]` JSON payload.
pub fn extract_json_value(raw: &str) -> Result<Value> {
    extract_json_inner(raw, 0)
}

fn extract_json_inner(raw: &str, depth: usize) -> Result<Value> {
    if depth > MAX_EXTRACT_DEPTH {
        return Err(Error::InvalidInput);
    }
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput);
    }

    // 1. Direct JSON parse (plus CLI envelope unwrapping).
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return unwrap_parsed_value(value, depth);
    }

    // 2. Markdown fenced code blocks (preferring ```json blocks first).
    let fenced = extract_fenced_blocks(trimmed);
    for block in fenced.iter().filter(|b| b.is_json_hint) {
        if let Ok(val) = extract_json_inner(&block.content, depth + 1) {
            return Ok(val);
        }
    }
    for block in fenced.iter().filter(|b| !b.is_json_hint) {
        if let Ok(val) = extract_json_inner(&block.content, depth + 1) {
            return Ok(val);
        }
    }

    // 3. JSONL event stream (e.g. Codex CLI `exec --json`).
    if let Some(val) = extract_from_jsonl(trimmed, depth) {
        return Ok(val);
    }

    // 4. Balanced `{...}` or `[...]` embedded inside surrounding prose.
    for candidate in scan_balanced_json_slices(trimmed) {
        if let Ok(value) = serde_json::from_str::<Value>(candidate) {
            if let Ok(unwrapped) = unwrap_parsed_value(value, depth) {
                return Ok(unwrapped);
            }
        }
    }

    Err(Error::InvalidInput)
}

fn unwrap_parsed_value(value: Value, depth: usize) -> Result<Value> {
    match value {
        Value::String(inner) => extract_json_inner(&inner, depth + 1),
        Value::Object(ref map) => {
            // Claude Code CLI `--output-format json` envelope.
            if map.get("type").and_then(Value::as_str) == Some("result") {
                if map.get("is_error").and_then(Value::as_bool) == Some(true) {
                    return Err(Error::InvalidInput);
                }
                if let Some(structured) = map.get("structured_output") {
                    if structured.is_object() || structured.is_array() {
                        return Ok(structured.clone());
                    }
                }
                if let Some(res) = map.get("result") {
                    return match res {
                        Value::String(s) => extract_json_inner(s, depth + 1),
                        Value::Object(_) | Value::Array(_) => Ok(res.clone()),
                        _ => Err(Error::InvalidInput),
                    };
                }
            }

            // Codex CLI single `item.completed` event.
            if map.get("type").and_then(Value::as_str) == Some("item.completed") {
                if let Some(text) = extract_codex_item_text(map) {
                    return extract_json_inner(&text, depth + 1);
                }
            }

            // Generic CLI wrapper envelopes (e.g. `agy --output-format json`: `{"response":"..."}`).
            let has_wrapper_meta = map.len() == 1
                || map.contains_key("stats")
                || map.contains_key("session_id")
                || map.contains_key("usage")
                || map.contains_key("model")
                || map.contains_key("modelUsage")
                || map.contains_key("status")
                || map.contains_key("type");
            if has_wrapper_meta {
                for key in ["response", "output", "text", "content"] {
                    if let Some(Value::String(s)) = map.get(key) {
                        if let Ok(inner) = extract_json_inner(s, depth + 1) {
                            if inner.is_object() || inner.is_array() {
                                return Ok(inner);
                            }
                        }
                    }
                }
            }

            Ok(value)
        }
        other => Ok(other),
    }
}

fn extract_codex_item_text(map: &serde_json::Map<String, Value>) -> Option<String> {
    let item = map.get("item")?.as_object()?;
    let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
    if item_type != "agent_message" && item_type != "message" && !item_type.is_empty() {
        return None;
    }
    if let Some(text) = item.get("text").and_then(Value::as_str) {
        if !text.trim().is_empty() {
            return Some(text.to_string());
        }
    }
    if let Some(content) = item.get("content") {
        if let Some(s) = content.as_str() {
            if !s.trim().is_empty() {
                return Some(s.to_string());
            }
        }
        if let Some(parts) = content.as_array() {
            let joined = parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            if !joined.trim().is_empty() {
                return Some(joined);
            }
        }
    }
    None
}

fn extract_from_jsonl(text: &str, depth: usize) -> Option<Value> {
    let parsed_lines: Vec<Value> = text
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('{') || l.starts_with('['))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    if parsed_lines.is_empty() {
        return None;
    }

    // Prefer the latest agent message / result event in the stream.
    for value in parsed_lines.iter().rev() {
        if let Some(map) = value.as_object() {
            let kind = map.get("type").and_then(Value::as_str).unwrap_or("");
            if kind == "item.completed" {
                if let Some(msg) = extract_codex_item_text(map) {
                    if let Ok(extracted) = extract_json_inner(&msg, depth + 1) {
                        return Some(extracted);
                    }
                }
            }
            if kind == "result" {
                if let Ok(extracted) = unwrap_parsed_value(value.clone(), depth) {
                    return Some(extracted);
                }
            }
            if kind == "message" && map.get("role").and_then(Value::as_str) == Some("assistant") {
                if let Some(content) = map
                    .get("content")
                    .or_else(|| map.get("text"))
                    .and_then(Value::as_str)
                {
                    if let Ok(extracted) = extract_json_inner(content, depth + 1) {
                        return Some(extracted);
                    }
                }
            }
        }
    }

    // Fall back to the last non-lifecycle JSON object/array line.
    for value in parsed_lines.into_iter().rev() {
        let is_lifecycle = value
            .as_object()
            .and_then(|m| m.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|t| {
                matches!(
                    t,
                    "thread.started"
                        | "turn.started"
                        | "turn.completed"
                        | "turn.failed"
                        | "item.started"
                        | "error"
                )
            });
        if !is_lifecycle {
            if let Ok(unwrapped) = unwrap_parsed_value(value, depth) {
                return Some(unwrapped);
            }
        }
    }
    None
}

struct FencedBlock {
    is_json_hint: bool,
    content: String,
}

fn extract_fenced_blocks(text: &str) -> Vec<FencedBlock> {
    let mut blocks = Vec::new();
    let mut in_block = false;
    let mut is_json_hint = false;
    let mut current = String::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if !in_block {
            if let Some(after) = trimmed.strip_prefix("```") {
                let lang = after.trim().to_ascii_lowercase();
                is_json_hint = lang == "json" || lang == "jsonc";
                in_block = true;
                current.clear();
            }
        } else if trimmed.starts_with("```") {
            if !current.trim().is_empty() {
                blocks.push(FencedBlock {
                    is_json_hint,
                    content: current.clone(),
                });
            }
            in_block = false;
            current.clear();
        } else {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
        }
    }
    blocks
}

fn scan_balanced_json_slices(text: &str) -> Vec<&str> {
    let mut slices = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let start_ch = bytes[i];
        if start_ch != b'{' && start_ch != b'[' {
            i += 1;
            continue;
        }
        if let Some(end) = find_matching_delimiter(text, i) {
            slices.push(&text[i..=end]);
            i = end + 1;
        } else {
            i += 1;
        }
    }
    slices
}

fn find_matching_delimiter(text: &str, start: usize) -> Option<usize> {
    let mut stack = Vec::new();
    let mut in_string = false;
    let mut escaped = false;

    for (rel_idx, ch) in text[start..].char_indices() {
        let idx = start + rel_idx;
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                if stack.pop() != Some(ch) {
                    return None;
                }
                if stack.is_empty() {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn provider_kind_and_probe_report_roundtrip_json() {
        let kind = AiProviderKind::AgyCli;
        let encoded = serde_json::to_string(&kind).unwrap();
        let decoded: AiProviderKind = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, kind);

        let report = ProbeReport {
            ok: true,
            latency_ms: 120,
            resolved_path_or_url: "agy".into(),
            detected_model: Some("default".into()),
            auth_summary: "local".into(),
            diagnostic: None,
        };
        let json = serde_json::to_string(&report).unwrap();
        let back: ProbeReport = serde_json::from_str(&json).unwrap();
        assert_eq!(back, report);
    }

    #[test]
    fn extract_json_handles_plain_fenced_prose_and_cli_envelopes() {
        // Direct JSON.
        assert_eq!(
            extract_json_value(r#"{"ok":true,"items":[1,2]}"#).unwrap(),
            json!({"ok": true, "items": [1, 2]})
        );

        // Markdown fence with surrounding prose.
        let fenced = "Here is the signal:\n```json\n{\"heat\": 92, \"note\": \"race condition\"}\n```\nDone.";
        assert_eq!(
            extract_json_value(fenced).unwrap(),
            json!({"heat": 92, "note": "race condition"})
        );

        // Claude Code CLI `--output-format json` wrapper containing a fenced block.
        let claude_env = r#"{"type":"result","subtype":"success","is_error":false,"result":"```json\n{\"ok\":true,\"cards\":[\"A\"]}\n```"}"#;
        assert_eq!(
            extract_json_value(claude_env).unwrap(),
            json!({"ok": true, "cards": ["A"]})
        );

        // Claude error envelope is rejected.
        let claude_err = r#"{"type":"result","is_error":true,"result":"Authentication failed"}"#;
        assert!(extract_json_value(claude_err).is_err());

        // Codex CLI JSONL stream.
        let codex_jsonl = concat!(
            "{\"type\":\"thread.started\",\"thread_id\":\"t1\"}\n",
            "{\"type\":\"item.completed\",\"item\":{\"id\":\"i1\",\"type\":\"agent_message\",\"text\":\"{\\\"ok\\\":true,\\\"rank\\\":[3,1]}\"}}\n",
            "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":5}}\n"
        );
        assert_eq!(
            extract_json_value(codex_jsonl).unwrap(),
            json!({"ok": true, "rank": [3, 1]})
        );

        // Antigravity (`agy`) wrapper with `response` string.
        let agy_env = r#"{"response":"{\"ok\":true}","stats":{"latencyMs":42}}"#;
        assert_eq!(extract_json_value(agy_env).unwrap(), json!({"ok": true}));

        // Prose with braces inside string literal.
        let prose = r#"Result: {"label": "use {x} and } safely", "ok": true} end."#;
        assert_eq!(
            extract_json_value(prose).unwrap(),
            json!({"label": "use {x} and } safely", "ok": true})
        );

        assert!(extract_json_value("   ").is_err());
        assert!(extract_json_value("no json here at all").is_err());
    }

    #[test]
    fn ai_service_blocks_completion_when_disabled_but_allows_probe() {
        let mock = Arc::new(MockAiProvider::new(
            Ok(ProbeReport {
                ok: true,
                latency_ms: 42,
                resolved_path_or_url: "mock://ai".into(),
                detected_model: Some("mock-v1".into()),
                auth_summary: "mock".into(),
                diagnostic: None,
            }),
            Ok(json!({"ok": true})),
        ));

        let mut cfg = AiConfig::default();
        assert!(!cfg.enabled);
        let mut service = AiService::with_provider(cfg.clone(), mock.clone());
        let cancel = Cancellation::default();
        let req = StructuredRequest {
            system_prompt: "sys".into(),
            user_prompt: "usr".into(),
            max_tokens: 32,
            timeout_ms: 1_000,
        };

        // Disabled service refuses completion without invoking underlying provider.
        assert_eq!(
            service.complete_json(&req, &cancel),
            Err(Error::Unsupported)
        );
        assert_eq!(mock.complete_calls(), 0);

        // Connectivity test still works before user turns AI on.
        let report = service.probe(&cancel).unwrap();
        assert!(report.ok);
        assert_eq!(mock.probe_calls(), 1);

        // Once enabled, completion succeeds.
        cfg.enabled = true;
        service.set_config(cfg);
        let out = service.complete_json(&req, &cancel).unwrap();
        assert_eq!(out, json!({"ok": true}));
        assert_eq!(mock.complete_calls(), 1);
    }
}
