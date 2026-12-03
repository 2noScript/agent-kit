use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::{mpsc, watch, Mutex};

use crate::catalog::cli_provider;
use crate::mcp_agents;
use crate::providers::cli_common::{
    compact_summary, fail_cli_turn, require_cli_binary_for_turn, resolve_cli_binary,
    run_cli_login, run_probe_command, run_streaming_cli,
};
use crate::providers::input::InputRequest;
use crate::providers::provider::{AgentProvider, TurnSteering};
use crate::providers::types::{
    compute_tokens_per_sec, lowest_reasoning_effort, quota_snapshot_from_rate_limit_info,
    quota_status_for_percent, AgentError, AgentModelOption, AgentProviderCapabilities,
    AgentProviderConfig, AgentProviderDescriptor, AgentProviderReadiness, AgentQuotaReading,
    AgentQuotaSnapshot, AgentQuotaUsage, AgentQuotaWindow, AgentStreamEvent, AgentTurnRequest,
    ProviderAuthState, ProviderKind,
};

const AGY_CACHE_TTL: Duration = Duration::from_secs(300);
const AGY_QUOTA_CACHE_TTL: Duration = Duration::from_secs(15);
const EFFORT_ORDER: &[&str] = &["low", "medium", "high", "xhigh", "max"];

mod acp;

#[derive(Clone, Default)]
pub(crate) struct AgyModelCatalog {
    pub options: Vec<AgentModelOption>,
    /// Maps base model ID (e.g. "gemini-4-neon") -> list of (effort_level, raw_cli_model_id).
    pub variants: HashMap<String, Vec<(String, String)>>,
}

#[derive(Clone)]
pub(crate) struct AgyQuotaGroup {
    pub id: String,
    pub name: String,
    pub model_tokens: Vec<String>,
    pub snapshot: AgentQuotaSnapshot,
}

#[derive(Clone, Default)]
pub(crate) struct AgyQuotaCatalog {
    pub groups: Vec<AgyQuotaGroup>,
}

static AGY_CATALOG_CACHE: LazyLock<Mutex<Option<(Instant, AgyModelCatalog)>>> =
    LazyLock::new(|| Mutex::new(None));
static AGY_QUOTA_CACHE: LazyLock<Mutex<Option<(Instant, AgyQuotaCatalog)>>> =
    LazyLock::new(|| Mutex::new(None));
static AGY_QUOTA_FETCH_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[derive(Default)]
pub struct AntigravityProvider;

impl AntigravityProvider {
    pub const fn new() -> Self {
        Self
    }
}

#[derive(Default)]
struct AntigravityParseState {
    requested_session_id: Option<String>,
    session_id: Option<String>,
    model_id: Option<String>,
    started_at: Option<std::time::Instant>,
    latest_text: String,
    result_text: Option<String>,
    result_error: Option<String>,
}

fn gemini_home() -> Option<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join(".gemini"))
}

fn has_antigravity_profile_dir() -> bool {
    let Some(root) = gemini_home() else {
        return false;
    };
    root.join("antigravity-cli").exists()
        || root.join("antigravity").exists()
        || root.join("oauth_creds.json").is_file()
}

fn is_glog_or_noise_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.starts_with("ERROR:")
        || trimmed.starts_with("WARNING:")
        || trimmed.starts_with("Failed ")
        || trimmed.starts_with("Wraps:")
        || trimmed.starts_with("Error types:")
        || trimmed.starts_with("-- stack trace")
        || trimmed.starts_with('|')
        || trimmed.starts_with("Available models")
        || trimmed.starts_with("Fetching available models")
        || trimmed.starts_with("Model")
        || trimmed.starts_with("---")
        || trimmed.starts_with(['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'])
    {
        return true;
    }
    // Abseil / glog prefixes such as I1202, E1202, W1202
    let bytes = trimmed.as_bytes();
    bytes.len() > 5
        && matches!(bytes[0], b'I' | b'W' | b'E' | b'F')
        && bytes[1..5].iter().all(|c| c.is_ascii_digit())
}

fn split_effort_suffix(raw_id: &str) -> (&str, Option<&'static str>) {
    for &lvl in &["xhigh", "medium", "high", "low", "max"] {
        let suffix = format!("-{lvl}");
        if let Some(base) = raw_id.strip_suffix(&suffix) {
            if !base.is_empty() {
                return (base, Some(lvl));
            }
        }
    }
    (raw_id, None)
}

fn strip_trailing_effort_label(raw_label: &str) -> String {
    let trimmed = raw_label.trim();
    for tag in ["(XHigh)", "(High)", "(Medium)", "(Low)", "(Max)"] {
        if let Some(prefix) = trimmed.strip_suffix(tag) {
            return prefix.trim().to_string();
        }
    }
    trimmed.to_string()
}

