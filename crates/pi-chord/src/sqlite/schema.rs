use crate::errors::ChordFailure;

pub fn validate_sqlite_schema_prefix(prefix: &str) -> Result<(), ChordFailure> {
    let mut chars = prefix.chars();
    let valid_first = chars.next().map(|c| c.is_ascii_alphabetic() || c == '_').unwrap_or(false);
    let valid_rest = prefix.chars().skip(1).all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid_first || !valid_rest {
        return Err(ChordFailure::Generic(format!(
            "Invalid SQLite schema prefix {}",
            crate::jscompat::js_json_stringify(&serde_json::Value::String(prefix.to_string()))
        )));
    }
    if prefix.to_lowercase().starts_with("sqlite_") {
        return Err(ChordFailure::Generic(format!(
            "SQLite schema prefix {} is reserved",
            crate::jscompat::js_json_stringify(&serde_json::Value::String(prefix.to_string()))
        )));
    }
    Ok(())
}
