use serde::Serialize;
use serde_json::{Map, Value};

use crate::errors::StorageRequestError;
use pi_ai::jssemantics::js_value_to_string;

pub use crate::types::{Id, ScanOrder};

#[derive(Debug, Clone, Serialize)]
pub struct ScanStart {
    pub order: ScanOrder,
    #[serde(rename = "after")]
    pub after: Option<Id>,
}

pub fn scan_start(
    requested: Option<&Value>,
    cursor: Option<&Map<String, Value>>,
    fallback: ScanOrder,
) -> Result<ScanStart, StorageRequestError> {
    let requested_order = requested.and_then(ScanOrder::from_json);
    if requested.is_some() && requested_order.is_none() {
        return Err(StorageRequestError {
            message: format!(
                "Invalid scan order: {}",
                js_value_to_string(requested.expect("requested checked Some above"))
            ),
        });
    }
    let Some(cursor) = cursor else {
        return Ok(ScanStart {
            order: requested_order.unwrap_or(fallback),
            after: None,
        });
    };
    let after = cursor.get("after");
    let stored = cursor.get("order");
    let after_int = match after {
        Some(Value::Number(number)) => number.as_f64().filter(is_safe_integer),
        _ => None,
    };
    let Some(after) = after_int else {
        return Err(StorageRequestError {
            message: "Invalid storage cursor".to_string(),
        });
    };
    if stored.is_some() && ScanOrder::from_json(stored.expect("checked Some above")).is_none() {
        return Err(StorageRequestError {
            message: "Invalid storage cursor".to_string(),
        });
    }
    let order = stored.and_then(ScanOrder::from_json).unwrap_or(fallback);
    if let Some(requested_order) = requested_order {
        if requested_order != order {
            return Err(StorageRequestError {
                message: format!(
                    "The cursor continues a {} scan; the query asks for {}",
                    order.as_str(),
                    requested_order.as_str()
                ),
            });
        }
    }
    Ok(ScanStart {
        order,
        after: Some(after),
    })
}

/// `Number.isSafeInteger` — integer, finite, |x| ≤ 2^53 − 1.
fn is_safe_integer(value: &f64) -> bool {
    value.fract() == 0.0 && value.is_finite() && value.abs() <= 9_007_199_254_740_991.0
}

#[derive(Debug, Clone, Serialize)]
pub struct NextCursor {
    pub after: Id,
    pub order: ScanOrder,
}

pub fn next_cursor(id: Id, order: ScanOrder) -> NextCursor {
    NextCursor {
        after: id,
        order,
    }
}
