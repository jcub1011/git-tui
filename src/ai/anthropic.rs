//! Backend for the Anthropic API through the official SDK.
//!
//! The SDK is async; each call builds a small current-thread runtime and blocks on it, which is
//! fine because calls already run on a worker thread.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anthropic::Client;
use anthropic::types::beta::messages::{
    BetaContentBlock, BetaEffortLevel, BetaFallbacksParam, BetaMessage, BetaMessageParam, BetaOutputConfig,
    BetaStopReason, MessageCreateParams,
};
use anyhow::{Context, Result, anyhow, bail};

use super::{Backend, Completion};
use crate::config::AnthropicConfig;

/// Used when the config leaves the model empty. An alias, resolved to the newest match at call time.
pub const DEFAULT_MODEL: &str = super::DEFAULT_ALIAS;

pub struct Anthropic {
    cfg: AnthropicConfig,
    timeout: Duration,
    /// Set by tests to talk to the SDK's mock transport.
    client: Option<Client>,
}

impl Anthropic {
    pub fn new(cfg: &AnthropicConfig, timeout: Duration) -> Self {
        Self { cfg: cfg.clone(), timeout, client: None }
    }

    fn client(&self) -> Result<Client> {
        if let Some(c) = &self.client {
            return Ok(c.clone());
        }
        let builder = match super::resolve_key(&self.cfg.api_key_env, &self.cfg.api_key_cmd)? {
            Some(key) => Client::builder().api_key(key),
            // ANTHROPIC_API_KEY, ANTHROPIC_AUTH_TOKEN, or an `ant auth login` profile.
            None => anthropic::ClientBuilder::from_env(),
        };
        builder.timeout(self.timeout).build().context("configuring the Anthropic client")
    }

    /// The configured model name, which may be an alias such as `opus`.
    fn model_name(&self) -> &str {
        if self.cfg.model.trim().is_empty() { DEFAULT_MODEL } else { self.cfg.model.trim() }
    }

    fn params(&self, req: &Completion, model: &str) -> MessageCreateParams {
        MessageCreateParams::new(
            model.to_string(),
            [BetaMessageParam::user(req.user.clone())],
            i64::from(req.max_tokens),
        )
        .system(req.system.clone())
        // Short, well-specified output: low effort keeps it quick and cheap.
        .output_config(BetaOutputConfig::new().effort(BetaEffortLevel::Low))
        // If a safety classifier declines, retry server-side on the model's default fallback.
        .add_beta("server-side-fallback-2026-07-01")
        .fallbacks(BetaFallbacksParam::Default)
    }
}

impl Backend for Anthropic {
    fn complete(&self, req: &Completion) -> Result<String> {
        let client = self.client()?;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let message = rt.block_on(async {
            let model = resolve_model(&client, self.model_name()).await?;
            let params = self.params(req, &model);
            client.beta().messages().create(params).await.map_err(|e| anyhow!("Anthropic API: {e}"))
        })?;
        answer_text(&message)
    }
}

async fn model_ids(client: &Client) -> Result<Vec<String>> {
    let mut pager = client.models().list(anthropic::types::models::ModelListParams::default()).auto_pager();
    let mut ids = Vec::new();
    while let Some(m) = pager.try_next().await.map_err(|e| anyhow!("Anthropic API: {e}"))? {
        ids.push(m.id);
    }
    Ok(ids)
}

/// Alias resolutions made so far in this process (`opus` -> newest Opus ID).
fn resolved() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Turn a generic alias (`fable`, `opus`, `sonnet`, `haiku`) into the newest matching model ID;
/// any other name is returned unchanged.
async fn resolve_model(client: &Client, name: &str) -> Result<String> {
    let alias = name.to_ascii_lowercase();
    if !super::ALIASES.contains(&alias.as_str()) {
        return Ok(name.to_string());
    }
    if let Some(id) = resolved().lock().unwrap().get(&alias) {
        return Ok(id.clone());
    }
    let ids = model_ids(client).await?;
    let id = newest_for_alias(&ids, &alias).ok_or_else(|| anyhow!("no Claude model matches `{name}`"))?;
    resolved().lock().unwrap().insert(alias, id.clone());
    Ok(id)
}

/// The first (newest, in API order) ID of the alias's family: `opus` matches `claude-opus-5-5`.
pub fn newest_for_alias(ids: &[String], alias: &str) -> Option<String> {
    let family = format!("claude-{alias}");
    ids.iter().find(|id| *id == &family || id.starts_with(&format!("{family}-"))).cloned()
}

