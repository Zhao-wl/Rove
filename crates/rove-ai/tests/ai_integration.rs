//! End-to-end integration tests for `rove-ai` public entrypoints:
//! configuration persistence, Windows DPAPI secrets, local CLI execution,
//! native WinHTTP Direct API requests, and `AiService` orchestration.

use rove_ai::{
    extract_json_value, redact, AiConfig, AiProfile, AiProvider, AiProviderKind, AiService,
    KeySource, MockAiProvider, ProbeReport, SecretStore, StructuredRequest,
};
use rove_base::{Cancellation, Error};
use serde_json::json;
use std::sync::Arc;

#[test]
fn ai_service_config_and_mock_provider_entrypoint() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("Rove").join("ai-config.json");

    let mut cfg = AiConfig::default();
    assert!(!cfg.enabled);
    assert_eq!(cfg.profiles.len(), 4);
    cfg.active_profile = "api-default".into();
    cfg.save_to(&cfg_path).unwrap();

    let loaded = AiConfig::load_from(&cfg_path).unwrap();
    assert_eq!(loaded, cfg);

    let mock = Arc::new(MockAiProvider::with_handler(
        Ok(ProbeReport {
            ok: true,
            latency_ms: 15,
            resolved_path_or_url: "https://example.invalid/v1/chat/completions".into(),
            detected_model: Some("test-model".into()),
            auth_summary: "dpapi".into(),
            diagnostic: None,
        }),
        |req| {
            assert!(!req.user_prompt.is_empty());
            extract_json_value("```json\n{\"heat_adjustments\":[{\"line\":10,\"score\":90}]}\n```")
        },
    ));

    let mut service = AiService::with_provider(loaded, mock.clone());
    let cancel = Cancellation::default();
    let req = StructuredRequest {
        system_prompt: "Return structured review signal JSON.".into(),
        user_prompt: "Score diff".into(),
        max_tokens: 128,
        timeout_ms: 5_000,
    };

    // Opt-in guard: disabled service never invokes provider for completions,
    // while explicit connectivity probe works.
    assert_eq!(
        service.complete_json(&req, &cancel),
        Err(Error::Unsupported)
    );
    assert_eq!(mock.complete_calls(), 0);

    let probe = service.probe_profile_id("api-default", &cancel).unwrap();
    assert!(probe.ok);
    assert_eq!(probe.detected_model.as_deref(), Some("test-model"));
    assert_eq!(mock.probe_calls(), 1);

    // Enable and verify structured JSON completion.
    service.config_mut().enabled = true;
    let out = service.complete_json(&req, &cancel).unwrap();
    assert_eq!(out["heat_adjustments"][0]["score"], json!(90));
    assert_eq!(mock.complete_calls(), 1);
}

#[cfg(windows)]
#[test]
fn ai_service_end_to_end_dpapi_and_real_winhttp_probe_and_completion() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    // Serve two requests: 1) probe (max_tokens: 8), 2) structured completion.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for idx in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            seen.push(String::from_utf8_lossy(&buf[..n]).into_owned());
            let body = if idx == 0 {
                r#"{"model":"gpt-local","choices":[{"message":{"content":"{\"ok\":true}"}}]}"#
            } else {
                r#"{"model":"gpt-local","choices":[{"message":{"content":"```json\n{\"selected\":[\"Core.cs\"]}\n```"}}]}"#
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
        seen
    });

    let dir = tempfile::tempdir().unwrap();
    let secrets = SecretStore::new(dir.path().join("ai-secrets.bin"));
    let api_key = "sk-integration-secret-token";
    let key_source = secrets.store_user_input("api-local", api_key).unwrap();
    assert_eq!(key_source, KeySource::Dpapi);

    let mut cfg = AiConfig {
        enabled: true,
        active_profile: "api-local".into(),
        ..AiConfig::default()
    };
    cfg.upsert_profile(AiProfile {
        id: "api-local".into(),
        kind: AiProviderKind::OpenAiCompatibleApi,
        display_name: "Local OpenAI".into(),
        cli_path: None,
        model: Some("gpt-local".into()),
        base_url: Some(format!("http://127.0.0.1:{port}/v1")),
        key_source,
    });

    let service = AiService::new(cfg, secrets);
    let cancel = Cancellation::default();

    let report = service.probe(&cancel).unwrap();
    assert!(report.ok, "probe failed: {report:?}");
    assert_eq!(report.detected_model.as_deref(), Some("gpt-local"));
    assert_eq!(report.auth_summary, "dpapi");

    let req = StructuredRequest {
        system_prompt: "Output JSON".into(),
        user_prompt: "Pick main cards".into(),
        max_tokens: 64,
        timeout_ms: 5_000,
    };
    let val = service.complete_json(&req, &cancel).unwrap();
    assert_eq!(val["selected"], json!(["Core.cs"]));

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains(&format!("Bearer {api_key}")));
    assert!(!redact(&requests[0], api_key).contains(api_key));
}
