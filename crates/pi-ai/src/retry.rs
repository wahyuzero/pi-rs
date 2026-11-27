use serde_json::Value;

pub const DEFAULT_MAX_AGENT_RETRY_DELAY_MS: f64 = 60_000.0;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RetryPolicy {
    pub enabled: bool,
    /// Max retry attempts (0 = no retries). The initial call never counts.
    pub max_retries: f64,
    /// Base delay in ms. Per-attempt delay = baseDelayMs * 2^(attempt-1).
    pub base_delay_ms: f64,
    /// Optional cap for agent-level retry delays (ms). Default 60s.
    pub max_agent_delay_ms: Option<f64>,
}

impl RetryPolicy {
    pub fn from_value(value: &Value) -> Result<RetryPolicy, String> {
        let Some(map) = value.as_object() else {
            return Err("policy must be an object".to_string());
        };
        let num = |key: &str| -> Result<f64, String> {
            map.get(key)
                .and_then(Value::as_f64)
                .ok_or_else(|| format!("{} must be a number", key))
        };
        Ok(RetryPolicy {
            enabled: map.get("enabled").map(crate::jssemantics::js_truthy).unwrap_or(false),
            max_retries: num("maxRetries")?,
            base_delay_ms: num("baseDelayMs")?,
            max_agent_delay_ms: map.get("maxAgentDelayMs").and_then(Value::as_f64),
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RetryCallbacks {
    pub on_retry_scheduled: bool,
    pub on_retry_attempt_start: bool,
    pub on_retry_finished: bool,
}

impl RetryCallbacks {
    pub fn from_value(value: Option<&Value>) -> RetryCallbacks {
        let Some(map) = value.and_then(Value::as_object) else {
            return RetryCallbacks::default();
        };
        RetryCallbacks {
            on_retry_scheduled: map.contains_key("onRetryScheduled"),
            on_retry_attempt_start: map.contains_key("onRetryAttemptStart"),
            on_retry_finished: map.contains_key("onRetryFinished"),
        }
    }
}

pub fn retry_delay_ms(policy_base_delay_ms: &Value, policy_max_agent_delay_ms: Option<&Value>, attempt: &Value) -> Value {
    use crate::jssemantics::js_string_to_number;
    let to_num = |v: &Value| -> f64 {
        match v {
            Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
            Value::String(s) => js_string_to_number(s),
            Value::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            _ => f64::NAN,
        }
    };
    let base = to_num(policy_base_delay_ms);
    let attempt_num = to_num(attempt);
    let exponent = f64::max(0.0, attempt_num - 1.0);
    let delay = base * f64::powf(2.0, exponent);
    // Number.isSafeInteger: integer && |x| <= 2^53-1.
    let safe_delay = if delay.fract() == 0.0 && delay.abs() <= 9_007_199_254_740_991.0 {
        delay
    } else {
        9_007_199_254_740_991.0
    };
    let cap = match policy_max_agent_delay_ms {
        None | Some(Value::Null) => DEFAULT_MAX_AGENT_RETRY_DELAY_MS,
        Some(v) => to_num(v),
    };
    crate::error_body::js_num_to_value(f64::min(safe_delay, cap))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn delay(base: f64, cap: Option<f64>, attempt: f64) -> Value {
        retry_delay_ms(&json!(base), cap.map(|v| json!(v)).as_ref(), &json!(attempt))
    }

    #[test]
    fn constants_default_remains() {
        assert_eq!(DEFAULT_MAX_AGENT_RETRY_DELAY_MS, 60_000.0);
    }

    #[test]
    fn retry_delay_ms_table() {
        // 500 * 2^(attempt-1): attempt 1 → 500; 2 → 1000; 3 → 2000.
        assert_eq!(delay(500.0, None, 1.0), json!(500.0));
        assert_eq!(delay(500.0, None, 2.0), json!(1000.0));
        assert_eq!(delay(500.0, None, 3.0), json!(2000.0));
        // attempt 0 → max(0, -1) = 0 → 2^0 = 1 → base.
        assert_eq!(delay(500.0, None, 0.0), json!(500.0));
        assert_eq!(delay(500.0, None, -5.0), json!(500.0));
        assert_eq!(delay(500.0, Some(750.0), 3.0), json!(750.0));
        assert_eq!(delay(500.0, Some(0.0), 2.0), json!(0.0));
        // default cap 60000: 500 * 2^31 = 2^40 > 60000 → cap.
        assert_eq!(delay(500.0, None, 32.0), json!(60_000.0));
        assert_eq!(delay(9_007_199_254_740_992.0, None, 1.0), json!(60_000.0));
        assert_eq!(delay(500.5, None, 1.0), json!(60_000.0));
    }

    #[test]
    fn retry_delay_ms_nullish_cap_and_coercion() {
        // maxAgentDelayMs null → default.
        assert_eq!(retry_delay_ms(&json!(500.0), Some(&Value::Null), &json!(1.0)), json!(500.0));
        assert_eq!(retry_delay_ms(&json!("1e3"), None, &json!(1.0)), json!(1000.0));
        assert_eq!(retry_delay_ms(&json!("abc"), None, &json!(1.0)), json!(60_000.0));
    }

    #[test]
    fn retry_callbacks_presence() {
        let c = RetryCallbacks::from_value(Some(&json!({"onRetryScheduled": 0})));
        assert!(c.on_retry_scheduled);
        assert!(!c.on_retry_attempt_start);
        assert!(!c.on_retry_finished);
        assert_eq!(RetryCallbacks::from_value(None), RetryCallbacks::default());
    }

    #[test]
    fn retry_policy_parse() {
        let p = RetryPolicy::from_value(&json!({
            "enabled": true, "maxRetries": 3, "baseDelayMs": 500, "maxAgentDelayMs": 5000
        }))
        .unwrap();
        assert!(p.enabled);
        assert_eq!(p.max_retries, 3.0);
        assert_eq!(p.max_agent_delay_ms, Some(5000.0));
        assert!(RetryPolicy::from_value(&json!({"enabled": 1, "maxRetries": "x", "baseDelayMs": 1})).is_err());
    }
}