pub(crate) fn parse_agy_catalog(raw: &str) -> AgyModelCatalog {
    struct GroupBucket {
        base_id: String,
        label: String,
        description: Option<String>,
        is_default: bool,
        variants: Vec<(String, String)>,
        quota: Option<AgentQuotaSnapshot>,
    }

    let mut groups: Vec<GroupBucket> = Vec::new();
    let mut index_by_base: HashMap<String, usize> = HashMap::new();

    for line in raw.split(['\r', '\n']) {
        if is_glog_or_noise_line(line) {
            continue;
        }
        let cleaned = line.trim();
        let Some((first, rest)) = cleaned.split_once(char::is_whitespace) else {
            continue;
        };
        // agy emits tab-separated rows. Older versions use aligned columns
        // or append quota in parentheses after the model ID.
        let rest = rest.trim_start();
        let column = &cleaned[first.len()..cleaned.len() - rest.len()];
        if rest.is_empty()
            || !(column.contains('\t') || column.len() >= 2 || rest.starts_with('('))
            || !first.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            || !first.chars().all(|c| {
                c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || matches!(c, '-' | '_' | '.' | '/' | ':')
            })
        {
            continue;
        }
        let is_default_line = rest.to_lowercase().contains("default");
        let pct = extract_percent_from_text(rest);
        let (raw_label, description) = if pct.is_some() || rest.starts_with('(') {
            (first.to_string(), Some(rest.to_string()))
        } else {
            (strip_trailing_effort_label(rest), None)
        };

        let (base_id, effort_opt) = split_effort_suffix(first);
        let quota = pct.map(|p| AgentQuotaSnapshot {
            provider_id: "antigravity".to_string(),
            model_id: Some(base_id.to_string()),
            available: true,
            source: "cli_stream".to_string(),
            status: quota_status_for_percent(Some(p), None),
            remaining_percent: Some(p),
            windows: vec![AgentQuotaWindow {
                id: "model".to_string(),
                label: "Quota".to_string(),
                remaining_percent: Some(p),
                status: quota_status_for_percent(Some(p), None),
                reset_at: None,
                detail: Some(rest.to_string()),
            }],
            reset_at: None,
            usage: None,
            summary: rest.to_string(),
            updated_at: Utc::now().timestamp(),
        });

        if let Some(&idx) = index_by_base.get(base_id) {
            let bucket = &mut groups[idx];
            if is_default_line {
                bucket.is_default = true;
            }
            if let Some(eff) = effort_opt {
                if !bucket.variants.iter().any(|(e, _)| e == eff) {
                    bucket.variants.push((eff.to_string(), first.to_string()));
                }
            }
            if bucket.quota.is_none() {
                bucket.quota = quota;
            }
        } else {
            let idx = groups.len();
            let mut variants = Vec::new();
            if let Some(eff) = effort_opt {
                variants.push((eff.to_string(), first.to_string()));
            }
            index_by_base.insert(base_id.to_string(), idx);
            groups.push(GroupBucket {
                base_id: base_id.to_string(),
                label: raw_label,
                description,
                is_default: is_default_line || idx == 0,
                variants,
                quota,
            });
        }
    }

    let mut options = Vec::with_capacity(groups.len());
    let mut variants_map = HashMap::new();
    for g in groups {
        let mut effort_levels: Vec<String> = g.variants.iter().map(|(e, _)| e.clone()).collect();
        effort_levels.sort_by_key(|e| {
            EFFORT_ORDER
                .iter()
                .position(|&k| k == e.as_str())
                .unwrap_or(usize::MAX)
        });
        if !g.variants.is_empty() {
            variants_map.insert(g.base_id.clone(), g.variants);
        }
        options.push(AgentModelOption {
            id: g.base_id,
            label: g.label,
            description: g.description,
            is_default: g.is_default,
            effort_levels,
            quota: g.quota,
        });
    }

    AgyModelCatalog {
        options,
        variants: variants_map,
    }
}

pub(crate) fn resolve_agy_model_and_effort(
    catalog: Option<&AgyModelCatalog>,
    model: Option<&str>,
    effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    let model_clean = model.map(str::trim).filter(|s| !s.is_empty());
    let effort_clean = effort
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "default");

    let Some(m) = model_clean else {
        return (None, effort_clean.map(ToOwned::to_owned));
    };

    if let Some(cat) = catalog {
        if let Some(variants) = cat.variants.get(m) {
            if let Some(eff) = effort_clean {
                if let Some((_, raw_id)) = variants.iter().find(|(e, _)| e == eff) {
                    return (Some(raw_id.clone()), None);
                }
            }
            // "Default" resolves cleanly to medium when available, else first variant from `agy models`.
            let default_raw = variants
                .iter()
                .find(|(e, _)| e == "medium")
                .or_else(|| variants.first())
                .map(|(_, raw_id)| raw_id.clone());
            if let Some(raw_id) = default_raw {
                return (Some(raw_id), None);
            }
        }
    }

    let (base, already_has_suffix) = split_effort_suffix(m);
    if already_has_suffix.is_some() {
        if let Some(eff) = effort_clean {
            if let Some(cat) = catalog {
                if let Some(variants) = cat.variants.get(base) {
                    if let Some((_, raw_id)) = variants.iter().find(|(e, _)| e == eff) {
                        return (Some(raw_id.clone()), None);
                    }
                }
            }
        }
        return (Some(m.to_string()), None);
    }

    (Some(m.to_string()), effort_clean.map(ToOwned::to_owned))
}

fn require_agy_binary() -> Result<PathBuf, AgentError> {
    resolve_cli_binary("antigravity").ok_or_else(|| {
        AgentError::not_installed("antigravity", "Antigravity CLI (`agy`) is not installed")
    })
}

fn agy_conversation_missing(output: &std::process::Output, missing: &str) -> bool {
    [&output.stderr, &output.stdout].iter().any(|bytes| {
        String::from_utf8_lossy(bytes).lines().any(|line| {
            let line = line.trim();
            line.strip_prefix("Error: ").unwrap_or(line) == missing
        })
    })
}

async fn run_agy_conversation_clean(
    binary: &Path,
    id: &str,
    flag: &str,
) -> Result<std::process::Output, AgentError> {
    run_probe_command(
        binary,
        &["conversations", "clean", flag, id],
        Duration::from_secs(20),
    )
    .await
    .map_err(|error| AgentError::from_cli_message("antigravity", &error))
}

async fn fetch_agy_models(binary: &Path) -> Result<Vec<AgentModelOption>, AgentError> {
    load_agy_catalog(binary, true)
        .await
        .map(|catalog| catalog.options)
        .map_err(|error| AgentError::from_cli_message("antigravity", &error))
}

async fn load_agy_catalog(binary: &Path, force_refresh: bool) -> Result<AgyModelCatalog, String> {
    if !force_refresh {
        let guard = AGY_CATALOG_CACHE.lock().await;
        if let Some((fetched_at, ref catalog)) = *guard {
            if fetched_at.elapsed() < AGY_CACHE_TTL && !catalog.options.is_empty() {
                return Ok(catalog.clone());
            }
        }
    }

    let out = run_probe_command(binary, &["models"], Duration::from_secs(20)).await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "`agy models` failed: {}",
            compact_summary(stderr.as_ref(), 160)
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let catalog = parse_agy_catalog(&stdout);
    if catalog.options.is_empty() {
        return Err("`agy models` returned no supported models".to_string());
    }
    let mut guard = AGY_CATALOG_CACHE.lock().await;
    *guard = Some((Instant::now(), catalog.clone()));
    Ok(catalog)
}

