use pi_ai::jssemantics::js_number_to_string;

/// `MAX_TIMEOUT_MS` (bash.ts:22) = 2_147_483_647.
pub const MAX_TIMEOUT_MS: f64 = 2_147_483_647.0;
/// `MAX_TIMEOUT_SECONDS` (bash.ts:25) = MAX_TIMEOUT_MS / 1000.
pub const MAX_TIMEOUT_SECONDS: f64 = MAX_TIMEOUT_MS / 1000.0;
pub const STRUCTURED_OUTPUT_MAX_BYTES: f64 = 1024.0 * 1024.0;

pub fn resolve_timeout_ms(timeout: Option<f64>) -> Result<Option<f64>, String> {
    let Some(timeout) = timeout else {
        return Ok(None);
    };
    if !timeout.is_finite() || timeout <= 0.0 {
        return Err("Invalid timeout: must be a finite number of seconds".to_string());
    }
    let timeout_ms = timeout * 1000.0;
    if timeout_ms > MAX_TIMEOUT_MS {
        return Err(format!(
            "Invalid timeout: maximum is {} seconds",
            js_number_to_string(MAX_TIMEOUT_SECONDS)
        ));
    }
    Ok(Some(timeout_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_valid_and_boundary() {
        assert_eq!(resolve_timeout_ms(None).unwrap(), None);
        assert_eq!(resolve_timeout_ms(Some(30.0)).unwrap(), Some(30_000.0));
        assert_eq!(resolve_timeout_ms(Some(0.5)).unwrap(), Some(500.0));
        // error-path
        for bad in [Some(0.0), Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
            assert_eq!(
                resolve_timeout_ms(bad).unwrap_err(),
                "Invalid timeout: must be a finite number of seconds"
            );
        }
        assert_eq!(
            resolve_timeout_ms(Some(2_147_484.0)).unwrap_err(),
            "Invalid timeout: maximum is 2147483.647 seconds"
        );
    }
}
