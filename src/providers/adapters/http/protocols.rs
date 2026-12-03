use serde_json::{json, Value};

use crate::providers::types::{
    AgentError, AgentLlmMessage, AgentLlmRole, AgentModelOption, AgentProviderConfig, AgentToolCall,
    AgentToolDefinition,
};

pub(super) struct PartialToolCall {
    pub id: String,
    pub name: String,
    pub raw_arguments: String,
}

#[derive(Default)]
pub(super) struct SseLlmState {
    pub text: String,
    pub tool_calls: Vec<PartialToolCall>,
    pub usage_payload: Value,
}

impl SseLlmState {
    pub(super) fn into_turn(self) -> Result<(String, Vec<AgentToolCall>, Value), AgentError> {
        let mut calls = Vec::with_capacity(self.tool_calls.len());
        for (idx, tc) in self.tool_calls.into_iter().enumerate() {
            if tc.name.trim().is_empty() {
                continue;
            }
            let raw = tc.raw_arguments.trim();
            let arguments = if raw.is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(raw).map_err(|e| {
                    AgentError::upstream(
                        "custom",
                        format!("Invalid JSON arguments for tool '{}': {e}", tc.name),
                    )
                })?
            };
            calls.push(AgentToolCall {
                id: if tc.id.trim().is_empty() {
                    format!("call_{}", idx + 1)
                } else {
                    tc.id
                },
                name: tc.name,
                arguments,
            });
        }
        Ok((self.text, calls, self.usage_payload))
    }

    fn slot_mut(&mut self, idx: usize) -> &mut PartialToolCall {
        while self.tool_calls.len() <= idx {
            self.tool_calls.push(PartialToolCall {
                id: String::new(),
                name: String::new(),
                raw_arguments: String::new(),
            });
        }
        &mut self.tool_calls[idx]
    }
}

/// Wire protocol abstraction for direct HTTP LLM endpoints (OpenAI-compatible `custom`).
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
        session_id: Option<&str>,
    ) -> reqwest::RequestBuilder;

    fn extract_completion_text(&self, val: &Value) -> String;

    fn llm_request(
        &self,
        client: &reqwest::Client,
        cfg: &AgentProviderConfig,
        messages: &[AgentLlmMessage],
        tools: &[AgentToolDefinition],
        stream: bool,
        session_id: Option<&str>,
    ) -> reqwest::RequestBuilder;

    fn parse_llm_sse(
        &self,
        event_name: Option<&str>,
        data: &str,
        state: &mut SseLlmState,
    ) -> Result<Option<String>, AgentError>;

    fn extract_non_stream_turn(
        &self,
        val: &Value,
    ) -> Result<(String, Vec<AgentToolCall>, Value), AgentError>;
}

pub(super) fn resolved_model(cfg: &AgentProviderConfig) -> String {
    let trimmed = cfg.model.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    crate::catalog::http_provider("custom")
        .map(|p| p.default_model.clone())
        .unwrap_or_default()
}

pub(super) fn resolve_protocol(provider_id: &str) -> Result<&'static dyn HttpProtocol, AgentError> {
    if provider_id.trim() == "custom" {
        Ok(&OPENAI_COMPAT_PROTOCOL)
    } else {
        Err(AgentError::invalid_request(format!(
            "Unsupported HTTP LLM provider: {provider_id}"
        ))
        .with_provider(provider_id))
    }
}

pub(super) fn effort_levels_for_http_model(_provider_id: &str, model_id: &str) -> Vec<String> {
    if model_id.starts_with("o1")
        || model_id.starts_with("o3")
        || model_id.starts_with("o4")
        || model_id.starts_with("gpt-5")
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
        .expect("HTTP provider default_base_url missing from catalog.json")
}

struct OpenAiCompatProtocol;

fn check_openai_error_payload(val: &Value, raw: &str) -> Result<(), AgentError> {
    if let Some(err) = val.pointer("/error/message").and_then(|v| v.as_str()) {
        let clean = err.trim();
        return Err(AgentError::from_http_response(
            "custom",
            "custom",
            if crate::providers::types::looks_like_quota_exhaustion(clean) {
                429
            } else {
                502
            },
            raw,
        ));
    }
    Ok(())
}