fn normalize_match_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

fn extract_group_model_tokens(description: Option<&str>) -> Vec<String> {
    let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let lower = desc.to_ascii_lowercase();
    let list_part = if let Some(idx) = lower.find("models within this group:") {
        &desc[idx + "models within this group:".len()..]
    } else if let Some(idx) = desc.find(':') {
        &desc[idx + 1..]
    } else {
        desc
    };
    list_part
        .split(',')
        .map(normalize_match_token)
        .filter(|s| !s.is_empty())
        .collect()
}

fn normalize_agy_window(bucket: &Value) -> (&'static str, String, u8) {
    let win = bucket
        .get("window")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let id = bucket
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    if matches!(win.as_str(), "5h" | "five_hour") || id.ends_with("-5h") {
        ("five_hour", "5h".to_string(), 0)
    } else if matches!(win.as_str(), "1h" | "hourly") || id.ends_with("-1h") {
        ("hourly", "1h".to_string(), 1)
    } else if matches!(win.as_str(), "1d" | "daily") || id.ends_with("-daily") {
        ("daily", "1d".to_string(), 2)
    } else if matches!(win.as_str(), "weekly" | "7d" | "seven_day") || id.ends_with("-weekly") {
        ("seven_day", "7d".to_string(), 3)
    } else {
        let fallback_label = bucket
            .get("window")
            .or_else(|| bucket.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("Quota")
            .trim()
            .to_string();
        ("custom", fallback_label, 4)
    }
}

pub(crate) fn parse_agy_quota_json(raw: &str) -> Result<AgyQuotaCatalog, String> {
    let trimmed = raw.trim();
    let json_slice = trimmed
        .find('{')
        .map(|idx| &trimmed[idx..])
        .unwrap_or(trimmed);
    let root: Value = serde_json::from_str(json_slice)
        .map_err(|e| format!("Failed to parse `agy -p /quota` JSON: {e}"))?;

    let groups_val = root
        .pointer("/command/data/groups")
        .or_else(|| root.pointer("/data/groups"))
        .or_else(|| root.get("groups"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| "`agy -p /quota` returned no quota groups".to_string())?;

    let now = Utc::now().timestamp();
    let mut groups = Vec::with_capacity(groups_val.len());

    for group in groups_val {
        let provided_name = group
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let id = group
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                let id = normalize_match_token(provided_name?).replace(' ', "-");
                (!id.is_empty()).then_some(id)
            })
            .unwrap_or_else(|| "antigravity".to_owned());
        let name = provided_name.unwrap_or("Antigravity").to_owned();
        let model_tokens =
            extract_group_model_tokens(group.get("description").and_then(|v| v.as_str()));

        let mut ranked_windows: Vec<(u8, AgentQuotaWindow)> = Vec::new();
        if let Some(buckets) = group.get("buckets").and_then(|v| v.as_array()) {
            for bucket in buckets {
                let (norm_id, label, rank) = normalize_agy_window(bucket);
                let win_id = if norm_id == "custom" {
                    bucket
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("model")
                        .to_string()
                } else {
                    norm_id.to_string()
                };
                let remaining_percent = bucket
                    .get("remaining_fraction")
                    .and_then(|v| v.as_f64())
                    .map(|f| (f * 100.0).clamp(0.0, 100.0))
                    .or_else(|| {
                        bucket
                            .get("remaining_percent")
                            .and_then(|v| v.as_f64())
                            .map(|p| p.clamp(0.0, 100.0))
                    });
                let reset_at = bucket
                    .get("reset_time")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.starts_with("1970-01-01"))
                    .map(ToOwned::to_owned);
                let detail = bucket
                    .get("description")
                    .or_else(|| bucket.get("name"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let win_status = quota_status_for_percent(remaining_percent, None);

                ranked_windows.push((
                    rank,
                    AgentQuotaWindow {
                        id: win_id,
                        label,
                        remaining_percent,
                        status: win_status,
                        reset_at,
                        detail,
                    },
                ));
            }
        }

        ranked_windows.sort_by_key(|(rank, _)| *rank);
        let windows: Vec<AgentQuotaWindow> = ranked_windows.into_iter().map(|(_, w)| w).collect();
        if windows.is_empty() {
            continue;
        }

        let min_pct = windows
            .iter()
            .filter_map(|w| w.remaining_percent)
            .fold(None, |acc: Option<f64>, v| {
                Some(acc.map_or(v, |prev| prev.min(v)))
            });
        let status = quota_status_for_percent(min_pct, None);
        let reset_at = windows.iter().find_map(|w| w.reset_at.clone());
        let summary_parts: Vec<String> = windows
            .iter()
            .filter_map(|w| w.remaining_percent.map(|p| format!("{} {p:.0}%", w.label)))
            .collect();
        let summary = if summary_parts.is_empty() {
            name.clone()
        } else {
            summary_parts.join(" · ")
        };

        groups.push(AgyQuotaGroup {
            id,
            name,
            model_tokens,
            snapshot: AgentQuotaSnapshot {
                provider_id: "antigravity".to_string(),
                model_id: None,
                available: true,
                source: "provider_api".to_string(),
                status,
                remaining_percent: min_pct,
                windows,
                reset_at,
                usage: None,
                summary,
                updated_at: now,
            },
        });
    }

    Ok(AgyQuotaCatalog { groups })
}

pub(crate) fn resolve_quota_for_model(
    quota_catalog: &AgyQuotaCatalog,
    model_id: Option<&str>,
    model_label: Option<&str>,
) -> Option<AgentQuotaSnapshot> {
    let base_id = model_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|m| split_effort_suffix(m).0);
    let label_tok = model_label
        .map(normalize_match_token)
        .filter(|s| !s.is_empty());
    let id_tok = base_id.map(normalize_match_token).filter(|s| !s.is_empty());

    let matched_group = quota_catalog
        .groups
        .iter()
        .find(|g| {
            label_tok
                .as_deref()
                .is_some_and(|lt| g.model_tokens.iter().any(|t| t == lt))
                || id_tok
                    .as_deref()
                    .is_some_and(|it| g.model_tokens.iter().any(|t| t == it))
        })
        .or_else(|| {
            let id_lower = base_id.unwrap_or("").to_ascii_lowercase();
            if id_lower.is_empty() {
                return None;
            }
            if id_lower.starts_with("claude")
                || id_lower.starts_with("gpt")
                || id_lower.starts_with("o1")
                || id_lower.starts_with("o3")
                || id_lower.starts_with("o4")
            {
                quota_catalog.groups.iter().find(|g| {
                    let gn = g.name.to_ascii_lowercase();
                    gn.contains("claude") || gn.contains("gpt") || gn.contains("3p")
                })
            } else if id_lower.contains("gemini") || id_lower.contains("orchestrator") {
                quota_catalog
                    .groups
                    .iter()
                    .find(|g| g.name.to_ascii_lowercase().contains("gemini"))
            } else {
                None
            }
        })
        .or_else(|| quota_catalog.groups.first())?;

    let mut snap = matched_group.snapshot.clone();
    snap.model_id = base_id.map(ToOwned::to_owned);
    Some(snap)
}

