use serde_json::Value;

use crate::lazy::LazyError;

pub const ABORT_ERROR_MESSAGE: &str = "The operation was aborted";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AbortSignalLike {
    pub aborted: bool,
    pub reason: Option<Value>,
}

impl AbortSignalLike {
    pub fn never() -> AbortSignalLike {
        AbortSignalLike::default()
    }

    pub fn from_value(value: Option<&Value>) -> AbortSignalLike {
        let Some(value) = value else {
            return AbortSignalLike::never();
        };
        if value.is_null() {
            return AbortSignalLike::never();
        }
        let aborted = value.get("aborted").map(crate::jssemantics::js_truthy).unwrap_or(false);
        let reason = value.get("reason").cloned();
        AbortSignalLike { aborted, reason }
    }

    pub fn abort_reason(&self) -> LazyError {
        match &self.reason {
            None => LazyError::ErrorInstance(ABORT_ERROR_MESSAGE.to_string()),
            Some(value) => LazyError::from_descriptor(value),
        }
    }

    pub fn throw_if_aborted(&self) -> Result<(), LazyError> {
        if self.aborted {
            Err(self.abort_reason())
        } else {
            Ok(())
        }
    }

    pub fn is_aborted(&self) -> bool {
        self.aborted
    }
}

pub fn operation_signal(signal: Option<&AbortSignalLike>) -> AbortSignalLike {
    signal.cloned().unwrap_or_else(AbortSignalLike::never)
}

pub fn race_with_abort_signal<T>(
    operation: impl FnOnce() -> Result<T, LazyError>,
    signal: &AbortSignalLike,
) -> Result<T, LazyError> {
    if signal.is_aborted() {
        return Err(signal.abort_reason());
    }
    operation()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reason_undefined_abort_error_default() {
        let signal = AbortSignalLike { aborted: true, reason: None };
        assert_eq!(
            signal.abort_reason(),
            LazyError::ErrorInstance("The operation was aborted".to_string())
        );
    }

    #[test]
    fn reason_null_not_abort_error() {
        // null !== undefined → reason = null → thrown RAW null → String = "null".
        let signal = AbortSignalLike { aborted: true, reason: Some(Value::Null) };
        assert_eq!(signal.abort_reason(), LazyError::Raw(Value::Null));
        assert_eq!(signal.abort_reason().message(), "null");
    }

    #[test]
    fn reason_error_descriptor_and_raw() {
        let signal = AbortSignalLike {
            aborted: true,
            reason: Some(json!({"__error": "kustom"})),
        };
        assert_eq!(signal.abort_reason(), LazyError::ErrorInstance("kustom".to_string()));
        let signal = AbortSignalLike { aborted: true, reason: Some(json!("sial")) };
        assert_eq!(signal.abort_reason(), LazyError::Raw(json!("sial")));
        assert_eq!(signal.abort_reason().message(), "sial");
    }

    #[test]
    fn operation_signal_nullish_and_never() {
        assert!(!operation_signal(None).is_aborted());
        assert!(!operation_signal(Some(&AbortSignalLike::never())).is_aborted());
        let aborted = AbortSignalLike { aborted: true, reason: None };
        assert!(operation_signal(Some(&aborted)).is_aborted());
    }

    #[test]
    fn race_pre_aborted_wins_and_ok_normal() {
        let aborted = AbortSignalLike { aborted: true, reason: None };
        let result: Result<f64, LazyError> = race_with_abort_signal(|| Ok(1.0), &aborted);
        assert_eq!(
            result.unwrap_err(),
            LazyError::ErrorInstance("The operation was aborted".to_string())
        );
        let ok = AbortSignalLike::never();
        let result: Result<f64, LazyError> = race_with_abort_signal(|| Ok(7.0), &ok);
        assert_eq!(result.unwrap(), 7.0);
    }

    #[test]
    fn from_value_descriptor() {
        let s = AbortSignalLike::from_value(Some(&json!({"aborted": true, "reason": 5})));
        assert!(s.is_aborted());
        assert_eq!(s.reason, Some(json!(5)));
        let s = AbortSignalLike::from_value(Some(&json!({"aborted": false})));
        assert!(!s.is_aborted());
        assert_eq!(s.reason, None);
        assert!(!AbortSignalLike::from_value(None).is_aborted());
        assert!(!AbortSignalLike::from_value(Some(&Value::Null)).is_aborted());
    }
}