/// The reply's text, or an error explaining why there is none to use.
pub fn answer_text(message: &BetaMessage) -> Result<String> {
    match message.stop_reason {
        Some(BetaStopReason::Refusal) => match &message.stop_details {
            Some(d) => bail!("the model declined this request ({d:?})"),
            None => bail!("the model declined this request"),
        },
        Some(BetaStopReason::MaxTokens) => bail!("the answer was cut off at the output token limit"),
        Some(BetaStopReason::ModelContextWindowExceeded) => bail!("the staged changes are too large for the model"),
        _ => {}
    }
    // After a server-side fallback, blocks before the `fallback` block came from the model that declined.
    let start = message.content.iter().rposition(|b| b.kind() == "fallback").map_or(0, |i| i + 1);
    let text: String = message.content[start..]
        .iter()
        .filter_map(|b| match b {
            BetaContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    if text.trim().is_empty() {
        bail!("the model returned an empty answer");
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use anthropic::transport::mock::MockHttpClient;

    use super::*;

    fn backend(api: &MockHttpClient) -> Anthropic {
        let mut b = Anthropic::new(&AnthropicConfig::default(), Duration::from_secs(5));
        b.client = Some(api.client());
        b
    }

    fn req() -> Completion {
        Completion { system: "sys".into(), user: "diff".into(), max_tokens: 1000 }
    }

    #[test]
    fn returns_reply_text() {
        let api = MockHttpClient::new();
        api.push_message(BetaMessage::mock("Add the widget"));
        let mut b = backend(&api);
        b.cfg.model = "claude-opus-5-5".into();
        assert_eq!(b.complete(&req()).unwrap(), "Add the widget");
    }

    #[test]
    fn refusal_and_truncation_are_errors() {
        let mut m = BetaMessage::mock("partial");
        m.stop_reason = Some(BetaStopReason::MaxTokens);
        assert!(answer_text(&m).unwrap_err().to_string().contains("cut off"));
        let mut m = BetaMessage::mock("");
        m.stop_reason = Some(BetaStopReason::Refusal);
        assert!(answer_text(&m).unwrap_err().to_string().contains("declined"));
    }

    #[test]
    fn api_error_is_reported() {
        let api = MockHttpClient::new();
        api.push_api_error(401, anthropic::ErrorType::Authentication, "invalid x-api-key");
        assert!(backend(&api).complete(&req()).unwrap_err().to_string().contains("Anthropic API"));
    }

    fn models_page(ids: &[&str]) -> serde_json::Value {
        let data: Vec<_> = ids
            .iter()
            .map(|id| {
                serde_json::json!({
                    "id": id, "type": "model", "display_name": id, "created_at": "2026-01-01T00:00:00Z"
                })
            })
            .collect();
        serde_json::json!({ "data": data, "has_more": false, "first_id": ids[0], "last_id": ids[ids.len() - 1] })
    }

    #[test]
    fn alias_resolves_to_newest_family_member() {
        let ids: Vec<String> =
            ["claude-sonnet-5-5", "claude-opus-5-5", "claude-opus-5", "claude-haiku-5-5"].map(String::from).to_vec();
        assert_eq!(newest_for_alias(&ids, "opus").as_deref(), Some("claude-opus-5-5"));
        assert_eq!(newest_for_alias(&ids, "fable"), None);
    }

    #[test]
    fn generation_with_alias_lists_models_then_sends_the_id() {
        // Use an alias no other test resolves, since resolutions are cached per process.
        let api = MockHttpClient::new();
        api.push_json(200, models_page(&["claude-haiku-5-5", "claude-haiku-4-5"]));
        api.push_message(BetaMessage::mock("Tidy up"));
        let mut b = backend(&api);
        b.cfg.model = "haiku".into();
        assert_eq!(b.complete(&req()).unwrap(), "Tidy up");
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        // Cached now: resolving again needs no request.
        assert_eq!(rt.block_on(resolve_model(&api.client(), "haiku")).unwrap(), "claude-haiku-5-5");
        // Full IDs pass through untouched.
        assert_eq!(rt.block_on(resolve_model(&api.client(), "claude-x-1")).unwrap(), "claude-x-1");
    }

    #[test]
    fn request_uses_configured_model_and_low_effort() {
        let b = Anthropic::new(&AnthropicConfig::default(), Duration::ZERO);
        assert_eq!(b.model_name(), "haiku");
        let json = serde_json::to_value(b.params(&req(), "claude-sonnet-5-5")).unwrap();
        assert_eq!(json["model"], "claude-sonnet-5-5");
        assert_eq!(json["output_config"]["effort"], "low");
        assert_eq!(json["fallbacks"], "default");
        assert_eq!(json["system"], "sys");
    }
}
