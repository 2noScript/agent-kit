use chrono::Utc;
use serde_json::Value;

use crate::providers::types::{
    compute_tokens_per_sec, quota_status_for_percent, AgentQuotaSnapshot, AgentQuotaUsage,
    AgentQuotaWindow,
};

fn header_u64(headers: &reqwest::header::HeaderMap, name: &str) -> Option<u64> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn header_str(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn header_f64(headers: &reqwest::header::HeaderMap, name: &str) -> Option<f64> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
}

fn push_unified_window(
    windows: &mut Vec<AgentQuotaWindow>,
    headers: &reqwest::header::HeaderMap,
    id: &str,
    label: &str,
    prefix: &str,
) {
    let Some(util) = header_f64(headers, &format!("{prefix}-utilization")) else {
        return;
    };
    let rem = ((1.0 - util) * 100.0).clamp(0.0, 100.0);
    let st = header_str(headers, &format!("{prefix}-status"));
    windows.push(AgentQuotaWindow {
        id: id.to_string(),
        label: label.to_string(),
        remaining_percent: Some(rem),
        status: quota_status_for_percent(Some(rem), st.as_deref()),
        reset_at: header_str(headers, &format!("{prefix}-reset")),
        detail: None,
    });
}

fn push_ratio_window(
    windows: &mut Vec<AgentQuotaWindow>,
    id: &str,
    label: &str,
    rem: Option<u64>,
    lim: Option<u64>,
    reset_at: Option<String>,
) {
    let (Some(r), Some(l)) = (rem, lim) else {
        return;
    };
    if l == 0 {
        return;
    }
    let pct = ((r as f64 / l as f64) * 100.0).clamp(0.0, 100.0);
    windows.push(AgentQuotaWindow {
        id: id.to_string(),
        label: label.to_string(),
        remaining_percent: Some(pct),
        status: quota_status_for_percent(Some(pct), None),
        reset_at,
        detail: Some(format!("{r}/{l}")),
    });
}

/// Normalizes HTTP response headers and usage payloads into a unified `AgentQuotaSnapshot`.
pub(super) fn build_http_quota_snapshot(
    provider_id: &str,
    model_id: &str,
    headers: &reqwest::header::HeaderMap,
    body: &Value,
    started: std::time::Instant,
) -> AgentQuotaSnapshot {
    let req_rem = header_u64(headers, "anthropic-ratelimit-requests-remaining")
        .or_else(|| header_u64(headers, "x-ratelimit-remaining-requests"));
    let req_lim = header_u64(headers, "anthropic-ratelimit-requests-limit")
        .or_else(|| header_u64(headers, "x-ratelimit-limit-requests"));
    let tok_rem = header_u64(headers, "anthropic-ratelimit-tokens-remaining")
        .or_else(|| header_u64(headers, "x-ratelimit-remaining-tokens"));
    let tok_lim = header_u64(headers, "anthropic-ratelimit-tokens-limit")
        .or_else(|| header_u64(headers, "x-ratelimit-limit-tokens"));
    let req_reset = header_str(headers, "anthropic-ratelimit-requests-reset")
        .or_else(|| header_str(headers, "x-ratelimit-reset-requests"));
    let tok_reset = header_str(headers, "anthropic-ratelimit-tokens-reset")
        .or_else(|| header_str(headers, "x-ratelimit-reset-tokens"));

    let mut windows = Vec::new();
    push_unified_window(
        &mut windows,
        headers,
        "five_hour",
        "5h",
        "anthropic-ratelimit-unified-5h",
    );
    push_unified_window(
        &mut windows,
        headers,
        "seven_day",
        "7d",
        "anthropic-ratelimit-unified-7d",
    );
    push_ratio_window(
        &mut windows,
        "requests",
        "Req",
        req_rem,
        req_lim,
        req_reset.clone(),
    );
    push_ratio_window(
        &mut windows,
        "tokens",
        "Tok",
        tok_rem,
        tok_lim,
        tok_reset.clone(),
    );

    let reset_at = windows
        .iter()
        .find_map(|w| w.reset_at.clone())
        .or(req_reset)
        .or(tok_reset);

    let input_tokens = body
        .pointer("/usage/prompt_tokens")
        .or_else(|| body.pointer("/usage/input_tokens"))
        .or_else(|| body.pointer("/usageMetadata/promptTokenCount"))
        .and_then(|v| v.as_u64());
    let output_tokens = body
        .pointer("/usage/completion_tokens")
        .or_else(|| body.pointer("/usage/output_tokens"))
        .or_else(|| body.pointer("/usageMetadata/candidatesTokenCount"))
        .and_then(|v| v.as_u64());
    let used_tokens = body
        .pointer("/usage/total_tokens")
        .or_else(|| body.pointer("/usageMetadata/totalTokenCount"))
        .and_then(|v| v.as_u64())
        .or_else(|| match (input_tokens, output_tokens) {
            (Some(i), Some(o)) => Some(i + o),
            _ => None,
        });

    let remaining_percent = windows
        .iter()
        .filter_map(|w| w.remaining_percent)
        .fold(None, |acc: Option<f64>, v| {
            Some(acc.map_or(v, |prev| prev.min(v)))
        });
    let status = quota_status_for_percent(remaining_percent, None);
    let tokens_per_sec = compute_tokens_per_sec(output_tokens, started);

    let usage = AgentQuotaUsage {
        used_tokens,
        input_tokens,
        output_tokens,
        tokens_per_sec,
        total_cost_usd: None,
    }
    .into_non_empty();
    let available = remaining_percent.is_some() || !windows.is_empty() || usage.is_some();

    let mut parts = Vec::new();
    for w in &windows {
        if let Some(pct) = w.remaining_percent {
            parts.push(format!("{} {pct:.0}%", w.label));
        }
    }
    if let Some(used) = used_tokens {
        parts.push(format!("{used} tok"));
    }
    if let Some(tps) = tokens_per_sec {
        parts.push(format!("{tps:.1} tok/s"));
    }
    let summary = if parts.is_empty() {
        "Connected via API (provider did not emit rate-limit headers or usage)".to_string()
    } else {
        parts.join(" · ")
    };

    AgentQuotaSnapshot {
        provider_id: provider_id.to_string(),
        model_id: Some(model_id.to_string()),
        available,
        source: "provider_api".to_string(),
        status,
        remaining_percent,
        windows,
        reset_at,
        usage,
        summary,
        updated_at: Utc::now().timestamp(),
    }
}