async fn load_agy_quota(binary: &Path, force_refresh: bool) -> Result<AgyQuotaCatalog, AgentError> {
    if !force_refresh {
        let guard = AGY_QUOTA_CACHE.lock().await;
        if let Some((fetched_at, ref catalog)) = *guard {
            if fetched_at.elapsed() < AGY_QUOTA_CACHE_TTL && !catalog.groups.is_empty() {
                return Ok(catalog.clone());
            }
        }
    }

    let _fetch_guard = AGY_QUOTA_FETCH_LOCK.lock().await;
    if !force_refresh {
        let guard = AGY_QUOTA_CACHE.lock().await;
        if let Some((fetched_at, ref catalog)) = *guard {
            if fetched_at.elapsed() < AGY_QUOTA_CACHE_TTL && !catalog.groups.is_empty() {
                return Ok(catalog.clone());
            }
        }
    }

    let out = run_probe_command(
        binary,
        &["-p", "/quota", "--output-format", "json"],
        Duration::from_secs(15),
    )
    .await
    .map_err(|error| AgentError::from_cli_message("antigravity", &error))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let catalog = match parse_agy_quota_json(&stdout) {
        Ok(catalog) if out.status.success() || !catalog.groups.is_empty() => catalog,
        Err(parse_error) if out.status.success() => {
            return Err(AgentError::upstream("antigravity", parse_error));
        }
        _ => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(if stderr.trim().is_empty() {
                AgentError::upstream(
                    "antigravity",
                    format!("Antigravity CLI exited with {}", out.status),
                )
            } else {
                AgentError::from_cli_message("antigravity", &stderr)
            });
        }
    };

    let mut guard = AGY_QUOTA_CACHE.lock().await;
    *guard = Some((Instant::now(), catalog.clone()));
    Ok(catalog)
}

async fn invalidate_agy_quota_cache() {
    let mut guard = AGY_QUOTA_CACHE.lock().await;
    *guard = None;
}

