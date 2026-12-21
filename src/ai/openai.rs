//! Backend for any server that speaks the OpenAI Chat Completions API: OpenAI itself, Ollama,
//! LM Studio, OpenRouter, vLLM, and similar.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use super::{Backend, Completion};
use crate::config::OpenAiConfig;

pub struct OpenAi {
    cfg: OpenAiConfig,
    timeout: Duration,
}

impl OpenAi {
    pub fn new(cfg: &OpenAiConfig, timeout: Duration) -> Self {
        Self { cfg: cfg.clone(), timeout }
    }

    fn agent(&self) -> ureq::Agent {
        let tls = ureq::tls::TlsConfig::builder()
            // The OS TLS stack and certificate store, so corporate roots work as they do for git.
            .provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(self.timeout))
            .http_status_as_error(false)
            .build()
            .into()
    }
}

/// `{base}/chat/completions`, tolerating a trailing slash or a full endpoint URL.
pub fn endpoint(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/chat/completions") { base.to_string() } else { format!("{base}/chat/completions") }
}

pub fn request_body(model: &str, req: &Completion) -> Value {
    // No token limit: servers disagree on its name (`max_tokens` vs `max_completion_tokens`),
    // and the answer is short anyway.
    json!({
        "model": model,
        "messages": [
            { "role": "system", "content": req.system },
            { "role": "user", "content": req.user },
        ],
    })
}

/// The answer from a Chat Completions response body (or the server's error message).
pub fn parse_response(status: u16, body: &str) -> Result<String> {
    let v: Value = serde_json::from_str(body).map_err(|_| {
        let snippet: String = body.trim().chars().take(200).collect();
        anyhow!("HTTP {status}: {snippet}")
    })?;
    if let Some(err) = v.get("error") {
        let msg = err.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| err.to_string());
        bail!("HTTP {status}: {msg}");
    }
    if !(200..300).contains(&status) {
        bail!("unexpected HTTP {status}");
    }
    let choice = v.pointer("/choices/0").ok_or_else(|| anyhow!("the response has no choices"))?;
    if choice.get("finish_reason").and_then(Value::as_str) == Some("length") {
        bail!("the answer was cut off at the output token limit");
    }
    let text = choice.pointer("/message/content").and_then(Value::as_str).unwrap_or_default();
    if text.trim().is_empty() {
        bail!("the model returned an empty answer");
    }
    Ok(text.to_string())
}

/// Model IDs from a `GET {base}/models` response body, sorted.
pub fn parse_models(status: u16, body: &str) -> Result<Vec<String>> {
    let v: Value = serde_json::from_str(body).map_err(|_| {
        let snippet: String = body.trim().chars().take(200).collect();
        anyhow!("HTTP {status}: {snippet}")
    })?;
    if let Some(err) = v.get("error") {
        let msg = err.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| err.to_string());
        bail!("HTTP {status}: {msg}");
    }
    if !(200..300).contains(&status) {
        bail!("unexpected HTTP {status}");
    }
    let mut ids: Vec<String> = v
        .get("data")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).map(str::to_string).collect())
        .unwrap_or_default();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

impl OpenAi {
    /// The models the server offers.
    pub fn list_models(&self) -> Result<Vec<String>> {
        let base = self.cfg.base_url.trim().trim_end_matches('/');
        if base.is_empty() {
            bail!("enter the base URL first");
        }
        let base = base.strip_suffix("/chat/completions").unwrap_or(base);
        let url = format!("{base}/models");
        let key = super::resolve_key(&self.cfg.api_key_env, &self.cfg.api_key_cmd)?;
        let mut call = self.agent().get(&url).header("Accept", "application/json");
        if let Some(k) = &key {
            call = call.header("Authorization", &format!("Bearer {k}"));
        }
        let mut resp = call.call().map_err(|e| anyhow!("request to {url} failed: {e}"))?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string().map_err(|e| anyhow!("reading response: {e}"))?;
        parse_models(status, &body)
    }
}

impl Backend for OpenAi {
    fn complete(&self, req: &Completion) -> Result<String> {
        let model = self.cfg.model.trim();
        if model.is_empty() {
            bail!("set a model for the OpenAI-compatible provider (AI Settings, or [ai.openai] model)");
        }
        let key = super::resolve_key(&self.cfg.api_key_env, &self.cfg.api_key_cmd)?;
        let url = endpoint(&self.cfg.base_url);
        let mut call = self.agent().post(&url).header("Accept", "application/json");
        if let Some(k) = &key {
            call = call.header("Authorization", &format!("Bearer {k}"));
        }
        let mut resp = call.send_json(request_body(model, req)).map_err(|e| anyhow!("request to {url} failed: {e}"))?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string().map_err(|e| anyhow!("reading response: {e}"))?;
        parse_response(status, &body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_joins_paths() {
        assert_eq!(endpoint("http://localhost:11434/v1/"), "http://localhost:11434/v1/chat/completions");
        assert_eq!(endpoint("https://x/v1/chat/completions"), "https://x/v1/chat/completions");
    }

    #[test]
    fn parses_choice() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"Add tests"},"finish_reason":"stop"}]}"#;
        assert_eq!(parse_response(200, body).unwrap(), "Add tests");
    }

    #[test]
    fn reports_server_error() {
        let body = r#"{"error":{"message":"Incorrect API key provided","type":"invalid_request_error"}}"#;
        assert_eq!(parse_response(401, body).unwrap_err().to_string(), "HTTP 401: Incorrect API key provided");
        assert!(parse_response(502, "<html>bad gateway</html>").unwrap_err().to_string().starts_with("HTTP 502"));
    }

    #[test]
    fn parses_model_list() {
        let body =
            r#"{"object":"list","data":[{"id":"qwen3:8b","object":"model"},{"id":"llama3.2","object":"model"}]}"#;
        assert_eq!(parse_models(200, body).unwrap(), ["llama3.2", "qwen3:8b"]);
        assert!(parse_models(401, r#"{"error":{"message":"bad key"}}"#).unwrap_err().to_string().contains("bad key"));
    }

    #[test]
    fn truncated_answer_is_error() {
        let body = r#"{"choices":[{"message":{"content":"Add"},"finish_reason":"length"}]}"#;
        assert!(parse_response(200, body).is_err());
    }

    #[test]
    fn body_has_system_and_user() {
        let req = Completion { system: "s".into(), user: "u".into(), max_tokens: 5 };
        let b = request_body("m", &req);
        assert_eq!(b["messages"][0]["role"], "system");
        assert_eq!(b["messages"][1]["content"], "u");
    }
}
