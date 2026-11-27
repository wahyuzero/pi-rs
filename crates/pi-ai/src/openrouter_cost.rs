use serde_json::Value;

use crate::types::Usage;

/// `isValidCost` — number finite ≥ 0 (openrouter-cost.ts:15-17).
fn is_valid_cost(value: &Value) -> bool {
    value
        .as_f64()
        .map(|v| v.is_finite() && v >= 0.0)
        .unwrap_or(false)
}

/// `isOpenRouterModel` (openrouter-cost.ts:19-21).
pub fn is_open_router_model(provider: &str, base_url: &str) -> bool {
    provider == "openrouter" || base_url.contains("openrouter.ai")
}

pub fn apply_open_router_reported_cost(usage: &mut Usage, reported: &Value) {
    let Some(cost) = reported.get("cost") else {
        return;
    };
    if !is_valid_cost(cost) {
        return;
    }

    if reported.get("is_byok") == Some(&Value::Bool(false)) {
        usage.cost.total = cost.as_f64().unwrap_or(0.0);
        usage.cost.total_from_provider = Some(true);
        return;
    }

    if reported.get("is_byok") == Some(&Value::Bool(true)) {
        let Some(details) = reported.get("cost_details").filter(|d| !d.is_null()) else {
            return;
        };
        let raw_upstream = details.get("upstream_inference_cost");
        let upstream_cost: Value;
        if raw_upstream == Some(&Value::Null) {
            let prompt_cost = details.get("upstream_inference_prompt_cost");
            let completions_cost = details.get("upstream_inference_completions_cost");
            let both_valid = prompt_cost.map(is_valid_cost).unwrap_or(false)
                && completions_cost.map(is_valid_cost).unwrap_or(false);
            if !both_valid {
                return;
            }
            upstream_cost = serde_json::json!(
                prompt_cost.unwrap().as_f64().unwrap_or(0.0)
                    + completions_cost.unwrap().as_f64().unwrap_or(0.0)
            );
        } else {
            match raw_upstream {
                Some(value) => upstream_cost = value.clone(),
                None => return,
            }
        }
        if !is_valid_cost(&upstream_cost) {
            return;
        }
        usage.cost.total = cost.as_f64().unwrap_or(0.0) + upstream_cost.as_f64().unwrap_or(0.0);
        usage.cost.total_from_provider = Some(true);
    }
}