static OPENAI_COMPAT_PROTOCOL: OpenAiCompatProtocol = OpenAiCompatProtocol;

impl HttpProtocol for OpenAiCompatProtocol {
    fn models_request(
        &self,
        client: &reqwest::Client,
        cfg: &AgentProviderConfig,
    ) -> reqwest::RequestBuilder {
        let base = normalized_base_url(&cfg.base_url, catalog_base_url("custom"));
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
        session_id: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let base = normalized_base_url(&cfg.base_url, catalog_base_url("custom"));
        let mut payload = json!({
            "model": resolved_model(cfg),
            "response_format": { "type": "json_object" },
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt },
            ],
        });
        let effort = cfg.effort.trim();
        if !effort.is_empty() && effort != "default" {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("reasoning_effort".to_string(), json!(effort));
            }
        }
        let mut req = client.post(format!("{base}/chat/completions")).json(&payload);
        if !cfg.api_key.trim().is_empty() {
            req = req.bearer_auth(&cfg.api_key);
        }
        if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("X-Session-Id", sid);
        }
        req
    }

    fn extract_completion_text(&self, val: &Value) -> String {
        val.pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    }

    fn llm_request(
        &self,
        client: &reqwest::Client,
        cfg: &AgentProviderConfig,
        messages: &[AgentLlmMessage],
        tools: &[AgentToolDefinition],
        stream: bool,
        session_id: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let base = normalized_base_url(&cfg.base_url, catalog_base_url("custom"));
        let model = resolved_model(cfg);
        let wire_messages: Vec<Value> = messages
            .iter()
            .map(|m| match m.role {
                AgentLlmRole::Tool => json!({
                    "role": "tool",
                    "tool_call_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": m.content,
                }),
                AgentLlmRole::Assistant if !m.tool_calls.is_empty() => {
                    let tcs: Vec<Value> = m
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": tc.arguments.to_string(),
                                }
                            })
                        })
                        .collect();
                    json!({
                        "role": "assistant",
                        "content": if m.content.is_empty() { Value::Null } else { json!(m.content) },
                        "tool_calls": tcs,
                    })
                }
                _ => {
                    let role = match m.role {
                        AgentLlmRole::System => "system",
                        AgentLlmRole::User => "user",
                        AgentLlmRole::Assistant => "assistant",
                        AgentLlmRole::Tool => "tool",
                    };
                    json!({ "role": role, "content": m.content })
                }
            })
            .collect();

        let mut payload = json!({
            "model": model,
            "messages": wire_messages,
            "stream": stream,
        });
        if !tools.is_empty() {
            payload["tools"] = json!(tools
                .iter()
                .map(|t| json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                }))
                .collect::<Vec<_>>());
        }
        let effort = cfg.effort.trim();
        if !effort.is_empty() && effort != "default" {
            payload["reasoning_effort"] = json!(effort);
        }
        let mut req = client.post(format!("{base}/chat/completions")).json(&payload);
        if !cfg.api_key.trim().is_empty() {
            req = req.bearer_auth(&cfg.api_key);
        }
        if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("X-Session-Id", sid);
        }
        req
    }

    fn parse_llm_sse(
        &self,
        _event_name: Option<&str>,
        data: &str,
        state: &mut SseLlmState,
    ) -> Result<Option<String>, AgentError> {
        let trimmed = data.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return Ok(None);
        }
        let val: Value = serde_json::from_str(trimmed).map_err(|e| {
            AgentError::upstream("custom", format!("Invalid OpenAI SSE JSON chunk: {e}"))
        })?;
        check_openai_error_payload(&val, trimmed)?;
        if val.get("usage").is_some_and(|u| u.is_object()) {
            state.usage_payload = json!({ "usage": val["usage"] });
        }
        let Some(delta) = val.pointer("/choices/0/delta") else {
            return Ok(None);
        };
        if let Some(tool_arr) = delta.get("tool_calls").and_then(|v| v.as_array()) {
            for item in tool_arr {
                let idx = item.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let slot = state.slot_mut(idx);
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    if !id.is_empty() {
                        slot.id = id.to_string();
                    }
                }
                if let Some(name) = item.pointer("/function/name").and_then(|v| v.as_str()) {
                    if !name.is_empty() {
                        slot.name.push_str(name);
                    }
                }
                if let Some(args) = item.pointer("/function/arguments").and_then(|v| v.as_str()) {
                    slot.raw_arguments.push_str(args);
                }
            }
        }
        if let Some(text) = delta.get("content").and_then(|v| v.as_str()) {
            if !text.is_empty() {
                state.text.push_str(text);
                return Ok(Some(text.to_string()));
            }
        }
        Ok(None)
    }

    fn extract_non_stream_turn(
        &self,
        val: &Value,
    ) -> Result<(String, Vec<AgentToolCall>, Value), AgentError> {
        check_openai_error_payload(val, &val.to_string())?;
        let mut state = SseLlmState::default();
        if val.get("usage").is_some_and(|u| u.is_object()) {
            state.usage_payload = json!({ "usage": val["usage"] });
        }
        if let Some(msg) = val.pointer("/choices/0/message") {
            if let Some(text) = msg.get("content").and_then(|v| v.as_str()) {
                state.text = text.to_string();
            }
            if let Some(tool_arr) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                for (idx, item) in tool_arr.iter().enumerate() {
                    let slot = state.slot_mut(idx);
                    if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                        slot.id = id.to_string();
                    }
                    if let Some(name) = item.pointer("/function/name").and_then(|v| v.as_str()) {
                        slot.name = name.to_string();
                    }
                    if let Some(args) = item.pointer("/function/arguments") {
                        slot.raw_arguments = match args.as_str() {
                            Some(s) => s.to_string(),
                            None if args.is_object() => args.to_string(),
                            None => String::new(),
                        };
                    }
                }
            }
        }
        state.into_turn()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_custom_openai_urls_and_rejects_other_http_providers() {
        let client = reqwest::Client::new();
        let proto = resolve_protocol("custom").unwrap();
        let cfg = AgentProviderConfig {
            provider: "custom".into(),
            base_url: "http://localhost:11434/v1/".into(),
            model: "qwen2.5-coder".into(),
            ..Default::default()
        };
        let models_req = proto.models_request(&client, &cfg).build().unwrap();
        assert_eq!(models_req.url().as_str(), "http://localhost:11434/v1/models");

        let chat_req = proto
            .completion_request(&client, &cfg, "sys", "usr", Some("sess-1"))
            .build()
            .unwrap();
        assert_eq!(chat_req.url().as_str(), "http://localhost:11434/v1/chat/completions");
        assert_eq!(
            chat_req.headers().get("x-session-id").and_then(|v| v.to_str().ok()),
            Some("sess-1")
        );

        assert!(resolve_protocol("openai").is_err());
        assert!(resolve_protocol("anthropic").is_err());
        assert!(resolve_protocol("gemini").is_err());
        assert!(resolve_protocol("grok").is_err());
        assert!(resolve_protocol("unknown-http").is_err());
    }

    #[test]
    fn parses_openai_compatible_sse_with_tool_calls() {
        let mut state = SseLlmState::default();
        let proto = resolve_protocol("custom").unwrap();
        assert_eq!(
            proto
                .parse_llm_sse(
                    None,
                    r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"lookup","arguments":"{\"q\":"}}]}}]}"#,
                    &mut state
                )
                .unwrap(),
            None
        );
        assert_eq!(
            proto
                .parse_llm_sse(
                    None,
                    r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"rust\"}"}}]}}]}"#,
                    &mut state
                )
                .unwrap(),
            None
        );
        assert_eq!(
            proto
                .parse_llm_sse(None, r#"{"choices":[{"delta":{"content":"Done"}}]}"#, &mut state)
                .unwrap(),
            Some("Done".to_string())
        );
        assert_eq!(proto.parse_llm_sse(None, "[DONE]", &mut state).unwrap(), None);
        let (text, calls, _) = state.into_turn().unwrap();
        assert_eq!(text, "Done");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "lookup");
        assert_eq!(calls[0].arguments, json!({"q": "rust"}));
    }
}
