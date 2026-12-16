//! Local AI provider abstraction for Rove Review Workbench (GPUI-free core crate).
//!
//! Network access is strictly opt-in and isolated to this crate via Windows native WinHTTP
//! or local user-installed CLI tools (`claude`, `codex`, `agy`).

use rove_base::{Cancellation, Result};
use serde::{Deserialize, Serialize};

/// Supported local AI engine kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AiProviderKind {
    ClaudeCodeCli,
    CodexCli,
    AgyCli,
    OpenAiCompatibleApi,
    AnthropicApi,
    GeminiApi,
}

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
    fn complete_json(
        &self,
        req: &StructuredRequest,
        cancel: &Cancellation,
    ) -> Result<serde_json::Value>;
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
