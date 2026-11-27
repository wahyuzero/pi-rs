use serde::Serialize;
use serde_json::Value;

use pi_ai::types::Usage;
use js_semantics::date_parse::js_date_parse;

use crate::usage_totals::js_template_part;

pub const CACHE_TTL_MS: f64 = 5.0 * 60.0 * 1000.0;

const NOISE_FLOOR_TOKENS: f64 = 1024.0;

/// `CacheMiss` (cache-stats.ts:17-29).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheMiss {
    pub missed_tokens: f64,
    pub missed_cost: f64,
    pub idle_ms: f64,
    pub model_changed: bool,
}

/// `CacheWasteTotals` (cache-stats.ts:31-36).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheWasteTotals {
    pub missed_tokens: f64,
    pub missed_cost: f64,
    pub miss_count: f64,
}

/// `PreviousRequest` (cache-stats.ts:48-60).
#[derive(Debug, Clone)]
struct PreviousRequest {
    prompt_tokens: f64,
    model_key: String,
    timestamp: f64,
    reported_cache: bool,
}

pub type ModelPriceSource<'a> = &'a Value;

fn model_cache_read(models: ModelPriceSource, provider: &str, model_id: &str) -> f64 {
    models
        .get(&format!("{provider}/{model_id}"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        / 1_000_000.0
}

/// `detectMiss` (cache-stats.ts:71-102).
fn detect_miss(
    prev: Option<&PreviousRequest>,
    message: &Value,
    usage: &Usage,
    models: ModelPriceSource,
) -> Option<CacheMiss> {
    let prompt_tokens = usage.input + usage.cache_read + usage.cache_write;
    let Some(prev) = prev else { return None };
    if prompt_tokens <= 0.0 {
        return None;
    }
    // A zero-cache turn only counts when cache activity was reported before.
    if usage.cache_read + usage.cache_write == 0.0 && !prev.reported_cache {
        return None;
    }

    let missed_tokens = prev.prompt_tokens.min(prompt_tokens) - usage.cache_read;
    if missed_tokens <= NOISE_FLOOR_TOKENS {
        return None;
    }

    let paid_tokens = usage.input + usage.cache_write;
    let paid_per_token = if paid_tokens > 0.0 {
        (usage.cost.input + usage.cost.cache_write) / paid_tokens
    } else {
        0.0
    };
    let provider = js_template_part(message.get("provider"));
    let model = js_template_part(message.get("model"));
    let read_per_token = if usage.cache_read > 0.0 {
        usage.cost.cache_read / usage.cache_read
    } else {
        model_cache_read(models, &provider, &model)
    };

    let timestamp = message.get("timestamp").and_then(Value::as_f64).unwrap_or(f64::NAN);
    let idle_raw = timestamp - prev.timestamp;
    let missed_raw = missed_tokens * (paid_per_token - read_per_token);
    Some(CacheMiss {
        missed_tokens,
        missed_cost: if missed_raw.is_nan() {
            f64::NAN
        } else {
            missed_raw.max(0.0)
        },
        idle_ms: if idle_raw.is_nan() {
            f64::NAN
        } else {
            idle_raw.max(0.0)
        },
        model_changed: format!("{provider}/{model}") != prev.model_key,
    })
}

/// `asPreviousRequest` (cache-stats.ts:104-116).
fn as_previous_request(message: &Value, usage: &Usage, reported_cache: bool) -> Option<PreviousRequest> {
    let prompt_tokens = usage.input + usage.cache_read + usage.cache_write;
    if prompt_tokens <= 0.0 {
        return None;
    }
    let provider = js_template_part(message.get("provider"));
    let model = js_template_part(message.get("model"));
    let timestamp = message.get("timestamp").and_then(Value::as_f64).unwrap_or(f64::NAN);
    Some(PreviousRequest {
        prompt_tokens,
        model_key: format!("{provider}/{model}"),
        timestamp,
        reported_cache: reported_cache || usage.cache_read + usage.cache_write > 0.0,
    })
}

type ScanOut = (Option<PreviousRequest>, CacheWasteTotals);

fn scan(entries: &[Value], models: ModelPriceSource) -> ScanOut {
    let mut prev: Option<PreviousRequest> = None;
    let mut totals = CacheWasteTotals {
        missed_tokens: 0.0,
        missed_cost: 0.0,
        miss_count: 0.0,
    };

    for entry in entries {
        match entry.get("type").and_then(Value::as_str) {
            Some("compaction") | Some("branch_summary") => {
                prev = None;
            }
            Some("usage") => {
                let kind = entry.get("kind").and_then(Value::as_str);
                if kind == Some("cache_warm") {
                    let Some(usage) = entry
                        .get("usage")
                        .and_then(|u| serde_json::from_value::<Usage>(u.clone()).ok())
                    else {
                        continue;
                    };
                    let prompt_tokens = usage.input + usage.cache_read + usage.cache_write;
                    if prompt_tokens > 0.0 {
                        let provider = js_template_part(entry.get("provider"));
                        let model = js_template_part(entry.get("model"));
                        // `Date.parse(entry.timestamp)` — timestamp STRING.
                        let timestamp = entry
                            .get("timestamp")
                            .and_then(Value::as_str)
                            .map(js_date_parse)
                            .unwrap_or(f64::NAN);
                        prev = Some(PreviousRequest {
                            prompt_tokens,
                            model_key: format!("{provider}/{model}"),
                            timestamp,
                            reported_cache: true,
                        });
                    }
                }
            }
            Some("message") => {
                let message = entry.get("message").cloned().unwrap_or(Value::Null);
                if message.get("role").and_then(Value::as_str) != Some("assistant") {
                    continue;
                }
                let Some(usage) = message
                    .get("usage")
                    .and_then(|u| serde_json::from_value::<Usage>(u.clone()).ok())
                else {
                    continue;
                };
                if let Some(miss) = detect_miss(prev.as_ref(), &message, &usage, models) {
                    totals.missed_tokens += miss.missed_tokens;
                    totals.missed_cost += miss.missed_cost;
                    totals.miss_count += 1.0;
                }
                // `prev = asPreviousRequest(...) ?? prev` — sticky reportedCache.
                let reported = prev.as_ref().map(|p| p.reported_cache).unwrap_or(false);
                if let Some(next) = as_previous_request(&message, &usage, reported) {
                    prev = Some(next);
                }
            }
            _ => {}
        }
    }
    (prev, totals)
}

/// `computeCacheWaste` (cache-stats.ts:160-162).
pub fn compute_cache_waste(entries: &[Value], models: ModelPriceSource) -> CacheWasteTotals {
    scan(entries, models).1
}

pub fn detect_cache_miss(entries: &[Value], message: &Value, models: ModelPriceSource) -> Option<CacheMiss> {
    let (prev, _) = scan(entries, models);
    let usage = message
        .get("usage")
        .and_then(|u| serde_json::from_value::<Usage>(u.clone()).ok())?;
    detect_miss(prev.as_ref(), message, &usage, models)
}
