use serde_json::{json, Value};

use crate::providers::types::{AgentModelOption, AgentProviderConfig};

/// Wire protocol abstraction for direct HTTP LLM endpoints (`openai`/`custom`, `anthropic`, `gemini`).
pub(super) trait HttpProtocol: Send + Sync {
    fn models_request(
        &self,
        client: &reqwest::Client,
        cfg: &AgentProviderConfig,
    ) -> reqwest::RequestBuilder;

    fn parse_models(
        &self,
        val: &Value,
        default_model: &str,
        provider_id: &str,
    ) -> Vec<AgentModelOption>;

    fn completion_request(
        &self,
        client: &reqwest::Client,
        cfg: &AgentProviderConfig,
        system_prompt: &str,
        user_prompt: &str,
    ) -> reqwest::RequestBuilder;

    fn extract_completion_text(&self, val: &Value) -> String;
}

pub(super) fn resolve_protocol(provider_id: &str) -> Result<&'static dyn HttpProtocol, String> {
    match provider_id {
        "anthropic" => Ok(&ANTHROPIC_PROTOCOL),
        "gemini" => Ok(&GEMINI_PROTOCOL),
        "grok" => Ok(&GROK_PROTOCOL),
        "openai" | "custom" => Ok(&OPENAI_PROTOCOL),
        other => Err(format!("Unsupported HTTP LLM provider: {other}")),
    }
}

pub(super) fn effort_levels_for_http_model(provider_id: &str, model_id: &str) -> Vec<String> {
    if provider_id == "openai"
        && (model_id.starts_with("o1")
            || model_id.starts_with("o3")
            || model_id.starts_with("o4")
            || model_id.starts_with("gpt-5"))
    {
        vec!["low".to_string(), "medium".to_string(), "high".to_string()]
    } else {
        Vec::new()
    }
}

fn parse_data_array_models(
    val: &Value,
    default_model: &str,
    provider_id: &str,
) -> Vec<AgentModelOption> {
    let Some(arr) = val.get("data").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(id) = item.get("id").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        let label = item
            .get("display_name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id)
            .to_string();
        out.push(AgentModelOption {
            is_default: id == default_model,
            id: id.to_string(),
            label,
            description: None,
            effort_levels: effort_levels_for_http_model(provider_id, id),
            quota: None,
        });
    }
    out
}

fn normalized_base_url(raw: &str, default_base: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        default_base.to_string()
    } else {
        trimmed.to_string()
    }
}

fn catalog_base_url(provider_id: &str) -> &'static str {
    crate::catalog::http_provider(provider_id)
        .and_then(|p| p.default_base_url.as_deref())
        .expect("HTTP provider default base URL missing from catalog.json")
}

struct OpenAiProtocol {
    provider_id: &'static str,
}
struct AnthropicProtocol;
struct GeminiProtocol;

static OPENAI_PROTOCOL: OpenAiProtocol = OpenAiProtocol {
    provider_id: "openai",
};
static GROK_PROTOCOL: OpenAiProtocol = OpenAiProtocol {
    provider_id: "grok",
};
static ANTHROPIC_PROTOCOL: AnthropicProtocol = AnthropicProtocol;
static GEMINI_PROTOCOL: GeminiProtocol = GeminiProtocol;

impl HttpProtocol for OpenAiProtocol {
    fn models_request(
        &self,
        client: &reqwest::Client,
        cfg: &AgentProviderConfig,
    ) -> reqwest::RequestBuilder {
        let base = normalized_base_url(&cfg.base_url, catalog_base_url(self.provider_id));
        let mut req = client.get(format!("{base}/models"));
        if !cfg.api_key.trim().is_empty() {
            req = req.bearer_auth(&cfg.api_key);
        }
        req
    }

    fn parse_models(
        &self,
        val: &Value,
        default_model: &str,
        provider_id: &str,
    ) -> Vec<AgentModelOption> {
        parse_data_array_models(val, default_model, provider_id)
    }

    fn completion_request(
        &self,
        client: &reqwest::Client,
        cfg: &AgentProviderConfig,
        system_prompt: &str,
        user_prompt: &str,
    ) -> reqwest::RequestBuilder {
        let base = normalized_base_url(&cfg.base_url, catalog_base_url(self.provider_id));
        let mut payload = json!({
            "model": cfg.model,
            "response_format": { "type": "json_object" },
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ]
        });
        let effort = cfg.effort.trim();
        if cfg.provider == "openai" && !effort.is_empty() && effort != "default" {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("reasoning_effort".to_string(), json!(effort));
            }
        }
        let mut req = client.post(format!("{base}/chat/completions")).json(&payload);
        if !cfg.api_key.trim().is_empty() {
            req = req.bearer_auth(&cfg.api_key);
        }
        req
    }

    fn extract_completion_text(&self, val: &Value) -> String {
        val.pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    }
}

impl AnthropicProtocol {
    fn base_url(raw: &str) -> String {
        let stripped = raw.trim().trim_end_matches('/').trim_end_matches("/v1");
        normalized_base_url(stripped, catalog_base_url("anthropic"))
    }
}

impl HttpProtocol for AnthropicProtocol {
    fn models_request(
        &self,
        client: &reqwest::Client,
        cfg: &AgentProviderConfig,
    ) -> reqwest::RequestBuilder {
        let base = Self::base_url(&cfg.base_url);
        client
            .get(format!("{base}/v1/models"))
            .header("x-api-key", &cfg.api_key)
            .header("anthropic-version", "2023-06-01")
    }

