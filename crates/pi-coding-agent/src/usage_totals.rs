use pi_ai::jssemantics::js_value_to_string;
use pi_ai::types::Usage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `UsageTotals` (usage-totals.ts:6-12).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
    pub input: f64,
    pub output: f64,
    #[serde(rename = "cacheRead")]
    pub cache_read: f64,
    #[serde(rename = "cacheWrite")]
    pub cache_write: f64,
    pub cost: f64,
}

/// `createUsageTotals` (usage-totals.ts:14-22).
pub fn create_usage_totals() -> UsageTotals {
    UsageTotals {
        input: 0.0,
        output: 0.0,
        cache_read: 0.0,
        cache_write: 0.0,
        cost: 0.0,
    }
}

pub fn add_usage_to_totals(totals: &mut UsageTotals, usage: &Usage) {
    totals.input += usage.input;
    totals.output += usage.output;
    totals.cache_read += usage.cache_read;
    totals.cache_write += usage.cache_write;
    totals.cost += usage.cost.total;
}

pub fn combine_usage(first: &Usage, second: &Usage) -> Usage {
    Usage {
        input: first.input + second.input,
        output: first.output + second.output,
        cache_read: first.cache_read + second.cache_read,
        cache_write: first.cache_write + second.cache_write,
        cache_write_1h: if first.cache_write_1h.is_some() || second.cache_write_1h.is_some() {
            Some(first.cache_write_1h.unwrap_or(0.0) + second.cache_write_1h.unwrap_or(0.0))
        } else {
            None
        },
        reasoning: if first.reasoning.is_some() || second.reasoning.is_some() {
            Some(first.reasoning.unwrap_or(0.0) + second.reasoning.unwrap_or(0.0))
        } else {
            None
        },
        total_tokens: first.total_tokens + second.total_tokens,
        cost: pi_ai::types::UsageCost {
            input: first.cost.input + second.cost.input,
            output: first.cost.output + second.cost.output,
            cache_read: first.cost.cache_read + second.cost.cache_read,
            cache_write: first.cost.cache_write + second.cost.cache_write,
            total: first.cost.total + second.cost.total,
            // A sum is provider-reported only when every part is.
            total_from_provider: Some(
                first.cost.total_from_provider == Some(true)
                    && second.cost.total_from_provider == Some(true),
            ),
        },
    }
}

/// `UsageCostBreakdownEntry` (usage-totals.ts:63-67).
#[derive(Debug, Clone, Serialize)]
pub struct UsageCostBreakdownEntry {
    pub key: String,
    pub cost: f64,
    pub tokens: f64,
}

fn usage_of(value: Option<&Value>) -> Option<Usage> {
    match value {
        Some(v) if !v.is_null() => serde_json::from_value::<Usage>(v.clone()).ok(),
        _ => None,
    }
}

pub(crate) fn js_template_part(value: Option<&Value>) -> String {
    match value {
        Some(v) => js_value_to_string(v),
        None => "undefined".to_string(),
    }
}

fn assistant_key(message: &Value) -> String {
    let provider = js_template_part(message.get("provider"));
    let model = match message.get("responseModel") {
        Some(v) if !v.is_null() => js_template_part(Some(v)),
        _ => js_template_part(message.get("model")),
    };
    format!("{provider}/{model}")
}

pub fn get_usage_cost_breakdown(entries: &[Value]) -> Vec<UsageCostBreakdownEntry> {
    let mut totals_by_key: Vec<(String, UsageTotals)> = Vec::new();

    for entry in entries {
        let mut key: Option<String> = None;
        let mut usage: Option<Usage> = None;
        match entry.get("type").and_then(Value::as_str) {
            Some("message") => {
                let message = entry.get("message").cloned().unwrap_or(Value::Null);
                match message.get("role").and_then(Value::as_str) {
                    Some("assistant") => {
                        key = Some(assistant_key(&message));
                        usage = usage_of(message.get("usage"));
                    }
                    Some("toolResult") if message.get("usage").map(|u| !u.is_null()).unwrap_or(false) => {
                        key = Some("Tools/summaries".to_string());
                        usage = usage_of(message.get("usage"));
                    }
                    _ => {}
                }
            }
            Some("usage") => {
                key = Some(format!(
                    "{}/{}",
                    js_template_part(entry.get("provider")),
                    js_template_part(entry.get("model"))
                ));
                usage = usage_of(entry.get("usage"));
            }
            Some("branch_summary") | Some("compaction") => {
                if entry.get("usage").map(|u| !u.is_null()).unwrap_or(false) {
                    key = Some("Tools/summaries".to_string());
                    usage = usage_of(entry.get("usage"));
                }
            }
            _ => {}
        }
        let (Some(key), Some(usage)) = (key, usage) else { continue };

        match totals_by_key.iter_mut().find(|(k, _)| *k == key) {
            Some((_, totals)) => add_usage_to_totals(totals, &usage),
            None => {
                let mut totals = create_usage_totals();
                add_usage_to_totals(&mut totals, &usage);
                totals_by_key.push((key, totals));
            }
        }
    }

    let mut out: Vec<UsageCostBreakdownEntry> = totals_by_key
        .into_iter()
        .map(|(key, totals)| UsageCostBreakdownEntry {
            cost: totals.cost,
            tokens: totals.input + totals.output + totals.cache_read + totals.cache_write,
            key,
        })
        .filter(|e| e.cost > 0.0 || e.tokens > 0.0)
        .collect();
    out.sort_by(|a, b| {
        b.cost
            .partial_cmp(&a.cost)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}