impl AgentProvider for AntigravityProvider {
    fn id(&self) -> &'static str {
        "antigravity"
    }

    fn display_name(&self) -> &'static str {
        &cli_provider("antigravity").display_name
    }

    fn managed_profile_path(&self, home: &Path) -> Option<PathBuf> {
        Some(home.join(".gemini/antigravity-cli"))
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::ExternalCli
    }

    fn capabilities(&self) -> AgentProviderCapabilities {
        AgentProviderCapabilities {
            supports_resume: true,
            supports_mcp: true,
            supports_model_override: true,
            supports_streaming: true,
            requires_api_key: false,
        }
    }

    fn inspect_readiness(&self) -> BoxFuture<'_, AgentProviderReadiness> {
        Box::pin(async move {
            let Some(binary) = resolve_cli_binary(self.id()) else {
                return AgentProviderReadiness {
                    binary_path: None,
                    auth_state: Some(ProviderAuthState::NotInstalled),
                    detail: "Antigravity CLI (`agy`) not found on this machine".to_string(),
                };
            };
            let (auth_state, detail) = if has_antigravity_profile_dir() {
                (ProviderAuthState::Ready, "Antigravity CLI ready")
            } else {
                (
                    ProviderAuthState::NotAuthenticated,
                    "Installed, sign in once via `agy` or `agy acp --login`",
                )
            };
            AgentProviderReadiness {
                binary_path: Some(binary.to_string_lossy().into_owned()),
                auth_state: Some(auth_state),
                detail: detail.to_string(),
            }
        })
    }

    fn login(&self, stdout: Stdio) -> BoxFuture<'_, Result<(), AgentError>> {
        Box::pin(run_cli_login(self.id(), &["acp", "--login"], stdout))
    }

    fn delete_managed_session<'a>(
        &'a self,
        id: &'a str,
        _cwd: &'a Path,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let parsed = uuid::Uuid::parse_str(id).map_err(|_| {
                AgentError::invalid_request("Expected a full Antigravity conversation UUID")
            })?;
            if !id.eq_ignore_ascii_case(&parsed.to_string()) {
                return Err(AgentError::invalid_request(
                    "Expected a full Antigravity conversation UUID",
                ));
            }
            let binary = require_agy_binary()?;
            let missing = format!("conversation \"{id}\" not found");
            let deletion = run_agy_conversation_clean(&binary, id, "--yes").await?;
            if agy_conversation_missing(&deletion, &missing) {
                return Ok(());
            }
            if !deletion.status.success() {
                return Err(AgentError::from_cli_message(
                    self.id(),
                    &String::from_utf8_lossy(&deletion.stderr),
                ));
            }
            let preview = run_agy_conversation_clean(&binary, id, "--dry-run").await?;
            if agy_conversation_missing(&preview, &missing) {
                return Ok(());
            }
            if !preview.status.success() {
                return Err(AgentError::from_cli_message(
                    self.id(),
                    &String::from_utf8_lossy(&preview.stderr),
                ));
            }
            Err(AgentError::upstream(
                self.id(),
                "Antigravity did not remove the conversation",
            ))
        })
    }

    fn inspect_status<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
        mcp_server_name: &'a str,
    ) -> BoxFuture<'a, AgentProviderDescriptor> {
        Box::pin(async move {
            let readiness = self.inspect_readiness().await;
            let spec = cli_provider(self.id());
            AgentProviderDescriptor {
                id: self.id().to_string(),
                display_name: self.display_name().to_string(),
                kind: self.kind(),
                auth_state: readiness.auth_state.unwrap_or(ProviderAuthState::Unavailable),
                binary_path: readiness.binary_path,
                mcp_attached: mcp_agents::is_agent_id_connected(self.id(), mcp_server_name),
                status_detail: readiness.detail,
                default_model: spec.default_model.clone(),
                install_command: Some(spec.install_command.clone()),
                login_command: Some(spec.login_command.clone()),
                capabilities: self.capabilities(),
            }
        })
    }

    fn list_models<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, AgentError>> {
        Box::pin(async move {
            let binary = require_agy_binary()?;
            let (models, quota_res) =
                tokio::join!(fetch_agy_models(&binary), load_agy_quota(&binary, false));
            let mut options = models?;
            if let Ok(ref quota_catalog) = quota_res {
                for opt in &mut options {
                    if opt.quota.is_none() {
                        opt.quota =
                            resolve_quota_for_model(quota_catalog, Some(&opt.id), Some(&opt.label));
                    }
                }
            }
            Ok(options)
        })
    }

    fn list_selectable_models<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, AgentError>> {
        Box::pin(async move { fetch_agy_models(&require_agy_binary()?).await })
    }

    fn inspect_quota<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
        cached: Option<&'a AgentQuotaSnapshot>,
    ) -> BoxFuture<'a, AgentQuotaSnapshot> {
        let model_id = if cfg.provider == self.id() && !cfg.model.trim().is_empty() {
            Some(split_effort_suffix(cfg.model.trim()).0.to_string())
        } else {
            None
        };
        let cached_owned = cached.filter(|s| s.has_telemetry()).cloned();

        Box::pin(async move {
            if let Some(binary) = resolve_cli_binary("antigravity") {
                let (quota_res, catalog_res) =
                    tokio::join!(load_agy_quota(&binary, false), load_agy_catalog(&binary, false));
                let catalog_ref = catalog_res.as_ref().ok();
                let model_label = model_id.as_deref().and_then(|mid| {
                    catalog_ref
                        .and_then(|cat| cat.options.iter().find(|o| o.id == mid))
                        .map(|o| o.label.as_str())
                });

                if let Ok(ref quota_catalog) = quota_res {
                    if let Some(mut live) = resolve_quota_for_model(
                        quota_catalog,
                        model_id.as_deref(),
                        model_label,
                    ) {
                        if let Some(ref c) = cached_owned {
                            let same_model = live.model_id.is_none() || c.model_id == live.model_id;
                            if same_model {
                                live.usage = c.usage.clone();
                            }
                        }
                        return live;
                    }
                }

                if let Some(cat) = catalog_ref {
                    if let Some(mut quota) = model_id
                        .as_deref()
                        .and_then(|m| cat.options.iter().find(|item| item.id == m))
                        .or_else(|| cat.options.first())
                        .and_then(|item| item.quota.clone())
                    {
                        if let Some(ref c) = cached_owned {
                            quota.usage = c.usage.clone();
                        }
                        return quota;
                    }
                }
            }
            cached_owned.unwrap_or_else(|| {
                AgentQuotaSnapshot::unavailable(
                    "antigravity",
                    model_id.as_deref(),
                    "provider_api",
                    "Antigravity quota telemetry is currently unavailable.",
                )
            })
        })
    }

    fn read_quota(&self) -> BoxFuture<'_, Result<Vec<AgentQuotaReading>, AgentError>> {
        Box::pin(async move {
            let binary = require_agy_binary()?;
            let catalog = load_agy_quota(&binary, false).await?;
            Ok(catalog
                .groups
                .into_iter()
                .flat_map(|group| {
                    group.snapshot.windows.into_iter().map(move |window| {
                        let (period, period_seconds) = match window.id.as_str() {
                            "hourly" => ("1h", Some(3600)),
                            "five_hour" => ("5h", Some(18000)),
                            "daily" => ("1d", Some(86400)),
                            "seven_day" => ("7d", Some(604800)),
                            id => (id, None),
                        };
                        let id = format!("{}/{period}", group.id);
                        let name = if window.label.is_empty() {
                            id.clone()
                        } else {
                            format!("{} / {}", group.name, window.label)
                        };
                        AgentQuotaReading {
                            id,
                            name,
                            source: Some("provider_api"),
                            period_seconds,
                            remaining_percent: window.remaining_percent,
                            reset_at: window.reset_at.and_then(|reset| {
                                DateTime::parse_from_rfc3339(&reset)
                                    .ok()
                                    .map(|time| time.to_utc())
                            }),
                            status: window.remaining_percent.map(|_| window.status),
                            ..Default::default()
                        }
                    })
                })
                .collect())
        })
    }

    fn execute_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Self::run_turn(req, events, cancel, false)
    }

    fn execute_managed_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Self::run_turn(req, events, cancel, true)
    }

    fn steerable_managed_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
        steering: TurnSteering,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Self::run_acp(req, events, cancel, Some(steering), None)
    }

    fn interactive_managed_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
        steering: Option<TurnSteering>,
        input: mpsc::Sender<InputRequest>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Self::run_acp(req, events, cancel, steering, Some(input))
    }
}