    fn parse_models(
        &self,
        val: &Value,
        default_model: &str,
        provider_id: &str,
    ) -> Vec<AgentModelOption> {
        parse_data_array_models(val, default_model, provider_id)
    }

    fn completion_request(
        &self,
        client: &reqwest::Client,
        cfg: &AgentProviderConfig,
        system_prompt: &str,
        user_prompt: &str,
    ) -> reqwest::RequestBuilder {
        let base = Self::base_url(&cfg.base_url);
        client
            .post(format!("{base}/v1/messages"))
            .header("x-api-key", &cfg.api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({
                "model": cfg.model,
                "max_tokens": 700,
                "system": system_prompt,
                "messages": [{ "role": "user", "content": user_prompt }]
            }))
    }

    fn extract_completion_text(&self, val: &Value) -> String {
        val.pointer("/content/0/text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    }
}

impl HttpProtocol for GeminiProtocol {
    fn models_request(
        &self,
        client: &reqwest::Client,
        cfg: &AgentProviderConfig,
    ) -> reqwest::RequestBuilder {
        let base = normalized_base_url(&cfg.base_url, catalog_base_url("gemini"));
        client.get(format!("{base}/models?key={}", cfg.api_key))
    }

    fn parse_models(
        &self,
        val: &Value,
        default_model: &str,
        _provider_id: &str,
    ) -> Vec<AgentModelOption> {
        let Some(arr) = val.get("models").and_then(|v| v.as_array()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in arr {
            let Some(raw_name) = item.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let id = raw_name.strip_prefix("models/").unwrap_or(raw_name).trim();
            if id.is_empty() {
                continue;
            }
            let supports_generate = item
                .get("supportedGenerationMethods")
                .and_then(|v| v.as_array())
                .map(|methods| methods.iter().any(|m| m.as_str() == Some("generateContent")))
                .unwrap_or(true);
            if !supports_generate {
                continue;
            }
            let label = item
                .get("displayName")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(id)
                .to_string();
            out.push(AgentModelOption {
                is_default: id == default_model,
                id: id.to_string(),
                label,
                description: item
                    .get("description")
                    .and_then(|v| v.as_str())
                    .map(|s| s.chars().take(80).collect()),
                effort_levels: Vec::new(),
                quota: None,
            });
        }
        out
    }

    fn completion_request(
        &self,
        client: &reqwest::Client,
        cfg: &AgentProviderConfig,
        system_prompt: &str,
        user_prompt: &str,
    ) -> reqwest::RequestBuilder {
        let base = normalized_base_url(&cfg.base_url, catalog_base_url("gemini"));
        client
            .post(format!("{base}/models/{}:generateContent?key={}", cfg.model, cfg.api_key))
            .json(&json!({
                "contents": [{ "parts": [{ "text": format!("{system_prompt}\n\n{user_prompt}") }] }],
                "generationConfig": { "responseMimeType": "application/json" }
            }))
    }

    fn extract_completion_text(&self, val: &Value) -> String {
        val.pointer("/candidates/0/content/parts/0/text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_protocol_urls_and_rejects_unknown_http_provider() {
        let client = reqwest::Client::new();

        let ant = AnthropicProtocol;
        let ant_cfg = AgentProviderConfig {
            provider: "anthropic".into(),
            base_url: "https://api.anthropic.com/v1/".into(),
            model: "claude-3-5-sonnet-latest".into(),
            api_key: "sk-ant".into(),
            ..Default::default()
        };
        let req = ant.completion_request(&client, &ant_cfg, "sys", "usr").build().unwrap();
        assert_eq!(req.url().as_str(), "https://api.anthropic.com/v1/messages");

        let ant_default_cfg = AgentProviderConfig {
            provider: "anthropic".into(),
            base_url: String::new(),
            model: "claude-3-5-sonnet-latest".into(),
            api_key: "sk-ant".into(),
            ..Default::default()
        };
        let req_default = ant
            .completion_request(&client, &ant_default_cfg, "sys", "usr")
            .build()
            .unwrap();
        assert_eq!(
            req_default.url().as_str(),
            "https://api.anthropic.com/v1/messages"
        );

        let gem_cfg = AgentProviderConfig {
            provider: "gemini".into(),
            base_url: String::new(),
            model: "gemini-2.0-flash".into(),
            api_key: "gem-key".into(),
            ..Default::default()
        };
        let gem_req = resolve_protocol("gemini")
            .unwrap()
            .completion_request(&client, &gem_cfg, "sys", "usr")
            .build()
            .unwrap();
        assert_eq!(
            gem_req.url().as_str(),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.0-flash:generateContent?key=gem-key"
        );

        let grok_cfg = AgentProviderConfig {
            provider: "grok".into(),
            base_url: String::new(),
            model: "grok-3".into(),
            api_key: "xai-key".into(),
            ..Default::default()
        };
        let grok_proto = resolve_protocol("grok").unwrap();
        let grok_models_req = grok_proto.models_request(&client, &grok_cfg).build().unwrap();
        assert_eq!(grok_models_req.url().as_str(), "https://api.x.ai/v1/models");
        let grok_chat_req = grok_proto
            .completion_request(&client, &grok_cfg, "sys", "usr")
            .build()
            .unwrap();
        assert_eq!(
            grok_chat_req.url().as_str(),
            "https://api.x.ai/v1/chat/completions"
        );

        assert!(resolve_protocol("unknown-http").is_err());
    }
}