impl AntigravityProvider {
    fn run_acp(
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        mut cancel: watch::Receiver<bool>,
        steering: Option<TurnSteering>,
        input: Option<mpsc::Sender<InputRequest>>,
    ) -> BoxFuture<'static, Result<(), AgentError>> {
        Box::pin(async move {
            let binary =
                require_cli_binary_for_turn("antigravity", "Antigravity CLI (`agy`)", &events)?;
            let run = acp::run(&binary, req, &events, steering, input);
            let result = tokio::select! {
                biased;
                _ = cancel.wait_for(|value| *value) => Err(AgentError::cancelled("Antigravity turn was cancelled")),
                result = run => result,
            };
            invalidate_agy_quota_cache().await;
            result.inspect_err(|error| {
                let _ = events.send(AgentStreamEvent::failed(error));
            })
        })
    }

    fn run_turn(
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
        use_lowest_effort: bool,
    ) -> BoxFuture<'static, Result<(), AgentError>> {
        Box::pin(async move {
            let binary =
                require_cli_binary_for_turn("antigravity", "Antigravity CLI (`agy`)", &events)?;

            let composed_prompt = if req.system_context.trim().is_empty() {
                req.prompt.clone()
            } else {
                format!("{}\n\nUser request:\n{}", req.system_context, req.prompt)
            };

            let mut cmd = Command::new(&binary);
            cmd.current_dir(&req.working_dir)
                .arg("-p")
                .arg(&composed_prompt)
                .arg("--output-format")
                .arg("stream-json")
                .arg("--mode")
                .arg(if req.auto_approve_tools {
                    "auto"
                } else {
                    "accept-edits"
                });

            if req.auto_approve_tools {
                cmd.arg("--dangerously-skip-permissions");
            }
            let catalog = load_agy_catalog(&binary, false).await.ok();
            let effort = req.effort.as_deref().or_else(|| {
                if !use_lowest_effort {
                    return None;
                }
                let variants = catalog.as_ref()?.variants.get(req.model.as_deref()?)?;
                lowest_reasoning_effort(variants.iter().map(|(level, _)| level.as_str()))
            });
            let (resolved_model, resolved_effort) =
                resolve_agy_model_and_effort(catalog.as_ref(), req.model.as_deref(), effort);
            if let Some(model) = resolved_model {
                cmd.arg("--model").arg(model);
            }
            if let Some(effort) = resolved_effort {
                cmd.arg("--effort").arg(effort);
            }
            let requested_session_id = req
                .session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(sess) = requested_session_id {
                cmd.arg("--conversation").arg(sess);
            }

            let mut parse_state = AntigravityParseState {
                requested_session_id: requested_session_id.map(str::to_owned),
                model_id: req
                    .model
                    .as_deref()
                    .map(|m| split_effort_suffix(m.trim()).0.to_string())
                    .filter(|s| !s.is_empty()),
                started_at: Some(std::time::Instant::now()),
                ..Default::default()
            };
            let cli_res = run_streaming_cli(cmd, cancel, |line| {
                if let Ok(val) = serde_json::from_str::<Value>(line) {
                    handle_agy_json(&val, &mut parse_state, &events);
                }
            })
            .await;
            invalidate_agy_quota_cache().await;

            if let Some(err) = parse_state.result_error {
                return fail_cli_turn(
                    "antigravity",
                    parse_state.model_id.as_deref(),
                    &err,
                    &events,
                );
            }
            if let Err(err) = cli_res {
                return fail_cli_turn(
                    "antigravity",
                    parse_state.model_id.as_deref(),
                    &err,
                    &events,
                );
            }

            let final_answer = parse_state
                .result_text
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(parse_state.latest_text);

            let Some(session_id) = parse_state.session_id.or(parse_state.requested_session_id)
            else {
                return fail_cli_turn(
                    "antigravity",
                    parse_state.model_id.as_deref(),
                    "Antigravity finished without returning a conversation ID",
                    &events,
                );
            };
            let _ = events.send(AgentStreamEvent::Completed {
                answer: final_answer,
                session_id: Some(session_id),
            });
            Ok(())
        })
    }
}

fn extract_percent_from_text(text: &str) -> Option<f64> {
    for token in text.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != '%');
        if let Some(num) = trimmed.strip_suffix('%') {
            if let Ok(v) = num.parse::<f64>() {
                return Some(v.clamp(0.0, 100.0));
            }
        }
    }
    None
}

fn extract_agy_session_id(val: &Value) -> Option<&str> {
    [
        "conversation_id",
        "conversationId",
        "session_id",
        "sessionId",
    ]
    .into_iter()
    .find_map(|key| {
        val.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
    })
}

fn handle_agy_json(
    val: &Value,
    state: &mut AntigravityParseState,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
) {
    if state.result_error.is_some() {
        return;
    }
    let stream_event = val.get("event").and_then(Value::as_str);
    let payload = stream_event.and_then(|kind| val.get(kind));
    if let Some(sid) =
        extract_agy_session_id(val).or_else(|| payload.and_then(extract_agy_session_id))
    {
        let expected_id = state
            .requested_session_id
            .as_deref()
            .or(state.session_id.as_deref());
        if expected_id.is_some_and(|id| id != sid) {
            state.result_error = Some("Antigravity returned a different conversation ID".into());
            return;
        }
        if state.session_id.is_none() {
            state.session_id = Some(sid.to_owned());
            let _ = events.send(AgentStreamEvent::SessionStarted {
                session_id: sid.to_owned(),
            });
        }
    }
    if let Some((kind, payload)) = stream_event.zip(payload) {
        handle_agy_stream_event(kind, payload, state, events);
        return;
    }

    let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "system" => {
            if let Some(m) = val.get("model").and_then(|v| v.as_str()) {
                let (base, _) = split_effort_suffix(m.trim());
                if !base.is_empty() {
                    state.model_id = Some(base.to_string());
                }
            }
        }
        "assistant" => {
            if let Some(m) = val.pointer("/message/model").and_then(|v| v.as_str()) {
                let (base, _) = split_effort_suffix(m.trim());
                if !base.is_empty() {
                    state.model_id = Some(base.to_string());
                }
            }
            if let Some(blocks) = val.pointer("/message/content").and_then(|v| v.as_array()) {
                let mut text_parts = Vec::new();
                for block in blocks {
                    let btype = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    match btype {
                        "text" => {
                            if let Some(txt) = block.get("text").and_then(|v| v.as_str()) {
                                if !txt.trim().is_empty() {
                                    text_parts.push(txt.to_string());
                                }
                            }
                        }
                        "tool_use" => {
                            let name = block
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("tool");
                            let input_summary = block
                                .get("input")
                                .map(|v| compact_summary(&v.to_string(), 140))
                                .unwrap_or_default();
                            let _ = events.send(AgentStreamEvent::Step {
                                action: name.to_string(),
                                text: input_summary,
                                url: block
                                    .pointer("/input/url")
                                    .and_then(|v| v.as_str())
                                    .map(ToOwned::to_owned),
                            });
                        }
                        "thinking" => {
                            if let Some(thinking) = block.get("thinking").and_then(|v| v.as_str()) {
                                let summary = compact_summary(thinking, 160);
                                if !summary.is_empty() {
                                    let _ = events.send(AgentStreamEvent::Step {
                                        action: "thinking".to_string(),
                                        text: summary,
                                        url: None,
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if !text_parts.is_empty() {
                    let combined = text_parts.join("\n");
                    state.latest_text = combined.clone();
                    let _ = events.send(AgentStreamEvent::AnswerDelta { text: combined });
                }
            } else if let Some(txt) = val.get("text").and_then(|v| v.as_str()) {
                let clean = txt.trim().to_string();
                if !clean.is_empty() {
                    state.latest_text = clean.clone();
                    let _ = events.send(AgentStreamEvent::AnswerDelta { text: clean });
                }
            }
        }
        "user" => {
            if let Some(blocks) = val.pointer("/message/content").and_then(|v| v.as_array()) {
                for block in blocks {
                    if block.get("type").and_then(|v| v.as_str()) == Some("tool_result") {
                        let content = match block.get("content") {
                            Some(Value::String(s)) => compact_summary(s, 140),
                            Some(other) => compact_summary(&other.to_string(), 140),
                            None => String::new(),
                        };
                        if !content.is_empty() {
                            let _ = events.send(AgentStreamEvent::Step {
                                action: "tool_result".to_string(),
                                text: content,
                                url: None,
                            });
                        }
                    }
                }
            }
        }
        "rate_limit_event" => {
            if let Some(info) = val.get("rate_limit_info") {
                let _ = events.send(AgentStreamEvent::QuotaUpdated {
                    quota: quota_snapshot_from_rate_limit_info(
                        "antigravity",
                        state.model_id.as_deref(),
                        "cli_stream",
                        info,
                    ),
                });
            }
        }
        "result" => {
            let input_tokens = val.pointer("/usage/input_tokens").and_then(|v| v.as_u64());
            let output_tokens = val.pointer("/usage/output_tokens").and_then(|v| v.as_u64());
            let cache_read = val
                .pointer("/usage/cache_read_input_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let used_tokens = match (input_tokens, output_tokens) {
                (Some(i), Some(o)) => Some(i + o + cache_read),
                _ => None,
            };
            let total_cost_usd = val.get("total_cost_usd").and_then(|v| v.as_f64());
            let tokens_per_sec = val
                .get("duration_api_ms")
                .or_else(|| val.get("duration_ms"))
                .and_then(|v| v.as_u64())
                .filter(|&ms| ms >= 50)
                .and_then(|ms| {
                    output_tokens
                        .filter(|&o| o > 0)
                        .map(|o| ((o as f64 / (ms as f64 / 1000.0)) * 10.0).round() / 10.0)
                })
                .or_else(|| {
                    state
                        .started_at
                        .and_then(|s| compute_tokens_per_sec(output_tokens, s))
                });
            let usage = AgentQuotaUsage {
                used_tokens,
                input_tokens,
                output_tokens,
                tokens_per_sec,
                total_cost_usd,
            };
            if !usage.is_empty() {
                let mut parts = Vec::new();
                if let Some(tok) = used_tokens {
                    parts.push(format!("Last turn: {tok} tok"));
                }
                if let Some(cost) = total_cost_usd {
                    parts.push(format!("${cost:.4}"));
                }
                let _ = events.send(AgentStreamEvent::QuotaUpdated {
                    quota: AgentQuotaSnapshot::from_usage(
                        "antigravity",
                        state.model_id.clone(),
                        "cli_stream",
                        usage,
                        parts.join(" · "),
                    ),
                });
            }
            let is_error = val
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let res_str = val
                .get("result")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if is_error {
                state.result_error = Some(
                    res_str.unwrap_or_else(|| "Antigravity CLI returned an error".to_string()),
                );
            } else if let Some(txt) = res_str {
                state.result_text = Some(txt);
            }
        }
        "error" => {
            let msg = val
                .pointer("/error/message")
                .or_else(|| val.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("Antigravity CLI error")
                .to_string();
            state.result_error = Some(msg);
        }
        _ => {}
    }
}

fn handle_agy_stream_event(
    kind: &str,
    payload: &Value,
    state: &mut AntigravityParseState,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
) {
    match kind {
        "step_update" => match payload.get("step_type").and_then(Value::as_str) {
            Some("agent_response") => {
                if let Some(delta) = payload
                    .get("text_delta")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    state.latest_text.push_str(delta);
                    let _ = events.send(AgentStreamEvent::AnswerDelta {
                        text: state.latest_text.clone(),
                    });
                }
            }
            Some("tool") if payload.get("state").and_then(Value::as_str) == Some("DONE") => {
                let action = payload
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                let details = payload.pointer("/tool_info/parameters");
                let _ = events.send(AgentStreamEvent::Step {
                    action: action.to_owned(),
                    text: details
                        .map(|v| compact_summary(&v.to_string(), 140))
                        .unwrap_or_default(),
                    url: details
                        .and_then(|v| v.get("url"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                });
            }
            _ => {}
        },
        "result" => {
            if payload.get("status").and_then(Value::as_str) == Some("SUCCESS") {
                state.result_text = payload
                    .get("response")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            } else {
                let error = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .filter(|e| !e.trim().is_empty());
                state.result_error = Some(
                    error
                        .unwrap_or("Antigravity CLI returned an error")
                        .to_owned(),
                );
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_agy_stream_json_events() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut st = AntigravityParseState::default();

        handle_agy_json(
            &json!({"type":"system","subtype":"init","conversationId":"conv-agy-1"}),
            &mut st,
            &tx,
        );
        handle_agy_json(
            &json!({
                "type":"assistant",
                "message":{
                    "content":[
                        {"type":"tool_use","name":"navigate","input":{"url":"https://example.com"}},
                        {"type":"text","text":"Opened page"}
                    ]
                }
            }),
            &mut st,
            &tx,
        );
        handle_agy_json(
            &json!({"type":"result","is_error":false,"result":"Finished task"}),
            &mut st,
            &tx,
        );

        assert_eq!(st.session_id.as_deref(), Some("conv-agy-1"));
        assert_eq!(st.result_text.as_deref(), Some("Finished task"));
        assert!(matches!(
            rx.try_recv(),
            Ok(AgentStreamEvent::SessionStarted { .. })
        ));
    }

    #[test]
    fn parses_agy_models_ignoring_glog_lines() {
        let sample = "\r⠋ Fetching available models...\r⠙ Fetching available models...\rgemini-4-neon-high             Gemini 4 Neon (High)\ngemini-4-neon-xhigh            Gemini 4 Neon (XHigh)\ngemini-4-neon-medium           Gemini 4 Neon (Medium)\ngemini-4-neon-low              Gemini 4 Neon (Low)\ngemini-pro-orchestrator-neon   Orchestrator (Neon)\nclaude-sonnet-4-5 (85% remaining)\n";
        let cat = parse_agy_catalog(sample);
        assert_eq!(cat.options.len(), 3);

        assert_eq!(cat.options[0].id, "gemini-4-neon");
        assert_eq!(cat.options[0].label, "Gemini 4 Neon");
        assert_eq!(
            cat.options[0].effort_levels,
            vec!["low", "medium", "high", "xhigh"]
        );

        assert_eq!(cat.options[1].id, "gemini-pro-orchestrator-neon");
        assert_eq!(cat.options[1].label, "Orchestrator (Neon)");
        assert!(cat.options[1].effort_levels.is_empty());

        assert_eq!(cat.options[2].id, "claude-sonnet-4-5");
        assert_eq!(
            cat.options[2].quota.as_ref().and_then(|q| q.remaining_percent),
            Some(85.0)
        );

        assert_eq!(
            resolve_agy_model_and_effort(Some(&cat), Some("gemini-4-neon"), Some("high")),
            (Some("gemini-4-neon-high".to_string()), None)
        );
        assert_eq!(
            resolve_agy_model_and_effort(Some(&cat), Some("gemini-4-neon"), None),
            (Some("gemini-4-neon-medium".to_string()), None)
        );
        assert_eq!(
            resolve_agy_model_and_effort(
                Some(&cat),
                Some("gemini-pro-orchestrator-neon"),
                None
            ),
            (Some("gemini-pro-orchestrator-neon".to_string()), None)
        );
    }

    #[test]
    fn parses_agy_quota_command_and_maps_groups() {
        let sample = r#"{
            "conversation_id": "",
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "description": "Models within this group: Gemini 4 Neon, Gemini 4 Carbon, Orchestrator (Neon)",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "description": "Weekly reset note",
                                    "window": "weekly",
                                    "remaining_fraction": 0.64,
                                    "reset_time": "2026-12-08T19:45:40Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "description": "5h reset note",
                                    "window": "5h",
                                    "remaining_fraction": 0.27,
                                    "reset_time": "2026-12-02T05:45:40Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "description": "Models within this group: Claude Opus 5.5, Claude Sonnet 5.5",
                            "buckets": [
                                {
                                    "id": "3p-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.50,
                                    "reset_time": "2026-12-06T16:25:32Z"
                                },
                                {
                                    "id": "3p-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 1.0,
                                    "reset_time": "1970-01-01T00:00:00Z"
                                }
                            ]
                        }
                    ]
                }
            }
        }"#;

        let catalog = parse_agy_quota_json(sample).expect("parse agy /quota json");
        assert_eq!(catalog.groups.len(), 2);

        let gemini_snap =
            resolve_quota_for_model(&catalog, Some("gemini-4-neon-high"), Some("Gemini 4 Neon"))
                .expect("gemini quota");
        assert_eq!(gemini_snap.model_id.as_deref(), Some("gemini-4-neon"));
        assert_eq!(gemini_snap.windows.len(), 2);
        assert_eq!(gemini_snap.windows[0].id, "five_hour");
        assert_eq!(gemini_snap.windows[0].remaining_percent, Some(27.0));
        assert_eq!(gemini_snap.windows[1].id, "seven_day");
        assert_eq!(gemini_snap.windows[1].remaining_percent, Some(64.0));
        assert_eq!(gemini_snap.remaining_percent, Some(27.0));

        let orch_snap = resolve_quota_for_model(
            &catalog,
            Some("gemini-pro-orchestrator-neon"),
            Some("Orchestrator (Neon)"),
        )
        .expect("orchestrator shares gemini group");
        assert_eq!(orch_snap.windows[0].remaining_percent, Some(27.0));

        let claude_snap =
            resolve_quota_for_model(&catalog, Some("claude-opus-5-5"), Some("Claude Opus 5.5"))
                .expect("claude quota");
        assert_eq!(claude_snap.model_id.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(claude_snap.windows[0].id, "five_hour");
        assert_eq!(claude_snap.windows[0].remaining_percent, Some(100.0));
        assert_eq!(claude_snap.windows[0].reset_at, None);
        assert_eq!(claude_snap.windows[1].id, "seven_day");
        assert_eq!(claude_snap.windows[1].remaining_percent, Some(50.0));
        assert_eq!(
            claude_snap.windows[1].reset_at.as_deref(),
            Some("2026-12-06T16:25:32Z")
        );
    }
}
